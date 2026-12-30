// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK - HTTP 客户端实现
// Version: 0.1.21
//
// 提供 HTTP 通信层、APIClient 接口定义和依赖倒转抽象。
// 0.1.21 网关只提供 JSON-RPC 2.0（POST /）、/health、/metrics 与 SSE 流入口，
// 高层调用统一通过 APIClient::rpc 完成。

use reqwest::{Client as ReqwestClient, RequestBuilder, StatusCode};
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

use super::builder::ClientBuilder;
use super::rpc::flatten_numbers;
use crate::error::{AgentOSError, http_status_to_code, CODE_UNAVAILABLE};
use crate::types::{APIResponse, HealthStatus, Metrics, RequestOptions, RequestOption};

/// APIClient 定义所有 Manager 共同依赖的通信接口
#[async_trait::async_trait]
pub trait APIClient: Send + Sync {
    /// 执行 HTTP GET 请求
    async fn get(&self, path: &str, opts: Option<Vec<RequestOption>>) -> Result<APIResponse, AgentOSError>;

    /// 执行 HTTP POST 请求
    async fn post(&self, path: &str, body: Option<&Value>, opts: Option<Vec<RequestOption>>) -> Result<APIResponse, AgentOSError>;

    /// 执行 HTTP PUT 请求
    async fn put(&self, path: &str, body: Option<&Value>, opts: Option<Vec<RequestOption>>) -> Result<APIResponse, AgentOSError>;

    /// 执行 HTTP DELETE 请求
    async fn delete(&self, path: &str, opts: Option<Vec<RequestOption>>) -> Result<APIResponse, AgentOSError>;

    /// 通过网关 POST / 发送 JSON-RPC 2.0 请求并返回解码后的 result
    async fn rpc(&self, method: &str, params: Value) -> Result<Value, AgentOSError>;
}

/// Client 是 AgentRT Rust SDK 的核心 HTTP 客户端
#[derive(Debug, Clone)]
pub struct Client {
    pub(super) endpoint: String,
    pub(super) http_client: ReqwestClient,
    pub(super) stream_client: ReqwestClient,
    pub(super) api_key: Option<String>,
    pub(super) user_agent: String,
    pub(super) max_retries: u32,
    pub(super) retry_delay: Duration,
}

/// 响应体最大允许大小（10MB）
const MAX_RESPONSE_BODY_SIZE: usize = 10 * 1024 * 1024;

/// 流式请求的连接建立超时：流本身无总时长上限（长工具循环可持续数分钟），
/// 仅约束建连阶段，避免不可达端点长时间挂起。
pub(super) const STREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

impl Client {
    /// 创建新的 AgentRT 客户端（使用默认配置）
    pub fn new(endpoint: &str) -> Result<Self, AgentOSError> {
        Self::builder(endpoint).build()
    }

    /// 创建客户端构建器
    pub fn builder(endpoint: &str) -> ClientBuilder {
        ClientBuilder::new(endpoint)
    }

    /// 创建带自定义超时的 AgentRT 客户端
    pub fn new_with_timeout(endpoint: &str, timeout: Duration) -> Result<Self, AgentOSError> {
        Self::builder(endpoint)
            .timeout(timeout)
            .build()
    }

    /// 创建带 API Key 的 AgentRT 客户端
    pub fn new_with_api_key(endpoint: &str, api_key: &str) -> Result<Self, AgentOSError> {
        Self::builder(endpoint)
            .api_key(api_key)
            .build()
    }

    /// 获取客户端端点地址
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// 获取 API Key
    pub fn api_key(&self) -> Option<&str> {
        self.api_key.as_deref()
    }

    /// 健康检查 AgentRT 服务状态（GET /health 原始 JSON）
    pub async fn health(&self) -> Result<HealthStatus, AgentOSError> {
        let raw = self.get_raw("/health").await?;
        let data = raw.as_object()
            .ok_or_else(|| AgentOSError::invalid_response("健康检查响应格式异常"))?;

        Ok(HealthStatus {
            status: data.get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string(),
            version: data.get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string(),
            uptime: data.get("uptime")
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            checks: data.get("checks")
                .and_then(|v| v.as_object())
                .map(|obj| obj.iter()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                    .collect())
                .unwrap_or_default(),
        })
    }

    /// 获取 AgentRT 系统运行指标（GET /metrics，递归展平数值叶子）
    pub async fn metrics(&self) -> Result<Metrics, AgentOSError> {
        let raw = self.get_raw("/metrics").await?;
        let mut flat: HashMap<String, f64> = HashMap::new();
        flatten_numbers(&raw, &mut flat);

        Ok(Metrics {
            tasks_total: flat.get("tasks_total").copied().unwrap_or(0.0) as i64,
            tasks_completed: flat.get("tasks_completed").copied().unwrap_or(0.0) as i64,
            tasks_failed: flat.get("tasks_failed").copied().unwrap_or(0.0) as i64,
            memories_total: flat.get("memories_total").copied().unwrap_or(0.0) as i64,
            sessions_active: flat.get("sessions_active").copied().unwrap_or(0.0) as i64,
            skills_loaded: flat.get("skills_loaded").copied().unwrap_or(0.0) as i64,
            cpu_usage: flat.get("cpu_usage").copied().unwrap_or(0.0),
            memory_usage: flat.get("memory_usage").copied().unwrap_or(0.0),
            request_count: flat.get("request_count").copied().unwrap_or(0.0) as i64,
            average_latency_ms: flat.get("average_latency_ms").copied().unwrap_or(0.0),
        })
    }

    /// 执行底层 HTTP 请求，包含序列化、重试和响应解析逻辑
    async fn request_internal(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        opts: Option<Vec<RequestOption>>,
    ) -> Result<APIResponse, AgentOSError> {
        let mut options = RequestOptions::default();
        if let Some(opts_vec) = opts {
            for opt in opts_vec {
                opt(&mut options);
            }
        }

        let mut url = format!("{}{}", self.endpoint, path);
        if !options.query_params.is_empty() {
            let query_string: Vec<String> = options.query_params
                .iter()
                .map(|(k, v)| format!("{}={}", k, v))
                .collect();
            url = format!("{}?{}", url, query_string.join("&"));
        }

        let mut builder: RequestBuilder = self.http_client.request(method, &url);
        let request_id = Self::generate_request_id();

        builder = builder
            .header("Content-Type", "application/json")
            .header("User-Agent", &self.user_agent)
            .header("X-Request-ID", &request_id);

        if let Some(ref api_key) = self.api_key {
            builder = builder.bearer_auth(api_key);
        }
        for (key, value) in &options.headers {
            builder = builder.header(key, value);
        }
        if let Some(data) = body {
            builder = builder.json(data);
        }
        if let Some(timeout) = options.timeout {
            builder = builder.timeout(timeout);
        }

        let mut last_error: Option<AgentOSError> = None;
        for attempt in 0..=self.max_retries {
            if attempt > 0 {
                let delay = self.calculate_backoff(attempt);
                tokio::time::sleep(delay).await;
            }

            let result = builder.try_clone()
                .ok_or_else(|| AgentOSError::internal("无法克隆请求"))?
                .send()
                .await;

            match result {
                Ok(response) => {
                    let status = response.status();
                    if !status.is_success() {
                        let error_body = response.text().await.unwrap_or_default();
                        let error = AgentOSError::with_code(
                            http_status_to_code(status.as_u16()),
                            &error_body,
                        );
                        if self.should_retry(status) {
                            last_error = Some(error);
                            continue;
                        }
                        return Err(error);
                    }

                    if let Some(len) = response.content_length() {
                        if len as usize > MAX_RESPONSE_BODY_SIZE {
                            return Err(AgentOSError::parse_error(&format!(
                                "响应体过大: {} 字节 (上限 {} 字节)",
                                len, MAX_RESPONSE_BODY_SIZE
                            )));
                        }
                    }
                    let response_text = response.text().await
                        .map_err(|e| AgentOSError::parse_error(&format!("读取响应失败: {}", e)))?;
                    let api_response: APIResponse = serde_json::from_str(&response_text)
                        .map_err(|e| AgentOSError::parse_error(&format!("解析响应失败: {}", e)))?;
                    return Ok(api_response);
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

    /// 发起流式 POST，返回原始响应（供 SSE 逐帧读取，不聚合 body）
    pub async fn post_stream(
        &self,
        path: &str,
        body: &Value,
    ) -> Result<reqwest::Response, AgentOSError> {
        let url = format!("{}{}", self.endpoint, path);
        let mut builder = self
            .stream_client
            .post(&url)
            .header("Content-Type", "application/json")
            .header("User-Agent", &self.user_agent)
            .json(body);
        if let Some(ref api_key) = self.api_key {
            builder = builder.bearer_auth(api_key);
        }
        let resp = builder
            .send()
            .await
            .map_err(|e| AgentOSError::network(&e.to_string()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            if status.as_u16() == 503 {
                return Err(AgentOSError::with_code(CODE_UNAVAILABLE, &err_body));
            }
            return Err(AgentOSError::with_code(
                http_status_to_code(status.as_u16()),
                &err_body,
            ));
        }
        Ok(resp)
    }

    /// 生成唯一的请求 ID
    pub(super) fn generate_request_id() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        use rand::Rng;

        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_micros())
            .unwrap_or(0);
        let random: u32 = rand::thread_rng().gen_range(0..999999);

        format!("req-{}-{:06}", timestamp, random)
    }

    /// 计算指数退避延迟（含抖动）
    pub(super) fn calculate_backoff(&self, attempt: u32) -> Duration {
        use rand::Rng;

        let base_ms = self.retry_delay.as_millis() as f64;
        let backoff_ms = base_ms * 2_f64.powi(attempt as i32 - 1);
        let jitter = rand::thread_rng().gen_range(0.0..0.5) * backoff_ms;

        Duration::from_millis((backoff_ms + jitter) as u64)
    }

    /// 根据 HTTP 状态码判断是否应进行重试
    pub(super) fn should_retry(&self, status: StatusCode) -> bool {
        status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS
    }
}

/// 实现 APIClient trait
#[async_trait::async_trait]
impl APIClient for Client {
    async fn get(&self, path: &str, opts: Option<Vec<RequestOption>>) -> Result<APIResponse, AgentOSError> {
        self.request_internal(reqwest::Method::GET, path, None, opts).await
    }

    async fn post(&self, path: &str, body: Option<&Value>, opts: Option<Vec<RequestOption>>) -> Result<APIResponse, AgentOSError> {
        self.request_internal(reqwest::Method::POST, path, body, opts).await
    }

    async fn put(&self, path: &str, body: Option<&Value>, opts: Option<Vec<RequestOption>>) -> Result<APIResponse, AgentOSError> {
        self.request_internal(reqwest::Method::PUT, path, body, opts).await
    }

    async fn delete(&self, path: &str, opts: Option<Vec<RequestOption>>) -> Result<APIResponse, AgentOSError> {
        self.request_internal(reqwest::Method::DELETE, path, None, opts).await
    }

    async fn rpc(&self, method: &str, params: Value) -> Result<Value, AgentOSError> {
        Client::rpc(self, method, params).await
    }
}
