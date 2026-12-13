//! A synchronous, deadline-bound DNS exchange. Dropping the socket cancels all local resolver work.

use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};

use ring::rand::{SecureRandom, SystemRandom};

use super::Deadline;

type Result<T> = std::result::Result<T, &'static str>;
const FAILED: &str = "DNS resolution failed";

pub(super) fn resolve(host: &str, deadline: &Deadline<'_>) -> Result<Vec<IpAddr>> {
    deadline.remaining().map_err(|_| FAILED)?;
    // Use an explicitly configured recursive resolver, never a search suffix or a process-wide resolver cache.
    let mut config = String::new();
    std::fs::File::open("/etc/resolv.conf")
        .and_then(|file| file.take(16 * 1024).read_to_string(&mut config))
        .map_err(|_| FAILED)?;
    let server: IpAddr = config
        .lines()
        .filter_map(|line| line.trim_ascii().strip_prefix("nameserver"))
        .filter_map(|line| line.split_ascii_whitespace().next()?.parse().ok())
        .next()
        .ok_or("no DNS resolver is configured")?;
    let bind = if server.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
    let socket = UdpSocket::bind(bind).map_err(|_| FAILED)?;
    socket.connect(SocketAddr::new(server, 53)).map_err(|_| FAILED)?;
    resolve_with(host, |query, buffer| {
        let timeout = deadline.slice().map_err(|_| FAILED)?;
        socket.set_write_timeout(Some(timeout)).map_err(|_| FAILED)?;
        if socket.send(query).map_err(|_| FAILED)? != query.len() {
            return Err(FAILED);
        }
        loop {
            socket
                .set_read_timeout(Some(deadline.slice().map_err(|_| FAILED)?))
                .map_err(|_| FAILED)?;
            match socket.recv(buffer) {
                Ok(size) => return Ok(size),
                Err(error) if super::waiting(&error) => {}
                Err(_) => return Err(FAILED),
            }
        }
    })
}

fn resolve_with(host: &str, mut exchange: impl FnMut(&[u8], &mut [u8]) -> Result<usize>) -> Result<Vec<IpAddr>> {
    let host = host.trim_end_matches('.');
    let mut queries = 0;
    let mut addresses = Vec::new();
    for kind in [1, 28] {
        let mut owner = host.to_owned();
        let mut seen = vec![owner.clone()];
        loop {
            queries += 1;
            if queries > 8 {
                return Err("DNS exceeded eight queries");
            }
            let mut id = [0; 2];
            SystemRandom::new().fill(&mut id).map_err(|_| FAILED)?;
            let mut query = Vec::from(id);
            query.extend([1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
            for label in owner.split('.') {
                if label.is_empty() || label.len() > 63 {
                    return Err(FAILED);
                }
                query.push(label.len() as u8);
                query.extend(label.as_bytes());
            }
            query.push(0);
            query.extend(u16::to_be_bytes(kind));
            query.extend([0, 1]);
            let mut packet = [0; 4097];
            let size = exchange(&query, &mut packet)?;
            let packet = packet.get(..size).filter(|packet| packet.len() <= 4096).ok_or(FAILED)?;
            let records = answer(packet, id, &owner, kind)?;
            let mut redirected = false;
            loop {
                let mut alias = None;
                let first = addresses.len();
                for record in records.iter().filter(|record| record.owner == owner) {
                    match &record.data {
                        Data::Address(address) => {
                            addresses.push(*address);
                            if addresses.len() > 32 {
                                return Err("DNS returned more than 32 addresses");
                            }
                        }
                        Data::Alias(next) if alias.is_none_or(|previous| previous == next) => alias = Some(next),
                        Data::Alias(_) => return Err(FAILED),
                    }
                }
                if let Some(next) = alias {
                    if addresses.len() != first || seen.len() > 8 || seen.contains(next) {
                        return Err(FAILED);
                    }
                    velme_runtime::send::vet_host(next).map_err(|_| FAILED)?;
                    seen.push(next.clone());
                    owner.clone_from(next);
                    redirected = true;
                } else {
                    break;
                }
            }
            if !redirected || records.iter().any(|record| record.owner == owner) {
                break;
            }
        }
    }
    Ok(addresses)
}

enum Data {
    Address(IpAddr),
    Alias(String),
}

struct Record {
    owner: String,
    data: Data,
}

fn answer(packet: &[u8], id: [u8; 2], owner: &str, kind: u16) -> Result<Vec<Record>> {
    if packet.get(..2) != Some(id.as_slice()) {
        return Err(FAILED);
    }
    let mut at = 2;
    let flags = word(packet, &mut at)?;
    if flags & 0xfa0f != 0x8000 || word(packet, &mut at)? != 1 {
        return Err(FAILED);
    }
    let count = word(packet, &mut at)?;
    let authority = word(packet, &mut at)?;
    let additional = word(packet, &mut at)?;
    if name(packet, &mut at)? != owner || word(packet, &mut at)? != kind || word(packet, &mut at)? != 1 {
        return Err(FAILED);
    }
    let mut records = Vec::new();
    for index in 0..(u32::from(count) + u32::from(authority) + u32::from(additional)) {
        let owner = name(packet, &mut at)?;
        let record_kind = word(packet, &mut at)?;
        let class = word(packet, &mut at)?;
        word(packet, &mut at)?;
        word(packet, &mut at)?;
        let length = usize::from(word(packet, &mut at)?);
        let end = at + length;
        let bytes = packet.get(at..end).ok_or(FAILED)?;
        if index >= u32::from(count) {
            at = end;
            continue;
        }
        let data = match (class, record_kind, bytes) {
            (1, 5, _) => {
                let alias = name(packet, &mut at)?;
                if at != end {
                    return Err(FAILED);
                }
                Some(Data::Alias(alias))
            }
            (1, 1, [a, b, c, d]) if kind == 1 => Some(Data::Address(Ipv4Addr::new(*a, *b, *c, *d).into())),
            (1, 28, bytes) if kind == 28 => {
                let octets: [u8; 16] = bytes.try_into().map_err(|_| FAILED)?;
                Some(Data::Address(Ipv6Addr::from(octets).into()))
            }
            (1, record_kind, _) if record_kind == kind => return Err(FAILED),
            _ => None,
        };
        if let Some(data) = data {
            records.push(Record { owner, data });
        }
        at = end;
    }
    Ok(records)
}

fn word(packet: &[u8], at: &mut usize) -> Result<u16> {
    let bytes: [u8; 2] = packet.get(*at..*at + 2).ok_or(FAILED)?.try_into().map_err(|_| FAILED)?;
    *at += 2;
    Ok(u16::from_be_bytes(bytes))
}

fn name(packet: &[u8], at: &mut usize) -> Result<String> {
    let mut cursor = *at;
    let mut redirected = false;
    let mut labels = String::new();
    for _ in 0..128 {
        let size = *packet.get(cursor).ok_or(FAILED)?;
        cursor += 1;
        if size & 0xc0 == 0xc0 {
            let low = *packet.get(cursor).ok_or(FAILED)?;
            let target = usize::from(u16::from_be_bytes([size & 0x3f, low]));
            if target >= cursor - 1 {
                return Err(FAILED);
            }
            if !redirected {
                *at = cursor + 1;
            }
            cursor = target;
            redirected = true;
            continue;
        }
        if size == 0 {
            if !redirected {
                *at = cursor;
            }
            return Ok(labels);
        }
        let end = cursor + usize::from(size);
        let octets = packet
            .get(cursor..end)
            .filter(|octets| size <= 63 && octets.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-'))
            .ok_or(FAILED)?;
        if !labels.is_empty() {
            labels.push('.');
        }
        labels.extend(octets.iter().map(|b| char::from(b.to_ascii_lowercase())));
        if labels.len() > 253 {
            return Err(FAILED);
        }
        cursor = end;
    }
    Err(FAILED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_aliases_share_the_eight_query_limit() {
        let mut queries = 0;
        let result = resolve_with("api.example.net", |query, packet| {
            queries += 1;
            let mut reply = query.to_vec();
            reply[2..4].copy_from_slice(&[0x81, 0x80]);
            reply[6..8].copy_from_slice(&[0, 1]);
            let label = format!("alias{queries}");
            let size = (label.len() + 14) as u8;
            reply.extend([0xc0, 12, 0, 5, 0, 1, 0, 0, 0, 0, 0, size]);
            reply.push(label.len() as u8);
            reply.extend(label.as_bytes());
            reply.extend(b"\x07example\x03net\x00");
            packet[..reply.len()].copy_from_slice(&reply);
            Ok(reply.len())
        });
        assert_eq!(result, Err("DNS exceeded eight queries"));
        assert_eq!(queries, 8);
    }

    #[test]
    fn dns_rejects_truncated_authority_and_additional_records_after_a_valid_answer() {
        let id = [0x21, 0x43];
        let owner = "api.example.net";
        let mut packet =
            b"\x21\x43\x81\x80\x00\x01\x00\x01\x00\x00\x00\x00\x03api\x07example\x03net\x00\x00\x01\x00\x01".to_vec();
        let rr = [0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 0, 0, 4, 8, 8, 8, 8];
        packet.extend(rr);
        for count in [9, 11] {
            packet[count] = 1;
            let start = packet.len();
            for bytes in 0..rr.len() {
                packet.extend(&rr[..bytes]);
                assert!(answer(&packet, id, owner, 1).is_err(), "section {count}, bytes {bytes}");
                packet.truncate(start);
            }
            packet.extend(rr);
            assert_eq!(answer(&packet, id, owner, 1).expect("complete sections").len(), 1);
            packet.truncate(start);
            packet[count] = 0;
        }
    }
}
