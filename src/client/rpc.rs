// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK - JSON-RPC 2.0 传输与原始 JSON 读取
// Version: 0.1.21
//
// 0.1.21 网关只提供 POST / 的 JSON-RPC 2.0 入口；本文件封装信封构造、
// 错误码映射与 result 解码，并供 health/metrics 直接读取原始 JSON。

use super::Client;
use crate::error::{http_status_to_code, rpc_error_code, AgentOSError, CODE_MISSING_PARAMETER};
use serde_json::{json, Value};
use std::collections::HashMap;

impl Client {
    /// 通过网关 POST / 发送 JSON-RPC 2.0 请求并返回解码后的 result
    pub async fn rpc(&self, method: &str, params: Value) -> Result<Value, AgentOSError> {
        if method.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "RPC 方法名不能为空"));
        }
        let params = if params.is_null() { json!({}) } else { params };
        let payload = json!({
            "jsonrpc": "2.0",
            "id": format!("req_{}", chrono::Utc::now().timestamp_millis()),
            "method": method,
            "params": params,
        });
        let url = format!("{}/", self.endpoint.trim_end_matches('/'));
        let mut last_error: Option<AgentOSError> = None;

        for attempt in 0..=self.max_retries {
            if attempt > 0 {
                tokio::time::sleep(self.calculate_backoff(attempt)).await;
            }
            let mut builder = self
                .http_client
                .post(&url)
                .header("Content-Type", "application/json")
                .header("User-Agent", &self.user_agent)
                .header("X-Request-ID", Self::generate_request_id())
                .json(&payload);
            if let Some(ref api_key) = self.api_key {
                builder = builder.bearer_auth(api_key);
            }

            match builder.send().await {
                Ok(response) => {
                    let status = response.status();
                    if !status.is_success() {
                        let body = response.text().await.unwrap_or_default();
                        let error = AgentOSError::with_code(
                            http_status_to_code(status.as_u16()),
                            &body,
                        );
                        if self.should_retry(status) {
                            last_error = Some(error);
                            continue;
                        }
                        return Err(error);
                    }
                    let text = response
                        .text()
                        .await
                        .map_err(|e| AgentOSError::parse_error(&format!("读取响应失败: {}", e)))?;
                    let envelope: Value = serde_json::from_str(&text)
                        .map_err(|e| AgentOSError::parse_error(&format!("解析 JSON-RPC 响应失败: {}", e)))?;
                    if let Some(err) = envelope.get("error").and_then(|v| v.as_object()) {
                        if !err.is_empty() {
                            let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
                            let message = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("JSON-RPC error");
                            return Err(AgentOSError::with_code(rpc_error_code(code), message));
                        }
                    }
                    return Ok(envelope.get("result").cloned().unwrap_or(Value::Null));
                }
                Err(e) => {
                    let should_retry = e.is_timeout() || e.is_connect();
                    let error = if e.is_timeout() {
                        AgentOSError::timeout(&format!("请求超时: {}", e))
                    } else if e.is_connect() {
                        AgentOSError::connection_refused(&format!("连接被拒绝: {}", e))
                    } else {
                        AgentOSError::network(&format!("网络错误: {}", e))
                    };
                    if should_retry {
                        last_error = Some(error);
                        continue;
                    }
                    return Err(error);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| AgentOSError::network("未知网络错误")))
    }

    /// GET 原始 JSON 端点（/health、/metrics 不返回 APIResponse 包装）
    pub(super) async fn get_raw(&self, path: &str) -> Result<Value, AgentOSError> {
        let url = format!("{}{}", self.endpoint, path);
        let mut builder = self
            .http_client
            .get(&url)
            .header("User-Agent", &self.user_agent)
            .header("X-Request-ID", Self::generate_request_id());
        if let Some(ref api_key) = self.api_key {
            builder = builder.bearer_auth(api_key);
        }
        let response = builder
            .send()
            .await
            .map_err(|e| AgentOSError::network(&e.to_string()))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(AgentOSError::with_code(
                http_status_to_code(status.as_u16()),
                &body,
            ));
        }
        let text = response
            .text()
            .await
            .map_err(|e| AgentOSError::parse_error(&format!("读取响应失败: {}", e)))?;
        serde_json::from_str(&text)
            .map_err(|e| AgentOSError::parse_error(&format!("解析响应失败: {}", e)))
    }
}

/// 递归展平指标对象中的数值叶子
pub(super) fn flatten_numbers(value: &Value, out: &mut HashMap<String, f64>) {
    if let Some(obj) = value.as_object() {
        for (key, v) in obj {
            if let Some(n) = v.as_f64() {
                out.insert(key.clone(), n);
            } else if v.is_object() {
                flatten_numbers(v, out);
            }
        }
    }
}
