//! Minimal HTTP/1.1 keep-alive transport bound strictly to loopback (`127.0.0.1`).

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_CHUNK_LINE_BYTES: usize = 4 * 1024;
const MAX_CRLF_BYTES: usize = 4;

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
            Self::Io(err) => write!(f, "HTTP transport I/O error: {err}"),
            Self::Timeout => f.write_str("HTTP request timed out"),
            Self::InvalidHttp(msg) => write!(f, "invalid HTTP response: {msg}"),
            Self::ResponseTooLarge => f.write_str("HTTP response exceeded 64 MiB limit"),
        }
    }
}

impl std::error::Error for TransportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for TransportError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Minimal keep-alive HTTP/1.1 client for local aria2 JSON-RPC communication.
pub struct HttpTransport {
    addr: SocketAddr,
    conn: Option<BufReader<TcpStream>>,
    timeout: Duration,
}

enum ReuseError {
    /// Socket died while writing the request or before any response byte arrived;
    /// safe to reconnect and retry once on a fresh loopback socket.
    Retryable(io::Error),
    /// Server already began responding or violated HTTP framing; never replay POST.
    Fatal(TransportError),
}

struct ResponseHeaders {
    status: u16,
    content_length: Option<usize>,
    chunked: bool,
    close: bool,
}

impl HttpTransport {
    /// Creates a new transport targeting `127.0.0.1:<port>`.
    #[must_use]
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
    /// before any response byte arrives (for example because aria2 closed an idle keep-alive
    /// socket), reconnects and retries once.
    ///
    /// # Errors
    ///
    /// Returns [`TransportError`] if `path` is invalid, the connection times out, an I/O error
    /// occurs, the HTTP response framing is invalid, or the response exceeds size limits.
    pub async fn post_json(
        &mut self,
        path: &str,
        body: &[u8],
    ) -> Result<(u16, Vec<u8>), TransportError> {
        self.post_json_with_retry(path, body, true).await
    }

    /// Sends a JSON `POST` request with explicit control over whether an EOF after writing
    /// the request on a reused keep-alive socket may be replayed on a fresh connection.
    ///
    /// Set `allow_eof_replay = false` for non-idempotent mutations (`aria2.addUri`, etc.) so
    /// an ambiguous disconnect after transmitting the request never creates duplicate tasks.
    ///
    /// # Errors
    ///
    /// Returns [`TransportError`] on invalid path, timeout, I/O, framing, or size-limit errors.
    pub async fn post_json_with_retry(
        &mut self,
        path: &str,
        body: &[u8],
        allow_eof_replay: bool,
    ) -> Result<(u16, Vec<u8>), TransportError> {
        let request = build_post_request(self.addr, path, body)?;
        let timeout_dur = self.timeout;
        let addr = self.addr;

        // Take ownership of any cached socket so a cancellation/timeout never leaves a dirty stream.
        let cached = self.conn.take();

        let Ok(res) = tokio::time::timeout(
            timeout_dur,
            exchange_with_retry(addr, cached, &request, allow_eof_replay),
        )
        .await
        else {
            return Err(TransportError::Timeout);
        };

        let (status, resp_body, next_conn) = res?;
        self.conn = next_conn;
        Ok((status, resp_body))
    }
}

async fn exchange_with_retry(
    addr: SocketAddr,
    cached: Option<BufReader<TcpStream>>,
    request: &[u8],
    allow_eof_replay: bool,
) -> Result<(u16, Vec<u8>, Option<BufReader<TcpStream>>), TransportError> {
    if let Some(mut stream) = cached
        && is_idle_connection_reusable(&stream)
    {
        match send_and_read(&mut stream, request, allow_eof_replay).await {
            Ok((status, body, close)) => {
                let next_conn = (!close).then_some(stream);
                return Ok((status, body, next_conn));
            }
            Err(ReuseError::Fatal(err)) => return Err(err),
            Err(ReuseError::Retryable(_)) => {
                // Server closed an idle keep-alive socket before processing; reconnect once.
            }
        }
    }

    let mut fresh = BufReader::new(TcpStream::connect(addr).await?);
    let (status, body, close) = send_and_read(&mut fresh, request, false)
        .await
        .map_err(|err| match err {
            ReuseError::Retryable(io_err) => TransportError::Io(io_err),
            ReuseError::Fatal(fatal) => fatal,
        })?;
    let next_conn = (!close).then_some(fresh);
    Ok((status, body, next_conn))
}

/// Checks non-blockingly whether an idle keep-alive socket is still open and clean before writing.
///
/// Only `WouldBlock` indicates a healthy idle socket; `Ok(0)` (FIN), `Ok(n > 0)` (unexpected
/// unread bytes), or any socket error means the cached connection must be discarded before sending.
fn is_idle_connection_reusable(reader: &BufReader<TcpStream>) -> bool {
    if !reader.buffer().is_empty() {
        return false;
    }
    let mut probe = [0u8; 1];
    matches!(
        reader.get_ref().try_read(&mut probe),
        Err(err) if err.kind() == io::ErrorKind::WouldBlock
    )
}

fn build_post_request(
    addr: SocketAddr,
    path: &str,
    body: &[u8],
) -> Result<Vec<u8>, TransportError> {
    if !path.starts_with('/')
        || path
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(TransportError::InvalidHttp(format!(
            "invalid request path: {path}"
        )));
    }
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
    Ok(buf)
}

async fn send_and_read(
    reader: &mut BufReader<TcpStream>,
    request: &[u8],
    allow_eof_replay: bool,
) -> Result<(u16, Vec<u8>, bool), ReuseError> {
    reader
        .get_mut()
        .write_all(request)
        .await
        .map_err(ReuseError::Retryable)?;
    reader
        .get_mut()
        .flush()
        .await
        .map_err(ReuseError::Retryable)?;

    // Wait for the very first response byte before committing; EOF/reset here is only replayed
    // for idempotent requests so mutating RPCs are never duplicated on ambiguous disconnects.
    let first_buf = reader.fill_buf().await.map_err(|err| {
        if allow_eof_replay {
            ReuseError::Retryable(err)
        } else {
            ReuseError::Fatal(TransportError::Io(err))
        }
    })?;
    if first_buf.is_empty() {
        let eof = io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "connection closed before status line",
        );
        return Err(if allow_eof_replay {
            ReuseError::Retryable(eof)
        } else {
            ReuseError::Fatal(TransportError::Io(eof))
        });
    }

    let mut headers = read_response_headers(reader)
        .await
        .map_err(ReuseError::Fatal)?;
    let body = read_response_body(reader, &mut headers)
        .await
        .map_err(ReuseError::Fatal)?;

    Ok((headers.status, body, headers.close))
}

async fn read_response_headers(
    reader: &mut BufReader<TcpStream>,
) -> Result<ResponseHeaders, TransportError> {
    let mut header_bytes = 0usize;
    let status_line = read_bounded_line(reader, MAX_HEADER_BYTES, &mut header_bytes).await?;
    let (status, is_http_10) = parse_status_line(&status_line)?;

    let mut headers = ResponseHeaders {
        status,
        content_length: None,
        chunked: false,
        close: is_http_10,
    };

    loop {
        let line = read_bounded_line(reader, MAX_HEADER_BYTES, &mut header_bytes).await?;
        if line.is_empty() {
            break;
        }
        apply_header_line(&line, &mut headers)?;
    }

    Ok(headers)
}

fn apply_header_line(line: &str, headers: &mut ResponseHeaders) -> Result<(), TransportError> {
    let Some((name, val)) = line.split_once(':') else {
        return Ok(());
    };
    let name = name.trim();
    let val = val.trim();

    if name.eq_ignore_ascii_case("content-length") {
        let len = val
            .parse::<usize>()
            .map_err(|_| TransportError::InvalidHttp("invalid Content-Length header".into()))?;
        if len > MAX_RESPONSE_BYTES {
            return Err(TransportError::ResponseTooLarge);
        }
        if let Some(prev) = headers.content_length
            && prev != len
        {
            return Err(TransportError::InvalidHttp(
                "conflicting Content-Length headers".into(),
            ));
        }
        headers.content_length = Some(len);
    } else if name.eq_ignore_ascii_case("transfer-encoding") {
        if has_header_token(val, "chunked") {
            headers.chunked = true;
        }
    } else if name.eq_ignore_ascii_case("connection") {
        if has_header_token(val, "close") {
            headers.close = true;
        } else if has_header_token(val, "keep-alive") {
            headers.close = false;
        }
    }

    Ok(())
}

fn has_header_token(value: &str, token: &str) -> bool {
    value
        .split(',')
        .any(|part| part.trim().eq_ignore_ascii_case(token))
}

async fn read_response_body(
    reader: &mut BufReader<TcpStream>,
    headers: &mut ResponseHeaders,
) -> Result<Vec<u8>, TransportError> {
    if headers.chunked {
        return read_chunked_body(reader).await;
    }
    if let Some(len) = headers.content_length {
        let mut buf = Vec::with_capacity(len.min(64 * 1024));
        read_exact_incremental(reader, &mut buf, len).await?;
        return Ok(buf);
    }
    if headers.status == 204 || headers.status == 304 {
        return Ok(Vec::new());
    }
    headers.close = true;
    read_until_eof_bounded(reader).await
}

/// Reads a single `\n`-terminated line without ever buffering beyond `budget_limit - budget_used`.
async fn read_bounded_line(
    reader: &mut BufReader<TcpStream>,
    budget_limit: usize,
    budget_used: &mut usize,
) -> Result<String, TransportError> {
    let mut raw = Vec::new();
    loop {
        let remaining = budget_limit.saturating_sub(*budget_used);
        if remaining == 0 {
            return Err(TransportError::ResponseTooLarge);
        }

        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            return Err(TransportError::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed before line completed",
            )));
        }

        let newline_pos = buf.iter().position(|&b| b == b'\n');
        let to_consume = newline_pos.map_or(buf.len(), |pos| pos + 1);
        if to_consume > remaining {
            return Err(TransportError::ResponseTooLarge);
        }

        raw.extend_from_slice(&buf[..to_consume]);
        reader.consume(to_consume);
        *budget_used += to_consume;

        if newline_pos.is_some() {
            break;
        }
    }

    while raw.last().is_some_and(|&b| b == b'\n' || b == b'\r') {
        raw.pop();
    }
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

fn parse_status_line(line: &str) -> Result<(u16, bool), TransportError> {
    let mut parts = line.split_ascii_whitespace();
    let version = parts
        .next()
        .ok_or_else(|| TransportError::InvalidHttp("empty HTTP status line".into()))?;
    let is_http_10 = match version {
        "HTTP/1.1" => false,
        "HTTP/1.0" => true,
        _ => {
            return Err(TransportError::InvalidHttp(format!(
                "unsupported HTTP version: {version}"
            )));
        }
    };
    let code_str = parts
        .next()
        .ok_or_else(|| TransportError::InvalidHttp("missing HTTP status code".into()))?;
    let status = code_str.parse::<u16>().map_err(|_| {
        TransportError::InvalidHttp(format!("invalid HTTP status code: {code_str}"))
    })?;
    Ok((status, is_http_10))
}

async fn read_chunked_body(reader: &mut BufReader<TcpStream>) -> Result<Vec<u8>, TransportError> {
    let mut out = Vec::new();

    loop {
        let mut chunk_line_used = 0usize;
        let size_line =
            read_bounded_line(reader, MAX_CHUNK_LINE_BYTES, &mut chunk_line_used).await?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_part, 16)
            .map_err(|_| TransportError::InvalidHttp(format!("invalid chunk size: {size_line}")))?;

        if chunk_len == 0 {
            drain_chunk_trailers(reader).await?;
            break;
        }

        if out.len().saturating_add(chunk_len) > MAX_RESPONSE_BYTES {
            return Err(TransportError::ResponseTooLarge);
        }

        read_exact_incremental(reader, &mut out, chunk_len).await?;

        // Consume chunk terminator (`\r\n` or `\n`) with a tight byte cap.
        let mut crlf_used = 0usize;
        let crlf = read_bounded_line(reader, MAX_CRLF_BYTES, &mut crlf_used).await?;
        if !crlf.is_empty() {
            return Err(TransportError::InvalidHttp(
                "missing CRLF after chunk payload".into(),
            ));
        }
    }

    Ok(out)
}

async fn drain_chunk_trailers(reader: &mut BufReader<TcpStream>) -> Result<(), TransportError> {
    let mut trailer_bytes = 0usize;
    loop {
        let trailer = read_bounded_line(reader, MAX_HEADER_BYTES, &mut trailer_bytes).await?;
        if trailer.is_empty() {
            return Ok(());
        }
    }
}

async fn read_exact_incremental(
    reader: &mut BufReader<TcpStream>,
    out: &mut Vec<u8>,
    mut remaining: usize,
) -> Result<(), TransportError> {
    let mut scratch = [0u8; 8192];
    while remaining > 0 {
        let to_read = remaining.min(scratch.len());
        let n = reader.read(&mut scratch[..to_read]).await?;
        if n == 0 {
            return Err(TransportError::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed before body completed",
            )));
        }
        out.extend_from_slice(&scratch[..n]);
        remaining -= n;
    }
    Ok(())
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
        if let Some(chunk) = buf.get(..n) {
            out.extend_from_slice(chunk);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    async fn serve_once(raw_response: &'static [u8]) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut req_buf = [0u8; 4096];
            if stream.read(&mut req_buf).await.is_ok()
                && stream.write_all(raw_response).await.is_ok()
            {
                drop(stream.shutdown().await);
            }
        });
        port
    }

    #[tokio::test]
    async fn decodes_multi_chunk_with_extensions_and_trailers() {
        let resp = concat!(
            "HTTP/1.1 200 OK\r\n",
            "Transfer-Encoding: chunked\r\n",
            "Connection: close\r\n",
            "\r\n",
            "5;ext=1;foo=bar\r\n",
            "hello\r\n",
            "7;another=val\r\n",
            ", world\r\n",
            "0;final=true\r\n",
            "X-Trailer-One: abc\r\n",
            "X-Trailer-Two: def\r\n",
            "\r\n"
        );
        let port = serve_once(resp.as_bytes()).await;
        let mut transport = HttpTransport::new(port, Duration::from_secs(2));
        let (status, body) = transport.post_json("/jsonrpc", b"{}").await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"hello, world");
    }

    #[tokio::test]
    async fn rejects_response_too_large_for_content_length_and_chunked() {
        let cl_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            MAX_RESPONSE_BYTES + 1
        );
        let cl_port = serve_once(Box::leak(cl_resp.into_bytes().into_boxed_slice())).await;
        let mut t1 = HttpTransport::new(cl_port, Duration::from_secs(2));
        let err1 = t1.post_json("/jsonrpc", b"{}").await.unwrap_err();
        assert!(matches!(err1, TransportError::ResponseTooLarge));

        let chunk_resp = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
            MAX_RESPONSE_BYTES + 1
        );
        let chunk_port = serve_once(Box::leak(chunk_resp.into_bytes().into_boxed_slice())).await;
        let mut t2 = HttpTransport::new(chunk_port, Duration::from_secs(2));
        let err2 = t2.post_json("/jsonrpc", b"{}").await.unwrap_err();
        assert!(matches!(err2, TransportError::ResponseTooLarge));
    }

    #[tokio::test]
    async fn rejects_conflicting_duplicate_content_length_headers() {
        let resp = concat!(
            "HTTP/1.1 200 OK\r\n",
            "Content-Length: 4\r\n",
            "Content-Length: 5\r\n",
            "\r\n",
            "test"
        );
        let port = serve_once(resp.as_bytes()).await;
        let mut transport = HttpTransport::new(port, Duration::from_secs(2));
        let err = transport.post_json("/jsonrpc", b"{}").await.unwrap_err();
        assert!(matches!(err, TransportError::InvalidHttp(_)));
    }

    #[tokio::test]
    async fn reads_http_1_0_body_until_eof() {
        let resp = "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":true}";
        let port = serve_once(resp.as_bytes()).await;
        let mut transport = HttpTransport::new(port, Duration::from_secs(2));
        let (status, body) = transport.post_json("/jsonrpc", b"{}").await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, br#"{"ok":true}"#);
    }

    #[tokio::test]
    async fn times_out_when_server_stalls() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let _server = tokio::spawn(async move {
            if let Ok((_stream, _)) = listener.accept().await {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });

        let mut transport = HttpTransport::new(port, Duration::from_millis(80));
        let err = transport.post_json("/jsonrpc", b"{}").await.unwrap_err();
        assert!(matches!(err, TransportError::Timeout));
    }
}
