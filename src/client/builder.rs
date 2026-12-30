// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK - 客户端构建器
// Version: 0.1.21

use reqwest::Client as ReqwestClient;
use std::time::Duration;

use super::client::{Client, STREAM_CONNECT_TIMEOUT};
use crate::error::AgentOSError;

/// 客户端构建器
pub struct ClientBuilder {
    endpoint: String,
    timeout: Duration,
    max_retries: u32,
    retry_delay: Duration,
    api_key: Option<String>,
    user_agent: String,
    max_connections: usize,
    idle_conn_timeout: Duration,
}

impl ClientBuilder {
    /// 创建新的构建器
    pub fn new(endpoint: &str) -> Self {
        let endpoint = if endpoint.is_empty() {
            std::env::var("AGENTRT_ENDPOINT")
                .unwrap_or_else(|_| "http://127.0.0.1:2027".to_string())
        } else {
            endpoint.trim_end_matches('/').to_string()
        };

        Self {
            endpoint,
            timeout: Duration::from_secs(30),
            max_retries: 3,
            retry_delay: Duration::from_secs(1),
            api_key: None,
            user_agent: "AgentRT-Rust-tools/0.1.21".to_string(),
            max_connections: 10,
            idle_conn_timeout: Duration::from_secs(90),
        }
    }

    /// 设置请求超时时间
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// 设置最大重试次数
    pub fn max_retries(mut self, max_retries: u32) -> Self {
        self.max_retries = max_retries;
        self
    }

    /// 设置重试间隔
    pub fn retry_delay(mut self, retry_delay: Duration) -> Self {
        self.retry_delay = retry_delay;
        self
    }

    /// 设置 API 密钥
    pub fn api_key(mut self, api_key: &str) -> Self {
        self.api_key = Some(api_key.to_string());
        self
    }

    /// 设置 User-Agent
    pub fn user_agent(mut self, user_agent: &str) -> Self {
        self.user_agent = user_agent.to_string();
        self
    }

    /// 设置最大连接数
    pub fn max_connections(mut self, max_connections: usize) -> Self {
        self.max_connections = max_connections;
        self
    }

    /// 设置空闲连接超时时间
    pub fn idle_conn_timeout(mut self, idle_conn_timeout: Duration) -> Self {
        self.idle_conn_timeout = idle_conn_timeout;
        self
    }

    /// 构建客户端
    ///
    /// # 错误
    /// 如果端点地址格式无效（不以 http:// 或 https:// 开头），返回错误
    pub fn build(self) -> Result<Client, AgentOSError> {
        if !self.endpoint.starts_with("http://") && !self.endpoint.starts_with("https://") {
            return Err(AgentOSError::Config(
                "端点地址必须以 http:// 或 https:// 开头".to_string(),
            ));
        }

        let http_client = ReqwestClient::builder()
            .timeout(self.timeout)
            .pool_max_idle_per_host(self.max_connections)
            .pool_idle_timeout(Some(self.idle_conn_timeout))
            .build()
            .map_err(|e| AgentOSError::Config(format!("创建 HTTP 客户端失败: {}", e)))?;

        let stream_client = ReqwestClient::builder()
            .connect_timeout(STREAM_CONNECT_TIMEOUT)
            .pool_max_idle_per_host(self.max_connections)
            .pool_idle_timeout(Some(self.idle_conn_timeout))
            .build()
            .map_err(|e| AgentOSError::Config(format!("创建流式 HTTP 客户端失败: {}", e)))?;

        Ok(Client {
            endpoint: self.endpoint,
            http_client,
            stream_client,
            api_key: self.api_key,
            user_agent: self.user_agent,
            max_retries: self.max_retries,
            retry_delay: self.retry_delay,
        })
    }
}
