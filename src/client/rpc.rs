// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK - 一元 JSON-RPC 客户端
// Version: 0.1.1
// Last updated: 2026-12-19
//
// 提供网关根端点的一元 JSON-RPC 调用。JSON-RPC 2.0 信封版本串在此单点
// 构造（envelope），流式面与一元面共用同一线格式，前端不再各自手写信封。
//
// 语义边界：本方法只负责「把请求送到网关并拿回真实 HTTP 状态与响应体」，
// 不解析 result/error 节点。网关 5xx 可能是反代 HTML 错误页，误当 JSON-RPC
// 解析会把上游故障报成协议错误；业务裁决权留在调用方。

use serde_json::Value;

use super::client::Client;
use crate::error::AgentOSError;

/// 一元 JSON-RPC 响应：保留真实 HTTP 状态码与原始响应体。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcResponse {
    /// HTTP 状态码（0-999，网关正常应答时为 2xx/4xx/5xx）。
    pub status: u16,
    /// 原始响应体（可能不是 JSON，调用方不得直接上屏展示）。
    pub body: String,
}

/// 构造 JSON-RPC 2.0 请求信封——全 SDK 唯一的 `"jsonrpc"` 字面量。
pub(crate) fn envelope(id: i64, method: &str, params: Value) -> Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    })
}

impl Client {
    /// 向网关根端点 POST 一次一元 JSON-RPC 请求。
    ///
    /// 与 `post_stream` 分工：本方法面向一问一答的短请求（提交、取消、查询、
    /// 审批），不重试以避免重复提交副作用；超时与连接池沿用构建器配置。
    pub async fn rpc_call(
        &self,
        method: &str,
        params: Value,
    ) -> Result<RpcResponse, AgentOSError> {
        let url = format!("{}/", self.endpoint);
        let body = envelope(0, method, params);
        let request_id = Self::generate_request_id();
        let mut builder = self
            .http_client
            .post(&url)
            .header("Content-Type", "application/json")
            .header("User-Agent", &self.user_agent)
            .header("X-Request-ID", &request_id)
            .json(&body);
        if let Some(ref api_key) = self.api_key {
            builder = builder.bearer_auth(api_key);
        }
        let resp = builder
            .send()
            .await
            .map_err(|e| AgentOSError::network(&format!("JSON-RPC 请求失败: {}", e)))?;
        let status = resp.status().as_u16();
        let body = resp
            .text()
            .await
            .map_err(|e| AgentOSError::network(&format!("读取 JSON-RPC 响应失败: {}", e)))?;
        Ok(RpcResponse { status, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// 起一次性 HTTP 服务器：accept 一个连接、读满请求后回放给定状态行与
    /// 响应体。返回（根 URL, 请求原文句柄）。
    fn spawn_http_once(status_line: &'static str, body: &'static str) -> (String, Arc<Mutex<Option<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let req_log: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let sink = req_log.clone();
        std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            let _ = conn.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut req: Vec<u8> = Vec::new();
            let mut buf = [0u8; 4096];
            let head_end = loop {
                match conn.read(&mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => req.extend_from_slice(&buf[..n]),
                }
                if let Some(pos) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let len = req[..head_end]
                .split(|&b| b == b'\n')
                .find_map(|line| {
                    let line = String::from_utf8_lossy(line);
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            while req.len() < head_end + len {
                match conn.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => req.extend_from_slice(&buf[..n]),
                }
            }
            if let Ok(mut g) = sink.lock() {
                *g = Some(String::from_utf8_lossy(&req).to_string());
            }
            let resp = format!(
                "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                status_line,
                body.len(),
                body
            );
            let _ = conn.write_all(resp.as_bytes());
            let _ = conn.flush();
        });
        (format!("http://{}", addr), req_log)
    }

    #[test]
    fn envelope_carries_version_method_and_params() {
        let env = envelope(7, "mem.recent", json!({ "limit": 1 }));
        assert_eq!(env["jsonrpc"], "2.0");
        assert_eq!(env["id"], 7);
        assert_eq!(env["method"], "mem.recent");
        assert_eq!(env["params"]["limit"], 1);
    }

    #[tokio::test]
    async fn rpc_call_posts_envelope_to_root() {
        let (url, req) = spawn_http_once(
            "200 OK",
            r#"{"jsonrpc":"2.0","id":0,"result":{"alive":true}}"#,
        );
        let client = Client::new(&url).expect("client");
        let reply = client
            .rpc_call("mem.recent", json!({ "limit": 1 }))
            .await
            .expect("2xx 应答");
        assert_eq!(reply.status, 200);
        assert!(reply.body.contains("\"alive\":true"), "响应体: {}", reply.body);
        let wire = req.lock().unwrap().clone().unwrap_or_default();
        assert!(wire.starts_with("POST / HTTP/1.1"), "根端点: {wire}");
        assert!(wire.contains("\"jsonrpc\":\"2.0\""), "信封版本串: {wire}");
        assert!(wire.contains("\"method\":\"mem.recent\""), "方法名: {wire}");
    }

    #[tokio::test]
    async fn rpc_call_returns_non_2xx_without_parsing() {
        let (url, _req) = spawn_http_once("502 Bad Gateway", "<html>bad gateway</html>");
        let client = Client::new(&url).expect("client");
        let reply = client
            .rpc_call("mem.recent", json!({}))
            .await
            .expect("非 2xx 是传输成功、业务失败");
        assert_eq!(reply.status, 502);
        assert_eq!(reply.body, "<html>bad gateway</html>");
    }
}
