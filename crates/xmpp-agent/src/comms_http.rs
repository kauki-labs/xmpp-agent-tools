//! Streamable HTTP MCP server for wrapper comms (`ask_advisor`, `escalate`, `discuss`) with per-session bearer auth.
//!
//! Exposes a Streamable HTTP POST `/mcp` listener over a local Unix domain socket (or loopback TCP address).
//! Validates `Authorization: Bearer <token>` in constant time. Returns 401 Unauthorized for missing, malformed,
//! prefix-truncated, or invalid tokens without invoking any MCP tool or touching `Session` (`INV-8`).
//! Secrets and tokens are never logged (`INV-7`).

use std::net::SocketAddr;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use rmcp::model::ServerResult;
use serde_json::{Map, Value, json};
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::comms::{CommsHandle, execute_tool_call, tool_list};

/// Expected bearer token length in hex characters (32 CSPRNG bytes).
pub const TOKEN_HEX_LEN: usize = 64;

/// Generate 32 CSPRNG bytes and hex-encode them (64 chars).
pub fn generate_bearer_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("CSPRNG failure: {e}"))?;
    let mut hex = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{:02x}", b);
    }
    Ok(hex)
}

/// Constant-time comparison between `auth_header` ("Bearer <token>") and `expected_token`.
///
/// Prevents timing attacks on prefix length, string length, or token bytes.
pub fn constant_time_bearer_check(auth_header: &str, expected_token: &str) -> bool {
    let expected_bytes = expected_token.as_bytes();
    if expected_bytes.len() != TOKEN_HEX_LEN {
        return false;
    }

    let Some(provided_token) = auth_header.strip_prefix("Bearer ") else {
        return false;
    };
    let provided_bytes = provided_token.as_bytes();

    let mut diff = provided_bytes.len() ^ expected_bytes.len();
    for i in 0..TOKEN_HEX_LEN {
        let p = if i < provided_bytes.len() {
            provided_bytes[i]
        } else {
            0
        };
        diff |= (p ^ expected_bytes[i]) as usize;
    }
    diff == 0
}

/// Validate that a Unix domain socket's parent directory is secure (`0700`, non-symlink, owned by current UID).
pub fn validate_uds_parent_dir(parent: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(parent).map_err(|e| {
        format!(
            "parent directory {}: cannot read metadata: {e}",
            parent.display()
        )
    })?;

    if meta.file_type().is_symlink() {
        return Err(format!(
            "parent directory {} is a symlink (refusing for security)",
            parent.display()
        ));
    }
    if !meta.is_dir() {
        return Err(format!(
            "parent directory {} is not a directory",
            parent.display()
        ));
    }

    let mode = meta.permissions().mode() & 0o777;
    if mode != 0o700 {
        return Err(format!(
            "parent directory {} has permissions {:o}, required 0700",
            parent.display(),
            mode
        ));
    }

    let current_uid = unsafe { libc::getuid() };
    if meta.uid() != current_uid {
        return Err(format!(
            "parent directory {} is owned by UID {}, expected current UID {}",
            parent.display(),
            meta.uid(),
            current_uid
        ));
    }

    Ok(())
}

/// Guard holding the running HTTP comms server task and unlinking UDS socket on drop.
pub struct CommsHttpGuard {
    socket_path: Option<PathBuf>,
    stop_tx: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl CommsHttpGuard {
    pub fn socket_path(&self) -> Option<&Path> {
        self.socket_path.as_deref()
    }
}

impl Drop for CommsHttpGuard {
    fn drop(&mut self) {
        if let Some(stop) = self.stop_tx.take() {
            let _ = stop.send(());
        }
        self.task.abort();
        if let Some(ref path) = self.socket_path {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Start the Streamable HTTP server on a Unix domain socket or loopback TCP address.
pub async fn start_comms_http(
    bind_target: &Path,
    expected_token: String,
    handle: CommsHandle,
) -> Result<CommsHttpGuard, String> {
    let target_str = bind_target.to_string_lossy();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();

    if let Ok(addr) = target_str.parse::<SocketAddr>() {
        if !addr.ip().is_loopback() {
            return Err(format!(
                "refusing non-loopback TCP address {addr} for comms HTTP server"
            ));
        }
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| format!("cannot bind TCP listener {addr}: {e}"))?;

        let task = tokio::spawn(async move {
            run_tcp_server(listener, expected_token, handle, stop_rx).await;
        });

        Ok(CommsHttpGuard {
            socket_path: None,
            stop_tx: Some(stop_tx),
            task,
        })
    } else {
        let parent = bind_target.parent().ok_or_else(|| {
            format!(
                "socket path {} has no parent directory",
                bind_target.display()
            )
        })?;
        validate_uds_parent_dir(parent)?;

        if bind_target.exists() {
            let _ = std::fs::remove_file(bind_target);
        }

        let listener = UnixListener::bind(bind_target)
            .map_err(|e| format!("cannot bind UDS listener {}: {e}", bind_target.display()))?;

        // 0600 on the socket file itself
        if let Err(e) =
            std::fs::set_permissions(bind_target, std::fs::Permissions::from_mode(0o600))
        {
            let _ = std::fs::remove_file(bind_target);
            return Err(format!("failed setting socket permissions: {e}"));
        }

        let socket_path = bind_target.to_path_buf();
        let task = tokio::spawn(async move {
            run_uds_server(listener, expected_token, handle, stop_rx).await;
        });

        Ok(CommsHttpGuard {
            socket_path: Some(socket_path),
            stop_tx: Some(stop_tx),
            task,
        })
    }
}

async fn run_tcp_server(
    listener: TcpListener,
    expected_token: String,
    handle: CommsHandle,
    mut stop_rx: oneshot::Receiver<()>,
) {
    let token = Arc::new(expected_token);
    loop {
        tokio::select! {
            _ = &mut stop_rx => break,
            accept_res = listener.accept() => {
                let Ok((stream, _)) = accept_res else { break; };
                let token = Arc::clone(&token);
                let handle = handle.clone();
                tokio::spawn(async move {
                    let io = TokioIo::new(stream);
                    let service = service_fn(move |req| {
                        let token = Arc::clone(&token);
                        let handle = handle.clone();
                        async move { handle_request(req, &token, &handle).await }
                    });
                    let _ = http1::Builder::new().serve_connection(io, service).await;
                });
            }
        }
    }
}

async fn run_uds_server(
    listener: UnixListener,
    expected_token: String,
    handle: CommsHandle,
    mut stop_rx: oneshot::Receiver<()>,
) {
    let token = Arc::new(expected_token);
    loop {
        tokio::select! {
            _ = &mut stop_rx => break,
            accept_res = listener.accept() => {
                let Ok((stream, _)) = accept_res else { break; };
                let token = Arc::clone(&token);
                let handle = handle.clone();
                tokio::spawn(async move {
                    let io = TokioIo::new(stream);
                    let service = service_fn(move |req| {
                        let token = Arc::clone(&token);
                        let handle = handle.clone();
                        async move { handle_request(req, &token, &handle).await }
                    });
                    let _ = http1::Builder::new().serve_connection(io, service).await;
                });
            }
        }
    }
}

fn json_response(status: StatusCode, value: Value) -> Response<Full<Bytes>> {
    let body = serde_json::to_vec(&value).unwrap_or_default();
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .body(Full::new(Bytes::from(body)))
        .unwrap_or_default()
}

fn unauthorized_response() -> Response<Full<Bytes>> {
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header("Content-Type", "application/json")
        .header("WWW-Authenticate", "Bearer")
        .body(Full::new(Bytes::from(
            json!({
                "jsonrpc": "2.0",
                "error": {
                    "code": -32000,
                    "message": "Unauthorized"
                },
                "id": Value::Null
            })
            .to_string(),
        )))
        .unwrap_or_default()
}

async fn handle_request(
    req: Request<Incoming>,
    expected_token: &str,
    handle: &CommsHandle,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    if req.method() != Method::POST || req.uri().path() != "/mcp" {
        return Ok(Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Full::new(Bytes::from("Not Found")))
            .unwrap_or_default());
    }

    let auth_header = req
        .headers()
        .get("Authorization")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");

    if !constant_time_bearer_check(auth_header, expected_token) {
        return Ok(unauthorized_response());
    }

    let max_body = 2 * 1024 * 1024; // 2 MiB cap
    let body_bytes = match Limited::new(req.into_body(), max_body).collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(err) => {
            if err.downcast_ref::<LengthLimitError>().is_some() {
                return Ok(Response::builder()
                    .status(StatusCode::PAYLOAD_TOO_LARGE)
                    .body(Full::new(Bytes::from("Payload Too Large")))
                    .unwrap_or_default());
            }
            return Ok(Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(Full::new(Bytes::from("Bad Request")))
                .unwrap_or_default());
        }
    };

    let rpc_req: Value = match serde_json::from_slice(&body_bytes) {
        Ok(v) => v,
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                json!({
                    "jsonrpc": "2.0",
                    "error": {
                        "code": -32700,
                        "message": "Parse error"
                    },
                    "id": Value::Null
                }),
            ));
        }
    };

    let req_id = rpc_req.get("id").cloned().unwrap_or(Value::Null);
    let method = rpc_req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = rpc_req.get("params");

    // Notifications (id is None or missing from the object, though JSON-RPC distinguishes null vs missing)
    let is_notification = rpc_req.get("id").is_none();

    let resp_val = match method {
        "initialize" => {
            json!({
                "jsonrpc": "2.0",
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "xmpp-agent-comms-http",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                },
                "id": req_id
            })
        }
        "notifications/initialized" => {
            if is_notification {
                return Ok(Response::builder()
                    .status(StatusCode::ACCEPTED)
                    .body(Full::default())
                    .unwrap_or_default());
            }
            json!({
                "jsonrpc": "2.0",
                "result": {},
                "id": req_id
            })
        }
        "ping" => {
            json!({
                "jsonrpc": "2.0",
                "result": {},
                "id": req_id
            })
        }
        "tools/list" => {
            let tools = tool_list();
            json!({
                "jsonrpc": "2.0",
                "result": {
                    "tools": tools
                },
                "id": req_id
            })
        }
        "tools/call" => {
            let tool_name = params
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let tool_args: Option<Map<String, Value>> = params
                .and_then(|p| p.get("arguments"))
                .and_then(Value::as_object)
                .cloned();

            match execute_tool_call(handle, tool_name, &tool_args).await {
                Ok(call_resp) => {
                    let result: ServerResult = call_resp.into();
                    json!({
                        "jsonrpc": "2.0",
                        "result": result,
                        "id": req_id
                    })
                }
                Err(err) => {
                    json!({
                        "jsonrpc": "2.0",
                        "error": {
                            "code": err.code,
                            "message": err.message
                        },
                        "id": req_id
                    })
                }
            }
        }
        _ => {
            json!({
                "jsonrpc": "2.0",
                "error": {
                    "code": -32601,
                    "message": "Method not found"
                },
                "id": req_id
            })
        }
    };

    Ok(json_response(StatusCode::OK, resp_val))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_token_generation_and_constant_time_check() {
        let token = generate_bearer_token().expect("token generation");
        assert_eq!(token.len(), 64);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));

        let auth_hdr = format!("Bearer {token}");
        assert!(constant_time_bearer_check(&auth_hdr, &token));

        // Missing prefix
        assert!(!constant_time_bearer_check(&token, &token));
        // Wrong token
        let wrong = "a".repeat(64);
        assert!(!constant_time_bearer_check(
            &format!("Bearer {wrong}"),
            &token
        ));
        // Prefix-truncated token (32 chars)
        let truncated = &token[..32];
        assert!(!constant_time_bearer_check(
            &format!("Bearer {truncated}"),
            &token
        ));
        // Appended extra char
        let extra = format!("{token}a");
        assert!(!constant_time_bearer_check(
            &format!("Bearer {extra}"),
            &token
        ));
    }
}
