// SPDX-FileCopyrightText: 2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0
//! @file protocol.rs
//! @brief AgentRT Rust SDK — Protocol Client Module
//!
//! 0.1.21 网关只提供 JSON-RPC 2.0（POST /）、GET /health、GET /metrics 与
//! SSE 流入口 POST /api/v1/agent/run/stream；OpenAI/MCP/A2A 适配路由不存在。
//! 本文件按真实契约收敛协议探测、请求、流式传输与能力查询。

use crate::client::Client;
use crate::error::{rpc_error_code, AgentOSError, CODE_NOT_SUPPORTED};
use futures::StreamExt;
use reqwest::{header, Client as ReqwestClient, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Supported protocol types for AgentRT communication
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProtocolType {
    JsonRpc,
    Mcp,
    A2a,
    OpenAi,
    AutoDetect,
}

impl std::fmt::Display for ProtocolType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProtocolType::JsonRpc => write!(f, "jsonrpc"),
            ProtocolType::Mcp => write!(f, "mcp"),
            ProtocolType::A2a => write!(f, "a2a"),
            ProtocolType::OpenAi => write!(f, "openai"),
            ProtocolType::AutoDetect => write!(f, "auto"),
        }
    }
}

/// Configuration for a protocol client
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtocolConfig {
    pub protocol_type: ProtocolType,
    pub endpoint: String,
    pub api_key: Option<String>,
    pub timeout: Duration,
    pub retry_count: u32,
    pub retry_delay: Duration,
    pub enable_streaming: bool,
    #[serde(skip)]
    pub extra_headers: HashMap<String, String>,
}

impl Default for ProtocolConfig {
    fn default() -> Self {
        let endpoint = std::env::var("AGENTRT_ENDPOINT")
            .unwrap_or_else(|_| "http://127.0.0.1:2027".to_string());
        Self {
            protocol_type: ProtocolType::JsonRpc,
            endpoint,
            api_key: None,
            timeout: Duration::from_secs(30),
            retry_count: 3,
            retry_delay: Duration::from_secs(1),
            enable_streaming: false,
            extra_headers: HashMap::new(),
        }
    }
}

/// Result of automatic protocol detection
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectionResult {
    pub detected_type: ProtocolType,
    pub type_name: String,
    pub confidence: f64,
    pub is_streaming: bool,
    pub has_binary_payload: bool,
}

/// Result of a connection test to a protocol endpoint
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionTestResult {
    pub protocol: String,
    pub status: String,
    pub status_code: Option<u16>,
    pub latency_ms: Option<f64>,
    pub error: Option<String>,
}

/// Unified protocol client for AgentRT
pub struct ProtocolClient {
    config: ProtocolConfig,
    http_client: ReqwestClient,
    stats: Arc<Mutex<ProtocolStats>>,
}

#[derive(Debug, Default, Clone)]
pub struct ProtocolStats {
    pub requests_sent: u64,
    pub transformations: u64,
}

impl ProtocolClient {
    /// Create a new protocol client with given configuration
    pub fn new(config: ProtocolConfig) -> Result<Self, AgentOSError> {
        let http_client = ReqwestClient::builder()
            .timeout(config.timeout)
            .build()
            .map_err(|e| AgentOSError::network(&e.to_string()))?;
        Ok(Self {
            config,
            http_client,
            stats: Arc::new(Mutex::new(ProtocolStats::default())),
        })
    }

    /// Create from an existing AgentRT client reference
    pub fn from_client(client: &Client) -> Result<Self, AgentOSError> {
        let config = ProtocolConfig {
            endpoint: client.endpoint().to_string(),
            api_key: client.api_key().map(String::from),
            ..Default::default()
        };
        Self::new(config)
    }

    /// Auto-detect the appropriate protocol by querying GET /health
    pub async fn detect_protocol(&self) -> Result<DetectionResult, AgentOSError> {
        let url = format!("{}/health", self.config.endpoint.trim_end_matches('/'));
        let resp = self
            .apply_headers(self.http_client.get(&url))
            .send()
            .await
            .map_err(|e| AgentOSError::network(&format!("detect request failed: {}", e)))?;
        let ok = resp.status().is_success();
        Ok(DetectionResult {
            detected_type: ProtocolType::JsonRpc,
            type_name: ProtocolType::JsonRpc.to_string(),
            confidence: if ok { 100.0 } else { 0.0 },
            is_streaming: ok,
            has_binary_payload: false,
        })
    }

    /// Send a JSON-RPC 2.0 request through POST /
    pub async fn send_request(
        &self,
        method: &str,
        params: Option<HashMap<String, Value>>,
    ) -> Result<Value, AgentOSError> {
        if !matches!(self.config.protocol_type, ProtocolType::JsonRpc | ProtocolType::AutoDetect) {
            return Err(AgentOSError::with_code(
                CODE_NOT_SUPPORTED,
                &format!("网关未提供 {} 协议适配路由，仅支持 JSON-RPC 2.0", self.config.protocol_type),
            ));
        }
        {
            let mut stats = self.stats.lock().map_err(|_| AgentOSError::internal("统计锁已损坏"))?;
            stats.requests_sent += 1;
        }

        let payload = json!({
            "jsonrpc": "2.0",
            "id": format!("req_{}", chrono::Utc::now().timestamp_millis()),
            "method": method,
            "params": Value::Object(params.unwrap_or_default().into_iter().collect()),
        });
        let url = format!("{}/", self.config.endpoint.trim_end_matches('/'));
        let mut delay = self.config.retry_delay;
        let mut last_error = None;

        for attempt in 0..=self.config.retry_count {
            if attempt > 0 {
                tokio::time::sleep(delay).await;
                delay *= 2;
            }
            let builder = self
                .apply_headers(self.http_client.post(&url))
                .header(header::CONTENT_TYPE, "application/json")
                .json(&payload);
            match builder.send().await {
                Ok(resp) => {
                    let status = resp.status();
                    let text = resp.text().await.unwrap_or_default();
                    if !status.is_success() {
                        return Err(AgentOSError::with_code(
                            crate::error::http_status_to_code(status.as_u16()),
                            &text,
                        ));
                    }
                    let value: Value = serde_json::from_str(&text)
                        .map_err(|e| AgentOSError::parse_error(&format!("解析 JSON-RPC 响应失败: {}", e)))?;
                    if let Some(err) = value.get("error").and_then(Value::as_object) {
                        if !err.is_empty() {
                            let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
                            let msg = err.get("message").and_then(Value::as_str).unwrap_or("JSON-RPC error");
                            return Err(AgentOSError::with_code(rpc_error_code(code), msg));
                        }
                    }
                    return Ok(value);
                }
                Err(e) => {
                    last_error = Some(AgentOSError::network(&format!("request failed: {}", e)));
                }
            }
        }
        Err(last_error.unwrap_or_else(|| AgentOSError::network("request failed")))
    }

    /// Send a streaming request over the gateway SSE endpoint
    pub async fn stream_request<F>(
        &self,
        method: &str,
        params: Option<HashMap<String, Value>>,
        mut on_chunk: F,
    ) -> Result<(), AgentOSError>
    where
        F: FnMut(Vec<u8>) + Send + 'static,
    {
        if !self.config.enable_streaming {
            let result = self.send_request(method, params).await?;
            let data = serde_json::to_vec(&result).unwrap_or_default();
            on_chunk(data);
            return Ok(());
        }
        if !matches!(self.config.protocol_type, ProtocolType::JsonRpc | ProtocolType::AutoDetect) {
            return Err(AgentOSError::with_code(CODE_NOT_SUPPORTED, "网关仅提供 JSON-RPC SSE 流"));
        }
        let stream_method = map_stream_method(method).ok_or_else(|| {
            AgentOSError::with_code(
                CODE_NOT_SUPPORTED,
                &format!("网关不支持流式方法 {}（仅 agent.run / task.submit）", method),
            )
        })?;
        let body = json!({
            "method": stream_method,
            "params": Value::Object(params.unwrap_or_default().into_iter().collect()),
        });
        let url = format!("{}/api/v1/agent/run/stream", self.config.endpoint.trim_end_matches('/'));
        let resp = self
            .apply_headers(self.http_client.post(&url))
            .header(header::ACCEPT, "text/event-stream")
            .json(&body)
            .send()
            .await
            .map_err(|e| AgentOSError::network(&format!("stream request failed: {}", e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(AgentOSError::with_code(
                crate::error::http_status_to_code(status.as_u16()),
                &text,
            ));
        }

        let mut pending: Vec<u8> = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let bytes = chunk.map_err(|e| AgentOSError::network(&format!("stream chunk error: {}", e)))?;
            pending.extend_from_slice(&bytes);
            while let Some(pos) = find_frame_end(&pending) {
                let frame = String::from_utf8_lossy(&pending[..pos]).to_string();
                pending.drain(..pos + 2);
                if let Some(data) = sse_frame_data(&frame) {
                    on_chunk(data.into_bytes());
                }
            }
        }
        if !pending.is_empty() {
            let frame = String::from_utf8_lossy(&pending).to_string();
            if let Some(data) = sse_frame_data(&frame) {
                on_chunk(data.into_bytes());
            }
        }
        Ok(())
    }

    /// Query available protocols from the gateway（仅 JSON-RPC 2.0）
    pub async fn list_protocols(&self) -> Result<Vec<String>, AgentOSError> {
        Ok(vec![ProtocolType::JsonRpc.to_string()])
    }

    /// Test connectivity to a protocol endpoint
    pub async fn test_connection(
        &self,
        protocol_name: &str,
    ) -> Result<ConnectionTestResult, AgentOSError> {
        if protocol_name != "jsonrpc" && protocol_name != "gateway" {
            return Ok(ConnectionTestResult {
                protocol: protocol_name.to_string(),
                status: "unsupported".to_string(),
                status_code: None,
                latency_ms: None,
                error: Some("网关仅提供 JSON-RPC 2.0".to_string()),
            });
        }
        let url = format!("{}/health", self.config.endpoint.trim_end_matches('/'));
        let start = Instant::now();
        match self.apply_headers(self.http_client.get(&url)).send().await {
            Ok(resp) => {
                let latency = start.elapsed().as_secs_f64() * 1000.0;
                let code = resp.status().as_u16();
                let ok = resp.status().is_success();
                Ok(ConnectionTestResult {
                    protocol: protocol_name.to_string(),
                    status: if ok { "ok" } else { "error" }.to_string(),
                    status_code: Some(code),
                    latency_ms: Some(latency),
                    error: if ok { None } else { Some(format!("HTTP {}", code)) },
                })
            }
            Err(e) => Ok(ConnectionTestResult {
                protocol: protocol_name.to_string(),
                status: "error".to_string(),
                status_code: None,
                latency_ms: Some(start.elapsed().as_secs_f64() * 1000.0),
                error: Some(e.to_string()),
            }),
        }
    }

    /// Get capabilities of a specific protocol adapter
    pub async fn get_capabilities(&self, protocol_name: &str) -> Result<Value, AgentOSError> {
        if protocol_name != "jsonrpc" && protocol_name != "gateway" {
            return Err(AgentOSError::with_code(
                CODE_NOT_SUPPORTED,
                &format!("网关未提供 {} 协议适配", protocol_name),
            ));
        }
        Ok(json!({
            "name": "jsonrpc",
            "version": "2.0",
            "supportedMethods": [
                "sched.schedule_task", "sched.get_task", "sched.cancel",
                "sched.get_stats", "mem.write", "mem.get", "mem.search",
                "mem.recent", "mem.delete", "mem.count", "mem.evolve",
                "mem.get_stats", "tool.list_tools", "tool.get_tool",
                "tool.execute_tool", "tool.register", "agent.run",
                "agent.cancel", "agent.turns"
            ],
            "features": ["json-rpc-over-http", "sse-stream"],
            "streamingSupported": true,
            "authenticationRequired": false
        }))
    }

    /// Get protocol statistics
    pub fn stats(&self) -> ProtocolStats {
        self.stats.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn apply_headers(&self, mut builder: RequestBuilder) -> RequestBuilder {
        for (key, value) in &self.config.extra_headers {
            builder = builder.header(key, value);
        }
        if let Some(ref api_key) = self.config.api_key {
            builder = builder.bearer_auth(api_key);
        }
        builder
    }
}

fn map_stream_method(method: &str) -> Option<&'static str> {
    match method {
        "agent.run" | "agent.run_stream" => Some("agent.run_stream"),
        "task.submit" | "task.submit_stream" => Some("task.submit_stream"),
        _ => None,
    }
}

fn find_frame_end(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|w| w == b"\n\n")
}

fn sse_frame_data(frame: &str) -> Option<String> {
    let lines: Vec<&str> = frame
        .split('\n')
        .filter_map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            line.strip_prefix("data:").map(|rest| rest.trim_start_matches(' '))
        })
        .collect();
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}
