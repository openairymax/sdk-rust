// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK Task（兼容包装）
// Version: 0.1.21
//
// 与服务端 sched_d 的真实 JSON-RPC 契约对齐（sched.get_task / sched.cancel）。

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::error::CODE_TASK_TIMEOUT;
use crate::{AgentOSError, Client};

/// 任务状态枚举
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl TaskStatus {
    /// 从字符串解析任务状态
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(TaskStatus::Pending),
            "running" => Some(TaskStatus::Running),
            "completed" => Some(TaskStatus::Completed),
            "failed" => Some(TaskStatus::Failed),
            "canceled" | "cancelled" => Some(TaskStatus::Cancelled),
            _ => None,
        }
    }

    /// 转换为字符串表示
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskStatus::Pending => "pending",
            TaskStatus::Running => "running",
            TaskStatus::Completed => "completed",
            TaskStatus::Failed => "failed",
            TaskStatus::Cancelled => "cancelled",
        }
    }

    /// 是否为终态
    pub fn is_terminal(&self) -> bool {
        matches!(self, TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Cancelled)
    }
}

impl std::fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// 任务结果
#[derive(Debug)]
pub struct TaskResult {
    pub id: String,
    pub status: String,
    pub output: Option<String>,
    pub error: Option<String>,
}

type Result<T> = std::result::Result<T, AgentOSError>;

/// AgentRT 任务
#[derive(Debug, Clone)]
pub struct Task {
    client: Client,
    id: String,
}

impl Task {
    /// 创建新的 Task 对象
    pub fn new(client: Client, id: String) -> Self {
        Task { client, id }
    }

    /// 获取任务 ID
    pub fn task_id(&self) -> &str {
        &self.id
    }

    async fn fetch(&self) -> Result<Value> {
        self.client
            .rpc("sched.get_task", json!({ "task_id": self.id }))
            .await
    }

    /// 查询任务状态
    pub async fn query(&self) -> Result<TaskStatus> {
        let value = self.fetch().await?;
        let status = value
            .get("status")
            .and_then(Value::as_str)
            .ok_or_else(|| AgentOSError::invalid_response("任务详情缺少 status"))?;
        Ok(TaskStatus::from_str(status).unwrap_or(TaskStatus::Failed))
    }

    /// 等待任务完成
    pub async fn wait(&self, timeout: Option<Duration>) -> Result<TaskResult> {
        let start = Instant::now();

        loop {
            let value = self.fetch().await?;
            let status_str = value
                .get("status")
                .and_then(Value::as_str)
                .ok_or_else(|| AgentOSError::invalid_response("任务详情缺少 status"))?;
            let status = TaskStatus::from_str(status_str).unwrap_or(TaskStatus::Failed);

            if status.is_terminal() {
                let output = value
                    .get("output")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string());
                let error = value
                    .get("error")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string());
                return Ok(TaskResult {
                    id: self.id.clone(),
                    status: status.as_str().to_string(),
                    output,
                    error,
                });
            }

            if let Some(timeout) = timeout {
                if start.elapsed() > timeout {
                    return Err(AgentOSError::with_code(CODE_TASK_TIMEOUT, "Task timed out"));
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// 取消任务（sched.cancel）
    pub async fn cancel(&self) -> Result<bool> {
        self.client
            .rpc("sched.cancel", json!({ "task_id": self.id }))
            .await?;
        Ok(true)
    }
}
