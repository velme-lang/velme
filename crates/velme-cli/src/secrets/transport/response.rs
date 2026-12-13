use std::io::Read;

use velme_builtins::Value;
use velme_builtins::send;
use velme_runtime::FetchCredentials;

const HEADER_BYTES: usize = 16 * 1024;
const METADATA_BYTES: usize = 32 * 1024;
pub(super) const REFLECTION: &str = "the response contains sensitive material";
type Result<T> = std::result::Result<T, &'static str>;

pub(crate) struct Response {
    pub status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Response {
    pub fn value(self) -> Value {
        Value::record(
            "HttpResponse",
            vec![
                ("status".into(), Value::Number(u64::from(self.status).into())),
                (
                    "headers".into(),
                    Value::list(
                        self.headers
                            .into_iter()
                            .map(|(name, value)| {
                                Value::record(
                                    "HttpHeader",
                                    vec![
                                        ("name".into(), Value::text(&name)),
                                        ("value".into(), Value::text(&value)),
                                    ],
                                )
                            })
                            .collect(),
                    ),
                ),
                ("body".into(), Value::text(&self.body)),
            ],
        )
    }
}

pub(super) fn read(
    input: impl Read,
    immediate: bool,
    body_limit: usize,
    screening: &FetchCredentials,
    screen_location: &dyn Fn(&str) -> Result<()>,
) -> Result<Response> {
    let mut reader = Reader {
        input,
        metadata: 0,
        headers: 0,
        fields: 0,
        screening,
        screen_location,
    };
    let mut line = [0; METADATA_BYTES];
    for informational in 0..=8 {
        let status_line = reader.line(&mut line, false)?;
        reader.screen(status_line)?;
        let status = status(status_line)?;
        if status == 101 {
            return Err("protocol upgrades are refused");
        }
        let interim = status < 200;
        if interim && informational == 8 {
            return Err("the response has more than eight informational blocks");
        }
        let mut block = Block::default();
        while let Some((name, value)) = reader.field(&mut line)? {
            block.field(name, value, immediate && !interim)?;
        }
        for (name, value) in &block.selected {
            reader.screen(name.as_bytes())?;
            reader.screen(value.as_bytes())?;
        }
        if block.chunked && block.length.is_some() {
            return Err("ambiguous response framing");
        }
        if interim {
            continue;
        }
        let status_number = i64::from(status);
        let headers = block
            .selected
            .iter()
            .map(|(name, value)| Some((name.as_str(), value.as_str())));
        if immediate {
            send::validate_response(status_number, "", headers.clone())
                .map_err(|_| "the normalized response headers exceed their bound")?;
        }
        let body = if immediate && send::response_has_body(status_number) {
            reader.body(&mut line, &block, body_limit)?
        } else {
            String::new()
        };
        if immediate {
            send::validate_response(status_number, &body, headers)?;
        }
        return Ok(Response {
            status,
            headers: block.selected,
            body,
        });
    }
    Err("the response has no final status")
}

fn status(line: &[u8]) -> Result<u16> {
    let rest = line
        .strip_prefix(b"HTTP/1.1 ")
        .or_else(|| line.strip_prefix(b"HTTP/1.0 "))
        .ok_or("invalid HTTP/1 response status")?;
    let [a @ b'1'..=b'5', b @ b'0'..=b'9', c @ b'0'..=b'9', tail @ ..] = rest else {
        return Err("invalid HTTP response status");
    };
    if !tail.is_empty() && !tail.starts_with(b" ") {
        return Err("invalid HTTP response status");
    }
    Ok(u16::from(a - b'0') * 100 + u16::from(b - b'0') * 10 + u16::from(c - b'0'))
}

#[derive(Default)]
struct Block {
    selected: Vec<(String, String)>,
    length: Option<u64>,
    chunked: bool,
}

impl Block {
    fn field(&mut self, name: &str, value: &[u8], capture: bool) -> Result<()> {
        if name.eq_ignore_ascii_case("upgrade") {
            return Err("protocol upgrades are refused");
        }
        if name.eq_ignore_ascii_case("content-encoding") && !value.eq_ignore_ascii_case(b"identity") {
            return Err("the response encoding is not identity");
        }
        if name.eq_ignore_ascii_case("content-length") {
            let length = decimal(value).ok_or("invalid response content length")?;
            if self.length.replace(length).is_some_and(|previous| previous != length) {
                return Err("conflicting response content lengths");
            }
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            if self.chunked || !value.eq_ignore_ascii_case(b"chunked") {
                return Err("unsupported response transfer encoding");
            }
            self.chunked = true;
        }
        if capture {
            let name = name.to_ascii_lowercase();
            if send::response_header_allowed(&name) {
                self.selected.push((name, header_text(value).into_owned()));
            }
        }
        Ok(())
    }
}

fn header_text(value: &[u8]) -> std::borrow::Cow<'_, str> {
    match std::str::from_utf8(value) {
        Ok(value) => value.into(),
        Err(_) => std::borrow::Cow::Owned(value.iter().copied().map(char::from).collect()),
    }
}

fn decimal(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

fn token_byte(byte: &u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^`_|~".contains(byte)
}

fn chunk_size(line: &[u8]) -> Option<u64> {
    let digits = line.iter().take_while(|byte| byte.is_ascii_hexdigit()).count();
    let (size, mut rest) = line.split_at(digits);
    let size = u64::from_str_radix(std::str::from_utf8(size).ok()?, 16).ok()?;
    while !rest.is_empty() {
        let extension = skip_ows(rest).strip_prefix(b";").map(skip_ows)?;
        let name_end = extension.iter().take_while(|byte| token_byte(byte)).count();
        if name_end == 0 {
            return None;
        }
        rest = extension.get(name_end..)?;
        if let Some(value) = skip_ows(rest).strip_prefix(b"=").map(skip_ows) {
            rest = if let Some(quoted) = value.strip_prefix(b"\"") {
                quoted_tail(quoted)?
            } else {
                let end = value.iter().take_while(|byte| token_byte(byte)).count();
                if end == 0 {
                    return None;
                }
                value.get(end..)?
            };
        }
    }
    Some(size)
}

fn skip_ows(mut bytes: &[u8]) -> &[u8] {
    while let Some((b' ' | b'\t', rest)) = bytes.split_first() {
        bytes = rest;
    }
    bytes
}

fn quoted_tail(mut bytes: &[u8]) -> Option<&[u8]> {
    while let Some((&byte, rest)) = bytes.split_first() {
        bytes = rest;
        match byte {
            b'"' => return Some(rest),
            b'\\' => {
                let (&escaped, rest) = bytes.split_first()?;
                if !quoted_byte(escaped) {
                    return None;
                }
                bytes = rest;
            }
            byte if quoted_byte(byte) => {}
            _ => return None,
        }
    }
    None
}

fn quoted_byte(byte: u8) -> bool {
    byte == b'\t' || byte >= b' ' && byte != 0x7f
}

struct Reader<'a, R> {
    input: R,
    metadata: usize,
    headers: usize,
    fields: usize,
    screening: &'a FetchCredentials,
    screen_location: &'a dyn Fn(&str) -> Result<()>,
}

impl<R: Read> Reader<'_, R> {
    fn charge(&mut self, bytes: usize, header: bool) -> Result<()> {
        self.metadata += bytes;
        if self.metadata > METADATA_BYTES {
            return Err("the response exceeds 32 KiB of parser metadata");
        }
        if header {
            self.headers += bytes;
            if self.headers > HEADER_BYTES {
                return Err("the response exceeds 16 KiB of headers");
            }
        }
        Ok(())
    }

    fn line<'a>(&mut self, line: &'a mut [u8], field: bool) -> Result<&'a [u8]> {
        let mut used = 0;
        let mut next = [0];
        while self.input.read(&mut next).map_err(|_| "response read failed")? != 0 {
            let [byte] = next;
            if field && used == 0 && byte != b'\r' {
                self.fields += 1;
                if self.fields > 64 {
                    return Err("the response exceeds 64 header fields");
                }
            }
            let header = field && (used == 0 && byte != b'\r' || used != 0 && line.first() != Some(&b'\r'));
            self.charge(1, header)?;
            *line.get_mut(used).ok_or("a response metadata line is too long")? = byte;
            used += 1;
            if byte == b'\n' {
                return line
                    .get(..used)
                    .and_then(|line| line.strip_suffix(b"\r\n"))
                    .ok_or("invalid response line delimiter");
            }
        }
        Err("incomplete HTTP response")
    }

    fn field<'a>(&mut self, line: &'a mut [u8]) -> Result<Option<(&'a str, &'a [u8])>> {
        let line = self.line(line, true)?;
        if line.is_empty() {
            return Ok(None);
        }
        self.screen(line)?;
        let colon = line
            .iter()
            .position(|byte| *byte == b':')
            .ok_or("invalid response header field")?;
        let name = line
            .get(..colon)
            .filter(|name| !name.is_empty() && name.iter().all(token_byte))
            .ok_or("invalid response header name")?;
        let value = line.get(colon + 1..).ok_or("invalid response header field")?;
        if !send::response_header_value_valid(value) {
            return Err("invalid response header value");
        }
        let name = std::str::from_utf8(name).map_err(|_| "invalid response header name")?;
        let value = value.trim_ascii();
        if name.eq_ignore_ascii_case("location") {
            (self.screen_location)(&header_text(value))?;
        }
        Ok(Some((name, value)))
    }

    fn screen(&self, bytes: &[u8]) -> Result<()> {
        if self.screening.contains_bytes(bytes) {
            return Err(REFLECTION);
        }
        Ok(())
    }

    fn body(&mut self, line: &mut [u8], block: &Block, limit: usize) -> Result<String> {
        let mut body = Vec::new();
        if block.chunked {
            loop {
                let size = self.line(line, false)?;
                self.screen(size)?;
                let size = chunk_size(size).ok_or("invalid response chunk size or extension")?;
                if size == 0 {
                    while let Some((name, value)) = self.field(line)? {
                        if name.eq_ignore_ascii_case("transfer-encoding") || name.eq_ignore_ascii_case("content-length")
                        {
                            return Err("framing fields in response trailers are refused");
                        }
                        Block::default().field(name, value, false)?;
                    }
                    break;
                }
                self.copy(&mut body, Some(size), limit)?;
                self.charge(2, false)?;
                let mut delimiter = [0; 2];
                self.input
                    .read_exact(&mut delimiter)
                    .map_err(|_| "incomplete response chunk")?;
                if delimiter != *b"\r\n" {
                    return Err("invalid response chunk delimiter");
                }
            }
        } else {
            self.copy(&mut body, block.length, limit)?;
        }
        self.screen(&body)?;
        String::from_utf8(body).map_err(|_| "the response body is not UTF-8")
    }

    fn copy(&mut self, body: &mut Vec<u8>, size: Option<u64>, limit: usize) -> Result<()> {
        let allowance = (limit + 1 - body.len()) as u64;
        let read_limit = size.map_or(allowance, |size| size.min(allowance));
        let read = (&mut self.input)
            .take(read_limit)
            .read_to_end(body)
            .map_err(|_| "response body read failed")?;
        if body.len() > limit {
            return Err("the response body exceeds send_max_response_bytes");
        }
        if size.is_some_and(|size| size != read as u64) {
            return Err("incomplete response body");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screening() -> FetchCredentials {
        FetchCredentials::new(
            Default::default(),
            [
                ("key".into(), "sensitive-value".into()),
                ("second".into(), "sénsitive-value".into()),
            ]
            .into(),
        )
    }

    fn refuses(wire: impl AsRef<[u8]>, reason: &str) {
        assert_eq!(
            read(wire.as_ref(), true, 5, &screening(), &|_| Ok(())).err(),
            Some(reason)
        );
    }

    #[test]
    fn ac_run_64_wire_response_trims_padded_header_values() {
        let wire = b"HTTP/1.1 200\r\nRetry-After: \t60\t \r\nContent-Length: 0\r\n\r\n";
        let response = read(&wire[..], true, 5, &screening(), &|_| Ok(())).expect("padded wire header");
        assert_eq!(response.headers, [("retry-after".into(), "60".into())]);
    }

    #[test]
    fn cumulative_header_and_metadata_limits_cover_interim_blocks_and_trailers() {
        let interim = "HTTP/1.1 103 Early Hints\r\nX-A: b\r\n\r\n";
        refuses(
            format!("{}HTTP/1.1 204 No Content\r\n\r\n", interim.repeat(9)),
            "the response has more than eight informational blocks",
        );
        let fields = "X-A: b\r\n".repeat(32);
        refuses(
            format!("HTTP/1.1 103\r\n{fields}\r\nHTTP/1.1 200\r\n{fields}Transfer-Encoding: chunked\r\n\r\n"),
            "the response exceeds 64 header fields",
        );
        let header = "x".repeat(8192);
        refuses(
            format!(
                "HTTP/1.1 103\r\nX-A: {header}\r\n\r\nHTTP/1.1 200\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nX-A: {header}\r\n\r\n"
            ),
            "the response exceeds 16 KiB of headers",
        );
        let not_quite_full = "x".repeat(16_400);
        refuses(
            format!(
                "HTTP/1.1 200\r\nTransfer-Encoding: chunked\r\n\r\n1;{not_quite_full}\r\nx\r\n1;{not_quite_full}\r\ny\r\n0\r\nRetry-After: 1\r\n\r\n"
            ),
            "the response exceeds 32 KiB of parser metadata",
        );
    }

    #[test]
    fn header_parsing_leaves_body_unread_until_the_immediate_allowance_applies() {
        let head = b"HTTP/1.1 103\r\n\r\nHTTP/1.1 200\r\nContent-Length: 4096\r\n\r\n";
        let mut wire = head.to_vec();
        wire.extend([b'x'; 4096]);
        let mut input = std::io::Cursor::new(wire);
        let screening = screening();
        assert!(read(&mut input, false, 1, &screening, &|_| Ok(())).is_ok());
        assert_eq!(input.position(), head.len() as u64);
        input.set_position(0);
        assert_eq!(
            read(&mut input, true, 1, &screening, &|_| Ok(())).err(),
            Some("the response body exceeds send_max_response_bytes")
        );
        assert_eq!(input.position(), head.len() as u64 + 2);
    }

    #[test]
    fn rejects_malformed_chunk_extensions_and_accepts_complete_ones() {
        for extension in [
            ";",
            ";=value",
            ";x=",
            ";x=\"unclosed",
            ";x=\"bad\u{7f}\"",
            ";x=a b",
            ";x ",
            " ",
        ] {
            refuses(
                format!("HTTP/1.1 200\r\nTransfer-Encoding: chunked\r\n\r\n1{extension}\r\nx\r\n0\r\n\r\n"),
                "invalid response chunk size or extension",
            );
        }
        let input = b"HTTP/1.1 200\r\nTransfer-Encoding: chunked\r\n\r\n1 \t; flag; item = \"a;\\\"b\"\r\nx\r\n0; end=ok\r\n\r\n";
        assert_eq!(
            read(input.as_slice(), true, 1, &screening(), &|_| Ok(()))
                .expect("valid chunk")
                .body,
            "x"
        );
    }

    #[test]
    fn response_screening_upgrade_encoding_utf8_and_body_limit() {
        for wire in [
            "HTTP/1.1 101\r\n\r\n",
            "HTTP/1.1 103\r\nUpgrade: websocket\r\n\r\nHTTP/1.1 200\r\n\r\n",
        ] {
            refuses(wire, "protocol upgrades are refused");
        }
        refuses(
            "HTTP/1.1 200\r\nContent-Encoding: gzip\r\n\r\n",
            "the response encoding is not identity",
        );
        refuses(
            b"HTTP/1.1 200\r\nContent-Length: 1\r\n\r\n\xff",
            "the response body is not UTF-8",
        );
        refuses(
            "HTTP/1.1 200\r\n\r\n123456",
            "the response body exceeds send_max_response_bytes",
        );
        for wire in [
            "HTTP/1.1 103\r\nLink: sensitive-value\r\n\r\nHTTP/1.1 200\r\n\r\n",
            "HTTP/1.1 200\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nX-Secret: sensitive-value\r\n\r\n",
            "HTTP/1.1 200\r\n\r\nsensitive-value",
        ] {
            assert_eq!(
                read(wire.as_bytes(), true, 32, &screening(), &|_| Ok(())).err(),
                Some(REFLECTION)
            );
        }
        refuses(b"HTTP/1.1 200\r\nLocation: s\xe9nsitive-value\r\n\r\n", REFLECTION);
        let wire = b"HTTP/1.1 200\r\nLocation: /next\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nHi\r\n0\r\nRetry-After: 9\r\n\r\n";
        let response = read(&wire[..], true, 2, &screening(), &|_| Ok(())).expect("bounded response");
        assert_eq!(response.headers, [("location".into(), "/next".into())]);
        assert_eq!(response.body, "Hi");
        let staged = b"HTTP/1.1 200\r\nX-Secret: sensitive-value\r\n\r\n";
        assert_eq!(
            read(&staged[..], false, 0, &screening(), &|_| Ok(())).err(),
            Some(REFLECTION)
        );
    }
}
