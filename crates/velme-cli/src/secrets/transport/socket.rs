use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::Arc;

use rustix::{
    event::PollFlags,
    io::Errno,
    net::{self, AddressFamily, SocketType},
};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned, pki_types::ServerName};

use super::{Deadline, Wire, poll, waiting};

pub(super) fn open<'a>(
    address: IpAddr,
    host: &str,
    deadline: &'a Deadline<'_>,
) -> Result<Box<dyn Wire + 'a>, &'static str> {
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| "TLS configuration failed")?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    config.resumption = rustls::client::Resumption::disabled();
    let name = ServerName::try_from(host.to_owned()).map_err(|_| "invalid TLS server name")?;
    let mut tls = ClientConnection::new(Arc::new(config), name).map_err(|_| "TLS configuration failed")?;

    deadline.remaining().map_err(|_| "the send stopped")?;
    let address = SocketAddr::new(address, 443);
    let family = if address.is_ipv4() {
        AddressFamily::INET
    } else {
        AddressFamily::INET6
    };
    let socket = new_socket(family).map_err(|_| "connection setup failed")?;
    deadline.remaining().map_err(|_| "the send stopped")?;
    match net::connect(&socket, &address) {
        Ok(()) => {}
        Err(Errno::INPROGRESS | Errno::INTR) => {
            poll(&socket, PollFlags::OUT, deadline).map_err(|_| "connection failed")?;
            net::sockopt::socket_error(&socket)
                .and_then(|status| status)
                .map_err(|_| "connection failed")?;
        }
        Err(_) => return Err("connection failed"),
    }
    let mut socket = TimedSocket {
        io: TcpStream::from(socket),
        deadline,
        wrote: false,
    };
    while tls.is_handshaking() {
        deadline.remaining().map_err(|_| "the send stopped")?;
        tls.complete_io(&mut socket).map_err(|_| "TLS handshake failed")?;
    }
    if tls.wants_write() {
        tls.complete_io(&mut socket).map_err(|_| "TLS handshake failed")?;
    }
    socket.wrote = false;
    Ok(Box::new(StreamOwned::new(tls, socket)))
}

#[cfg(not(target_vendor = "apple"))]
fn new_socket(family: AddressFamily) -> rustix::io::Result<rustix::fd::OwnedFd> {
    use rustix::net::SocketFlags;
    net::socket_with(
        family,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )
}

#[cfg(target_vendor = "apple")]
fn new_socket(family: AddressFamily) -> rustix::io::Result<rustix::fd::OwnedFd> {
    use rustix::{
        fs::{self, OFlags},
        io::{self, FdFlags},
    };
    let socket = net::socket(family, SocketType::STREAM, None)?;
    io::fcntl_setfd(&socket, FdFlags::CLOEXEC)?;
    fs::fcntl_setfl(&socket, OFlags::NONBLOCK)?;
    Ok(socket)
}

struct TimedSocket<'a, 'stop> {
    io: TcpStream,
    deadline: &'a Deadline<'stop>,
    wrote: bool,
}

impl Wire for StreamOwned<ClientConnection, TimedSocket<'_, '_>> {
    fn may_have_sent(&self) -> bool {
        self.sock.wrote
    }
}

impl Read for TimedSocket<'_, '_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            self.deadline.remaining()?;
            match self.io.read(bytes) {
                Err(error) if waiting(&error) => poll(&self.io, PollFlags::IN, self.deadline)?,
                result => return result,
            }
        }
    }
}

impl Write for TimedSocket<'_, '_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        loop {
            self.deadline.remaining()?;
            match self.io.write(bytes) {
                Err(error) if waiting(&error) => poll(&self.io, PollFlags::OUT, self.deadline)?,
                Ok(n) => {
                    self.wrote |= n != 0;
                    return Ok(n);
                }
                result => return result,
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.deadline.remaining().map(|_| ())
    }
}
