//! JSON-RPC 2.0 client for local aria2 communication over HTTP/1.1 keep-alive.

pub mod methods;
pub mod transport;
pub mod types;

use std::fmt;
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use transport::{HttpTransport, TransportError};

const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(10);

/// Error returned by [`Aria2Rpc`] calls.
#[derive(Debug)]
pub enum RpcError {
    Transport(TransportError),
    Rpc { code: i64, message: String },
    Decode(String),
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(err) => write!(f, "RPC transport failure: {err}"),
            Self::Rpc { code, message } => write!(f, "aria2 RPC error {code}: {message}"),
            Self::Decode(msg) => write!(f, "RPC decode error: {msg}"),
        }
    }
}

impl std::error::Error for RpcError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(err) => Some(err),
            _ => None,
        }
    }
}

/// Asynchronous JSON-RPC 2.0 client for aria2c on `127.0.0.1`.
pub struct Aria2Rpc {
    transport: HttpTransport,
    secret: Option<String>,
    next_id: u64,
}

#[derive(Deserialize)]
struct JsonRpcFault {
    code: i64,
    message: String,
}

impl Aria2Rpc {
    /// Creates an RPC client targeting `127.0.0.1:<port>` with the default 10-second timeout.
    #[must_use]
    pub fn new(port: u16, secret: Option<String>) -> Self {
        Self::with_timeout(port, secret, DEFAULT_RPC_TIMEOUT)
    }

    /// Creates an RPC client with an explicit request timeout.
    #[must_use]
    pub fn with_timeout(port: u16, secret: Option<String>, timeout: Duration) -> Self {
        Self {
            transport: HttpTransport::new(port, timeout),
            secret: secret.filter(|s| !s.is_empty()),
            next_id: 1,
        }
    }

    /// Invokes a single aria2 JSON-RPC method, automatically prepending `"token:<secret>"` if configured.
    ///
    /// # Errors
    ///
    /// Returns [`RpcError`] on transport failures, aria2 JSON-RPC faults, or response decode errors.
    pub async fn call<T: DeserializeOwned>(
        &mut self,
        method: &str,
        mut params: Vec<Value>,
    ) -> Result<T, RpcError> {
        self.inject_token(&mut params);
        let result_val = self
            .send_raw(method, Value::Array(params), is_idempotent_rpc(method))
            .await?;
        serde_json::from_value(result_val).map_err(|err| RpcError::Decode(err.to_string()))
    }

    /// Invokes `system.multicall`, injecting `"token:<secret>"` into every sub-call's `params`.
    ///
    /// # Errors
    ///
    /// Returns [`RpcError`] if the outer multicall fails or the returned result array length
    /// does not match `calls.len()`.
    pub async fn multicall(
        &mut self,
        calls: Vec<(&str, Vec<Value>)>,
    ) -> Result<Vec<Result<Value, RpcError>>, RpcError> {
        if calls.is_empty() {
            return Ok(Vec::new());
        }

        let all_idempotent = calls.iter().all(|(m, _)| is_idempotent_rpc(m));
        let expected = calls.len();
        let mut packed = Vec::with_capacity(expected);
        for (method, mut params) in calls {
            self.inject_token(&mut params);
            packed.push(json!({
                "methodName": method,
                "params": params,
            }));
        }

        // `system.multicall` takes the token per inner call, never in the outer params array.
        let result_val = self
            .send_raw(
                "system.multicall",
                Value::Array(vec![Value::Array(packed)]),
                all_idempotent,
            )
            .await?;

        let Value::Array(items) = result_val else {
            return Err(RpcError::Decode(format!(
                "expected array from system.multicall, got {result_val}"
            )));
        };

        if items.len() != expected {
            return Err(RpcError::Decode(format!(
                "expected {expected} multicall results, got {}",
                items.len()
            )));
        }

        Ok(items.into_iter().map(parse_multicall_item).collect())
    }

    fn inject_token(&self, params: &mut Vec<Value>) {
        if let Some(secret) = &self.secret {
            params.insert(0, Value::String(format!("token:{secret}")));
        }
    }

    async fn send_raw(
        &mut self,
        method: &str,
        params: Value,
        idempotent: bool,
    ) -> Result<Value, RpcError> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let req_bytes =
            serde_json::to_vec(&payload).map_err(|err| RpcError::Decode(err.to_string()))?;

        let (status, resp_bytes) = self
            .transport
            .post_json_with_retry("/jsonrpc", &req_bytes, idempotent)
            .await
            .map_err(RpcError::Transport)?;

        let envelope: Value = serde_json::from_slice(&resp_bytes).map_err(|err| {
            RpcError::Decode(format!("HTTP {status} invalid JSON response: {err}"))
        })?;

        let Value::Object(mut obj) = envelope else {
            return Err(RpcError::Decode(format!(
                "HTTP {status} JSON-RPC response was not an object"
            )));
        };

        let resp_id = obj.get("id");
        let id_matches = resp_id.is_some_and(|v| v == &json!(id));
        let id_null_or_missing = resp_id.is_none_or(Value::is_null);

        if let Some(err_val) = obj.remove("error")
            && !err_val.is_null()
        {
            if !id_matches && !id_null_or_missing {
                return Err(RpcError::Decode(format!(
                    "JSON-RPC error response id mismatch: expected {id}"
                )));
            }
            let fault: JsonRpcFault = serde_json::from_value(err_val)
                .map_err(|err| RpcError::Decode(format!("invalid JSON-RPC error object: {err}")))?;
            return Err(RpcError::Rpc {
                code: fault.code,
                message: fault.message,
            });
        }

        if !(200..300).contains(&status) {
            return Err(RpcError::Decode(format!(
                "HTTP {status} response without JSON-RPC error payload"
            )));
        }

        if !id_matches {
            return Err(RpcError::Decode(format!(
                "JSON-RPC response id mismatch: expected {id}"
            )));
        }

        obj.remove("result").ok_or_else(|| {
            RpcError::Decode(format!(
                "HTTP {status} JSON-RPC response missing both result and error"
            ))
        })
    }
}

fn is_idempotent_rpc(method: &str) -> bool {
    matches!(
        method,
        "aria2.getVersion"
            | "aria2.getGlobalStat"
            | "aria2.getGlobalOption"
            | "aria2.getOption"
            | "aria2.getFiles"
            | "aria2.getPeers"
            | "aria2.getServers"
            | "aria2.getUris"
            | "aria2.tellStatus"
            | "aria2.tellActive"
            | "aria2.tellWaiting"
            | "aria2.tellStopped"
    )
}

fn parse_multicall_item(item: Value) -> Result<Value, RpcError> {
    match item {
        Value::Array(mut arr) if arr.len() == 1 => arr
            .pop()
            .ok_or_else(|| RpcError::Decode("multicall result array unexpectedly empty".into())),
        Value::Array(arr) => Err(RpcError::Decode(format!(
            "multicall result array had length {} instead of 1",
            arr.len()
        ))),
        Value::Object(_) => {
            let fault: JsonRpcFault = serde_json::from_value(item)
                .map_err(|err| RpcError::Decode(format!("invalid multicall fault: {err}")))?;
            Err(RpcError::Rpc {
                code: fault.code,
                message: fault.message,
            })
        }
        other => Err(RpcError::Decode(format!(
            "unexpected multicall element: {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    use super::*;

    struct MockRequest {
        body: Vec<u8>,
        headers: Vec<(String, String)>,
    }

    async fn read_http_request(
        reader: &mut BufReader<tokio::net::TcpStream>,
    ) -> Option<MockRequest> {
        let mut request_line = String::new();
        let n = reader.read_line(&mut request_line).await.ok()?;
        if n == 0 {
            return None;
        }
        let mut headers = Vec::new();
        let mut content_length = 0usize;
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).await.ok()?;
            if n == 0 {
                return None;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                let k_low = k.trim().to_ascii_lowercase();
                let v_trim = v.trim().to_string();
                if k_low == "content-length" {
                    content_length = v_trim.parse().unwrap_or(0);
                }
                headers.push((k_low, v_trim));
            }
        }
        let mut body = vec![0u8; content_length];
        reader.read_exact(&mut body).await.ok()?;
        Some(MockRequest { body, headers })
    }

    #[tokio::test]
    async fn token_injection_keep_alive_reuse_and_reconnect_after_close() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(AtomicUsize::new(0));
        let conn_count = connections.clone();

        tokio::spawn(async move {
            // Connection 1: handles 2 keep-alive requests, then silently drops socket before req 3.
            let (sock1, _) = listener.accept().await.unwrap();
            conn_count.fetch_add(1, Ordering::SeqCst);
            let mut r1 = BufReader::new(sock1);

            for req_idx in 0..2 {
                let req = read_http_request(&mut r1).await.unwrap();
                let val: Value = serde_json::from_slice(&req.body).unwrap();
                assert_eq!(val["params"][0], "token:s3cr3t");

                let resp_json = if req_idx == 0 {
                    json!({"jsonrpc": "2.0", "id": val["id"], "result": {"version": "1.37.0", "enabledFeatures": []}})
                } else {
                    json!({"jsonrpc": "2.0", "id": val["id"], "result": "OK"})
                };
                let body = serde_json::to_vec(&resp_json).unwrap();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                    body.len()
                );
                r1.get_mut().write_all(resp.as_bytes()).await.unwrap();
                r1.get_mut().write_all(&body).await.unwrap();
            }
            drop(r1);

            // Connection 2: client retries once and gets a chunked HTTP 200 response.
            let (sock2, _) = listener.accept().await.unwrap();
            conn_count.fetch_add(1, Ordering::SeqCst);
            let mut r2 = BufReader::new(sock2);
            let req = read_http_request(&mut r2).await.unwrap();
            let val: Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(val["params"][0], "token:s3cr3t");

            let body = serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": val["id"],
                "result": "gid-abc"
            }))
            .unwrap();
            let chunk_header = format!("{:x}\r\n", body.len());
            let mut resp = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
            resp.extend_from_slice(chunk_header.as_bytes());
            resp.extend_from_slice(&body);
            resp.extend_from_slice(b"\r\n0\r\n\r\n");
            r2.get_mut().write_all(&resp).await.unwrap();
        });

        let mut rpc = Aria2Rpc::new(port, Some("s3cr3t".into()));
        let ver = rpc.get_version().await.unwrap();
        assert_eq!(ver.version, "1.37.0");

        let paused = rpc.pause_all().await.unwrap();
        assert_eq!(paused, "OK");
        assert_eq!(connections.load(Ordering::SeqCst), 1);

        // Give server a moment to close sock1 so client experiences EOF/reset on reuse.
        tokio::time::sleep(Duration::from_millis(30)).await;
        let gid = rpc
            .add_uri(vec!["https://example.com/a.zip".into()], None)
            .await
            .unwrap();
        assert_eq!(gid, "gid-abc");
        assert_eq!(connections.load(Ordering::SeqCst), 2);
    }

    async fn write_http_response(
        reader: &mut BufReader<tokio::net::TcpStream>,
        status: &str,
        connection: &str,
        body: &[u8],
    ) {
        let hdr = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: {connection}\r\n\r\n",
            body.len()
        );
        reader.get_mut().write_all(hdr.as_bytes()).await.unwrap();
        reader.get_mut().write_all(body).await.unwrap();
    }

    #[tokio::test]
    async fn multicall_token_placement_mixed_faults_and_http_error_mapping() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(sock);

            let req1 = read_http_request(&mut reader).await.unwrap();
            let v1: Value = serde_json::from_slice(&req1.body).unwrap();
            assert_eq!(v1["method"], "system.multicall");
            assert_eq!(v1["params"].as_array().unwrap().len(), 1);
            assert_eq!(v1["params"][0][0]["methodName"], "aria2.getVersion");
            assert_eq!(v1["params"][0][0]["params"][0], "token:tok");
            assert_eq!(v1["params"][0][1]["methodName"], "aria2.tellStatus");
            assert_eq!(v1["params"][0][1]["params"][0], "token:tok");
            assert_eq!(v1["params"][0][1]["params"][1], "missing");

            let body1 = serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": v1["id"],
                "result": [
                    [{"version": "1.37.0", "enabledFeatures": []}],
                    {"code": 1, "message": "GID missing is not found"}
                ]
            }))
            .unwrap();
            write_http_response(&mut reader, "200 OK", "keep-alive", &body1).await;

            let req2 = read_http_request(&mut reader).await.unwrap();
            let v2: Value = serde_json::from_slice(&req2.body).unwrap();
            let body2 = serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": v2["id"],
                "error": {"code": 1, "message": "Unauthorized"}
            }))
            .unwrap();
            write_http_response(&mut reader, "400 Bad Request", "close", &body2).await;
        });

        let mut rpc = Aria2Rpc::new(port, Some("tok".into()));
        let results = rpc
            .multicall(vec![
                ("aria2.getVersion", vec![]),
                ("aria2.tellStatus", vec![json!("missing")]),
            ])
            .await
            .unwrap();

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].as_ref().unwrap()["version"], "1.37.0");
        assert!(matches!(
            results[1].as_ref().unwrap_err(),
            RpcError::Rpc { code: 1, message } if message == "GID missing is not found"
        ));
        assert!(matches!(
            rpc.get_version().await.unwrap_err(),
            RpcError::Rpc { code: 1, message } if message == "Unauthorized"
        ));
    }

    #[tokio::test]
    async fn rejects_response_id_mismatch_and_invalid_request_path() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(sock);
            let _req = read_http_request(&mut reader).await.unwrap();
            let body = serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": 999,
                "result": "OK"
            }))
            .unwrap();
            write_http_response(&mut reader, "200 OK", "close", &body).await;
        });

        let mut rpc = Aria2Rpc::new(port, None);
        assert!(matches!(
            rpc.pause_all().await.unwrap_err(),
            RpcError::Decode(_)
        ));

        let mut transport = HttpTransport::new(port, Duration::from_secs(2));
        assert!(matches!(
            transport
                .post_json("/jsonrpc\r\nX-Injected: 1", b"{}")
                .await
                .unwrap_err(),
            TransportError::InvalidHttp(_)
        ));
    }

    #[tokio::test]
    async fn post_json_includes_required_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(sock);
            let req = read_http_request(&mut reader).await.unwrap();
            let find = |name: &str| {
                req.headers
                    .iter()
                    .find(|(k, _)| k == name)
                    .map(|(_, v)| v.as_str())
                    .map(str::to_owned)
            };
            assert_eq!(
                find("host").as_deref(),
                Some(format!("127.0.0.1:{port}").as_str())
            );
            assert_eq!(find("content-type").as_deref(), Some("application/json"));
            assert_eq!(find("connection").as_deref(), Some("keep-alive"));
            assert_eq!(
                find("content-length").as_deref(),
                Some(req.body.len().to_string().as_str())
            );

            let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
            reader.get_mut().write_all(resp).await.unwrap();
        });

        let mut transport = HttpTransport::new(port, Duration::from_secs(2));
        let (status, body) = transport.post_json("/jsonrpc", b"{}").await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"{}");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn non_idempotent_add_uri_does_not_replay_on_keep_alive_eof() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let add_uri_hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&add_uri_hits);

        let server = tokio::spawn(async move {
            // Connection 1: serve `getVersion` with keep-alive, then read `addUri` and drop without replying.
            let (sock, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(sock);
            let req1 = read_http_request(&mut reader).await.unwrap();
            let id1 = serde_json::from_slice::<Value>(&req1.body).unwrap()["id"].clone();
            let body1 = serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": id1,
                "result": { "version": "1.37.0" }
            }))
            .unwrap();
            write_http_response(&mut reader, "200 OK", "keep-alive", &body1).await;

            // Read the `addUri` POST, count it, and close connection before sending a response.
            let _req2 = read_http_request(&mut reader).await.unwrap();
            hits_clone.fetch_add(1, Ordering::SeqCst);
            drop(reader);

            // If client wrongly replayed `addUri`, it would open a second connection.
            if let Ok(Ok((sock2, _))) =
                tokio::time::timeout(Duration::from_millis(120), listener.accept()).await
            {
                let mut r2 = BufReader::new(sock2);
                let _ = read_http_request(&mut r2).await;
                hits_clone.fetch_add(1, Ordering::SeqCst);
            }
        });

        let mut rpc = Aria2Rpc::new(port, None);
        assert_eq!(rpc.get_version().await.unwrap().version, "1.37.0");
        assert!(
            rpc.add_uri(vec!["https://example.com/a.bin".into()], None)
                .await
                .is_err()
        );
        server.await.unwrap();
        assert_eq!(add_uri_hits.load(Ordering::SeqCst), 1);
    }
}
