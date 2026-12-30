// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK - 通用守护进程服务调用（svc_call）
// Version: 0.1.21
//
// 与 Python SDK `_IpcBackend.svc_call` 同语义：按守护进程名路由，方法名与
// 参数原样下发，result 原样返回；传输层是 AF_UNIX + JSON-RPC 2.0。

use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;
#[cfg(unix)]
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;

use crate::AgentOSError;

type Result<T> = std::result::Result<T, AgentOSError>;

const SVC_TIMEOUT: Duration = Duration::from_secs(30);
const SVC_RETRIES: usize = 3;
const SVC_BACKOFF_MS: u64 = 50;

/// 通用守护进程调用客户端。socket 路径解析顺序与 Python/C 侧一致：
/// 显式环境变量 > `AIRY_RUNTIME_DIR` > `$AIRY_HOME/run` > `~/.airymaxrt/run`。
pub struct SvcCall {
    mem_socket: PathBuf,
    agent_socket: PathBuf,
    tool_socket: PathBuf,
    timeout: Duration,
}

impl SvcCall {
    pub fn new() -> Self {
        Self::from_env()
    }

    pub fn from_env() -> Self {
        let run = runtime_dir();
        let socket = |env_key: &str, name: &str| -> PathBuf {
            std::env::var(env_key)
                .ok()
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| run.join(name))
        };
        SvcCall {
            mem_socket: socket("AIRY_MEM_D_SOCKET", "mem.sock"),
            agent_socket: socket("AIRY_AGENT_D_SOCKET", "agent.sock"),
            tool_socket: socket("AIRY_TOOL_SOCK", "tool.sock"),
            timeout: SVC_TIMEOUT,
        }
    }

    pub fn with_sockets(mem: PathBuf, agent: PathBuf, tool: PathBuf) -> Self {
        SvcCall {
            mem_socket: mem,
            agent_socket: agent,
            tool_socket: tool,
            timeout: SVC_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// 按 daemon 名（mem / agent / tool）调用 method，params 必须是 JSON 对象。
    pub fn call(&self, daemon: &str, method: &str, params: Value) -> Result<Value> {
        let path = match daemon {
            "mem" => &self.mem_socket,
            "agent" => &self.agent_socket,
            "tool" => &self.tool_socket,
            other => {
                return Err(AgentOSError::config(&format!(
                    "Invalid daemon: {other:?} (expected mem/agent/tool)"
                )))
            }
        };
        if method.trim().is_empty() {
            return Err(AgentOSError::config("Invalid method"));
        }
        let params = if params.is_object() {
            params
        } else {
            serde_json::json!({})
        };
        self.call_socket(path, method, params)
    }

    #[cfg(unix)]
    fn call_socket(&self, path: &std::path::Path, method: &str, params: Value) -> Result<Value> {
        let request = serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
            "id": 1,
        });
        let payload = serde_json::to_vec(&request)
            .map_err(|e| AgentOSError::json(&e.to_string()))?;

        let mut last = String::new();
        for attempt in 0..=SVC_RETRIES {
            match Self::roundtrip(path, &payload, self.timeout) {
                Ok(raw) => {
                    let value: Value = serde_json::from_slice(&raw)
                        .map_err(|e| AgentOSError::json(&e.to_string()))?;
                    return extract_result(value);
                }
                Err(e) => {
                    last = e;
                    if attempt < SVC_RETRIES {
                        std::thread::sleep(Duration::from_millis(
                            SVC_BACKOFF_MS * (attempt as u64 + 1),
                        ));
                    }
                }
            }
        }
        Err(AgentOSError::network(&format!(
            "svc_call {method} on {} failed after retries: {last}",
            path.display()
        )))
    }

    #[cfg(unix)]
    fn roundtrip(
        path: &std::path::Path,
        payload: &[u8],
        timeout: Duration,
    ) -> std::result::Result<Vec<u8>, String> {
        let mut stream = UnixStream::connect(path).map_err(|e| e.to_string())?;
        stream.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
        stream.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;
        stream.write_all(payload).map_err(|e| e.to_string())?;

        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if serde_json::from_slice::<Value>(&buf).is_ok() {
                        return Ok(buf);
                    }
                }
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    if !buf.is_empty() && serde_json::from_slice::<Value>(&buf).is_ok() {
                        return Ok(buf);
                    }
                    return Err(format!("read timeout: {e}"));
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        if buf.is_empty() {
            Err("empty response".to_string())
        } else {
            Ok(buf)
        }
    }

    #[cfg(not(unix))]
    fn call_socket(&self, _path: &std::path::Path, _method: &str, _params: Value) -> Result<Value> {
        Err(AgentOSError::config(
            "svc_call requires AF_UNIX sockets (unsupported on this platform)",
        ))
    }
}

impl Default for SvcCall {
    fn default() -> Self {
        Self::from_env()
    }
}

fn runtime_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("AIRY_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    let home = std::env::var("AIRY_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            let user_home = std::env::var("HOME").unwrap_or_default();
            format!("{user_home}/.airymaxrt")
        });
    PathBuf::from(home).join("run")
}

fn extract_result(value: Value) -> Result<Value> {
    if let Some(result) = value.get("result") {
        return Ok(result.clone());
    }
    if let Some(error) = value.get("error") {
        return Err(AgentOSError::internal(&format!("jsonrpc error: {error}")));
    }
    Err(AgentOSError::json("svc_call response missing 'result'"))
}
