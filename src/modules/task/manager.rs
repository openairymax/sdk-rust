// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK - 任务管理器实现
// Version: 0.1.21
//
// 与服务端 sched_d 的真实 JSON-RPC 契约对齐（sched.schedule_task /
// sched.get_task / sched.cancel / sched.get_stats）；服务端不存在
// REST /api/v1/tasks 资源路由，list/delete 显式拒绝。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::client::APIClient;
use crate::error::{AgentOSError, CODE_INVALID_PARAMETER, CODE_MISSING_PARAMETER, CODE_TASK_TIMEOUT};
use crate::modules::rpc_helpers::{now_rfc3339, result_map, time_from_ms_or_string, unsupported};
use crate::types::{ListOptions, Task, TaskResult, TaskStatus};
use crate::utils::{get_i64, get_map, get_string};

/// TaskManager 管理任务完整生命周期
pub struct TaskManager {
    api: Arc<dyn APIClient>,
}

impl TaskManager {
    /// 创建新的任务管理器实例
    pub fn new(api: Arc<dyn APIClient>) -> Self {
        TaskManager { api }
    }

    /// 提交新的执行任务
    pub async fn submit(&self, description: &str) -> Result<Task, AgentOSError> {
        self.submit_with_options(description, 0, None).await
    }

    /// 使用扩展选项提交任务（sched.schedule_task）
    pub async fn submit_with_options(
        &self,
        description: &str,
        priority: i32,
        metadata: Option<HashMap<String, serde_json::Value>>,
    ) -> Result<Task, AgentOSError> {
        if description.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "任务描述不能为空"));
        }

        let result = self
            .api
            .rpc(
                "sched.schedule_task",
                json!({
                    "task": {
                        "task_description": description,
                        "priority": priority,
                    }
                }),
            )
            .await?;
        let data = result_map(result, "任务创建响应格式异常")?;
        let task_id = get_string(&data, "task_id");
        if task_id.is_empty() {
            return Err(AgentOSError::invalid_response("任务创建响应缺少 task_id"));
        }

        let now = now_rfc3339();
        Ok(Task {
            id: task_id,
            description: description.to_string(),
            status: TaskStatus::Pending,
            priority,
            output: None,
            error: None,
            metadata: metadata.unwrap_or_default(),
            created_at: now.clone(),
            updated_at: now,
        })
    }

    /// 获取指定任务的详细信息（sched.get_task）
    pub async fn get(&self, task_id: &str) -> Result<Task, AgentOSError> {
        if task_id.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "任务ID不能为空"));
        }

        let result = self
            .api
            .rpc("sched.get_task", json!({ "task_id": task_id }))
            .await?;
        let data = result_map(result, "任务详情响应格式异常")?;
        Ok(parse_task_from_map(data, task_id))
    }

    /// 查询任务的当前状态
    pub async fn query(&self, task_id: &str) -> Result<TaskStatus, AgentOSError> {
        Ok(self.get(task_id).await?.status)
    }

    /// 阻塞等待任务到达终态，支持超时控制
    pub async fn wait(&self, task_id: &str, timeout: Duration) -> Result<TaskResult, AgentOSError> {
        let start = Instant::now();
        loop {
            let task = self.get(task_id).await?;
            if task.status.is_terminal() {
                return Ok(TaskResult {
                    id: task.id,
                    status: task.status,
                    output: task.output,
                    error: task.error,
                    start_time: task.created_at,
                    end_time: task.updated_at,
                    duration: start.elapsed().as_secs_f64(),
                });
            }
            if !timeout.is_zero() && start.elapsed() > timeout {
                return Err(AgentOSError::with_code(
                    CODE_TASK_TIMEOUT,
                    &format!("任务 {} 超时", task_id),
                ));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// 取消正在执行的任务（sched.cancel）
    pub async fn cancel(&self, task_id: &str) -> Result<(), AgentOSError> {
        if task_id.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "任务ID不能为空"));
        }
        self.api
            .rpc("sched.cancel", json!({ "task_id": task_id }))
            .await?;
        Ok(())
    }

    /// 列出任务（sched_d 不提供列表 RPC，显式拒绝）
    pub async fn list(&self, _opts: Option<&ListOptions>) -> Result<Vec<Task>, AgentOSError> {
        Err(unsupported("sched_d 任务列表接口"))
    }

    /// 删除指定任务（sched_d 只提供取消语义，显式拒绝）
    pub async fn delete(&self, _task_id: &str) -> Result<(), AgentOSError> {
        Err(unsupported("sched_d 任务删除接口"))
    }

    /// 获取已完成任务的结果
    pub async fn get_result(&self, task_id: &str) -> Result<TaskResult, AgentOSError> {
        let task = self.get(task_id).await?;
        if !task.status.is_terminal() {
            return Err(AgentOSError::with_code(CODE_INVALID_PARAMETER, "任务尚未完成"));
        }
        Ok(TaskResult {
            id: task.id,
            status: task.status,
            output: task.output,
            error: task.error,
            start_time: task.created_at,
            end_time: task.updated_at,
            duration: 0.0,
        })
    }

    /// 批量提交多个任务
    pub async fn batch_submit(&self, descriptions: &[&str]) -> Result<Vec<Task>, AgentOSError> {
        let mut tasks = Vec::with_capacity(descriptions.len());
        for desc in descriptions {
            tasks.push(self.submit(desc).await?);
        }
        Ok(tasks)
    }

    /// 获取任务总数（sched.get_stats.total_tasks）
    pub async fn count(&self) -> Result<i64, AgentOSError> {
        let result = self.api.rpc("sched.get_stats", json!({})).await?;
        if result.is_null() {
            return Ok(0);
        }
        let data = result_map(result, "任务统计响应格式异常")?;
        Ok(get_i64(&data, "total_tasks"))
    }
}

fn normalize_task_status(raw: &str) -> TaskStatus {
    match raw.to_lowercase().as_str() {
        "pending" => TaskStatus::Pending,
        "running" => TaskStatus::Running,
        "completed" => TaskStatus::Completed,
        "canceled" | "cancelled" => TaskStatus::Cancelled,
        _ => TaskStatus::Failed,
    }
}

fn parse_task_from_map(data: HashMap<String, serde_json::Value>, fallback_id: &str) -> Task {
    let mut id = get_string(&data, "task_id");
    if id.is_empty() {
        id = fallback_id.to_string();
    }
    let created_at = time_from_ms_or_string(&data, "created_at_ms", "created_at")
        .unwrap_or_else(now_rfc3339);
    let updated_at = time_from_ms_or_string(&data, "finished_at_ms", "updated_at")
        .unwrap_or_else(|| created_at.clone());
    let output = get_string(&data, "output");
    let error = get_string(&data, "error");
    Task {
        id,
        description: get_string(&data, "description"),
        status: normalize_task_status(&get_string(&data, "status")),
        priority: get_i64(&data, "priority") as i32,
        output: if output.is_empty() { None } else { Some(output) },
        error: if error.is_empty() { None } else { Some(error) },
        metadata: get_map(&data, "metadata"),
        created_at,
        updated_at,
    }
}
