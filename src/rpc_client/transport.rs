//! Minimal HTTP/1.1 keep-alive transport bound strictly to loopback (`127.0.0.1`).

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;

/// Errors returned by [`HttpTransport::post_json`].
#[derive(Debug)]
pub enum TransportError {
    Io(io::Error),
    Timeout,
    InvalidHttp(String),
    ResponseTooLarge,
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportError::Io(err) => write!(f, "HTTP transport I/O error: {err}"),
            TransportError::Timeout => f.write_str("HTTP request timed out"),
            TransportError::InvalidHttp(msg) => write!(f, "invalid HTTP response: {msg}"),
            TransportError::ResponseTooLarge => f.write_str("HTTP response exceeded 64 MiB limit"),
        }
    }
}

impl std::error::Error for TransportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TransportError::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for TransportError {
    fn from(err: io::Error) -> Self {
        TransportError::Io(err)
    }
}

/// Minimal keep-alive HTTP/1.1 client for local aria2 JSON-RPC communication.
pub struct HttpTransport {
    addr: SocketAddr,
    conn: Option<BufReader<TcpStream>>,
    timeout: Duration,
}

impl HttpTransport {
    /// Creates a new transport targeting `127.0.0.1:<port>`.
    pub fn new(port: u16, timeout: Duration) -> Self {
        Self {
            addr: SocketAddr::from(([127, 0, 0, 1], port)),
            conn: None,
            timeout,
        }
    }

    /// Sends a `POST` request with `application/json` body and returns `(status_code, response_body)`.
    ///
    /// Reuses an existing keep-alive connection when available; if the reused socket fails
    /// (for example because aria2 closed an idle keep-alive socket), reconnects and retries once.
    pub async fn post_json(
        &mut self,
        path: &str,
        body: &[u8],
    ) -> Result<(u16, Vec<u8>), TransportError> {
        let request = build_post_request(self.addr, path, body);
        let timeout_dur = self.timeout;

        // Take ownership of any cached socket so a cancellation/timeout never leaves a dirty stream.
        let cached = self.conn.take();
        let addr = self.addr;

        let res = tokio::time::timeout(timeout_dur, async {
            if let Some(mut stream) = cached {
                match send_and_read(&mut stream, &request).await {
                    Ok((status, resp_body, close)) => {
                        let next_conn = if close { None } else { Some(stream) };
                        return Ok((status, resp_body, next_conn));
                    }
                    Err(TransportError::ResponseTooLarge) => {
                        return Err(TransportError::ResponseTooLarge);
                    }
                    Err(TransportError::InvalidHttp(msg)) => {
                        return Err(TransportError::InvalidHttp(msg));
                    }
                    Err(TransportError::Io(_) | TransportError::Timeout) => {
                        // Server may have closed an idle keep-alive socket; retry once on a fresh socket.
                    }
                }
            }

            let mut fresh = BufReader::new(TcpStream::connect(addr).await?);
            let (status, resp_body, close) = send_and_read(&mut fresh, &request).await?;
            let next_conn = if close { None } else { Some(fresh) };
            Ok((status, resp_body, next_conn))
        })
        .await;

        match res {
            Ok(Ok((status, resp_body, next_conn))) => {
                self.conn = next_conn;
                Ok((status, resp_body))
            }
            Ok(Err(err)) => Err(err),
            Err(_) => Err(TransportError::Timeout),
        }
    }
}

fn build_post_request(addr: SocketAddr, path: &str, body: &[u8]) -> Vec<u8> {
    let header = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: {addr}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: keep-alive\r\n\
         \r\n",
        body.len()
    );
    let mut buf = Vec::with_capacity(header.len() + body.len());
    buf.extend_from_slice(header.as_bytes());
    buf.extend_from_slice(body);
    buf
}

async fn send_and_read(
    reader: &mut BufReader<TcpStream>,
    request: &[u8],
) -> Result<(u16, Vec<u8>, bool), TransportError> {
    reader.get_mut().write_all(request).await?;
    reader.get_mut().flush().await?;

    let mut header_bytes = 0usize;
    let status_line = read_header_line(reader, &mut header_bytes).await?;
    let status = parse_status_line(&status_line)?;

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    let mut close = false;

    loop {
        let line = read_header_line(reader, &mut header_bytes).await?;
        if line.is_empty() {
            break;
        }
        if let Some((name, val)) = line.split_once(':') {
            let name_lower = name.trim().to_ascii_lowercase();
            let val_trimmed = val.trim();
            match name_lower.as_str() {
                "content-length" => {
                    let len = val_trimmed.parse::<usize>().map_err(|_| {
                        TransportError::InvalidHttp("invalid Content-Length header".into())
                    })?;
                    if len > MAX_RESPONSE_BYTES {
                        return Err(TransportError::ResponseTooLarge);
                    }
                    content_length = Some(len);
                }
                "transfer-encoding" => {
                    if val_trimmed.to_ascii_lowercase().contains("chunked") {
                        chunked = true;
                    }
                }
                "connection" if val_trimmed.to_ascii_lowercase().contains("close") => {
                    close = true;
                }
                _ => {}
            }
        }
    }

    let body = if chunked {
        read_chunked_body(reader).await?
    } else if let Some(len) = content_length {
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf).await?;
        buf
    } else if status == 204 || status == 304 {
        Vec::new()
    } else {
        close = true;
        read_until_eof_bounded(reader).await?
    };

    Ok((status, body, close))
}

async fn read_header_line(
    reader: &mut BufReader<TcpStream>,
    total_header_bytes: &mut usize,
) -> Result<String, TransportError> {
    let mut line = String::new();
    let n = reader.read_line(&mut line).await?;
    if n == 0 {
        return Err(TransportError::Io(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "connection closed before headers completed",
        )));
    }
    *total_header_bytes += n;
    if *total_header_bytes > MAX_HEADER_BYTES {
        return Err(TransportError::ResponseTooLarge);
    }
    while line.ends_with(['\r', '\n']) {
        line.pop();
    }
    Ok(line)
}

fn parse_status_line(line: &str) -> Result<u16, TransportError> {
    let mut parts = line.split_ascii_whitespace();
    let version = parts
        .next()
        .ok_or_else(|| TransportError::InvalidHttp("empty HTTP status line".into()))?;
    if !version.starts_with("HTTP/1.") {
        return Err(TransportError::InvalidHttp(format!(
            "unsupported HTTP version: {version}"
        )));
    }
    let code_str = parts
        .next()
        .ok_or_else(|| TransportError::InvalidHttp("missing HTTP status code".into()))?;
    code_str
        .parse::<u16>()
        .map_err(|_| TransportError::InvalidHttp(format!("invalid HTTP status code: {code_str}")))
}

async fn read_chunked_body(reader: &mut BufReader<TcpStream>) -> Result<Vec<u8>, TransportError> {
    let mut out = Vec::new();
    let mut line_budget = 0usize;

    loop {
        let size_line = read_header_line(reader, &mut line_budget).await?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_part, 16)
            .map_err(|_| TransportError::InvalidHttp(format!("invalid chunk size: {size_line}")))?;

        if chunk_len == 0 {
            // Drain optional trailers up to the terminating blank line.
            loop {
                let trailer = read_header_line(reader, &mut line_budget).await?;
                if trailer.is_empty() {
                    break;
                }
            }
            break;
        }

        if out.len().saturating_add(chunk_len) > MAX_RESPONSE_BYTES {
            return Err(TransportError::ResponseTooLarge);
        }

        let start = out.len();
        out.resize(start + chunk_len, 0);
        reader.read_exact(&mut out[start..]).await?;

        // Consume chunk terminator (`\r\n` or `\n`).
        let mut crlf = String::new();
        let n = reader.read_line(&mut crlf).await?;
        if n == 0 || (crlf != "\r\n" && crlf != "\n") {
            return Err(TransportError::InvalidHttp(
                "missing CRLF after chunk payload".into(),
            ));
        }
    }

    Ok(out)
}

async fn read_until_eof_bounded(
    reader: &mut BufReader<TcpStream>,
) -> Result<Vec<u8>, TransportError> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > MAX_RESPONSE_BYTES {
            return Err(TransportError::ResponseTooLarge);
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}
