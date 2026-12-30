// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK - 会话管理器实现
// Version: 0.1.21
//
// 契约说明：agent_d 没有会话 CRUD RPC。运行时以调用方传入的 session_id
// 关联 agent.run / mem 账本，agent.turns 提供运行中回合快照，agent.cancel
// 可按 session_id 取消在途运行。因此会话 ID 与上下文由 SDK 侧注册表维护；
// get() 在本地缺失时向 agent.turns 核实；close() 尽力调用 agent.cancel。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::client::APIClient;
use crate::error::{AgentOSError, CODE_MISSING_PARAMETER, CODE_NOT_FOUND};
use crate::modules::rpc_helpers::{now_rfc3339, result_map};
use crate::types::{ListOptions, Session, SessionStatus};
use crate::utils::get_string;

const SESSION_TTL_HOURS: i64 = 24;

/// SessionManager 管理会话完整生命周期
pub struct SessionManager {
    api: Arc<dyn APIClient>,
    sessions: Mutex<HashMap<String, Session>>,
}

impl SessionManager {
    /// 创建新的会话管理器实例
    pub fn new(api: Arc<dyn APIClient>) -> Self {
        SessionManager {
            api,
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// 创建新的匿名会话
    pub async fn create(&self) -> Result<Session, AgentOSError> {
        self.create_internal(None)
    }

    /// 创建绑定指定用户的会话
    pub async fn create_with_user(&self, user_id: &str) -> Result<Session, AgentOSError> {
        if user_id.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "用户ID不能为空"));
        }
        self.create_internal(Some(user_id.to_string()))
    }

    fn create_internal(&self, user_id: Option<String>) -> Result<Session, AgentOSError> {
        let now = now_rfc3339();
        let session = Session {
            id: generate_session_id(),
            user_id,
            status: SessionStatus::Active,
            context: HashMap::new(),
            metadata: HashMap::new(),
            created_at: now.clone(),
            last_activity: now,
        };
        let mut sessions = self.sessions.lock()
            .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
        sessions.insert(session.id.clone(), session.clone());
        Ok(session)
    }

    /// 获取指定会话的详细信息
    pub async fn get(&self, session_id: &str) -> Result<Session, AgentOSError> {
        if session_id.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "会话ID不能为空"));
        }
        {
            let sessions = self.sessions.lock()
                .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
            if let Some(local) = sessions.get(session_id) {
                return Ok(local.clone());
            }
        }

        let result = self.api.rpc("agent.turns", json!({})).await?;
        let data = result_map(result, "会话回合响应格式异常")?;
        let turns = data
            .get("turns")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let matched = turns
            .iter()
            .filter(|turn| turn.get("session_id").and_then(Value::as_str) == Some(session_id))
            .count();
        if matched == 0 {
            return Err(AgentOSError::with_code(
                CODE_NOT_FOUND,
                &format!("会话 {} 不存在", session_id),
            ));
        }

        let now = now_rfc3339();
        let mut metadata = HashMap::new();
        metadata.insert("turns".to_string(), json!(matched));
        let session = Session {
            id: session_id.to_string(),
            user_id: None,
            status: SessionStatus::Active,
            context: HashMap::new(),
            metadata,
            created_at: now.clone(),
            last_activity: now,
        };
        {
            let mut sessions = self.sessions.lock()
                .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
            sessions.insert(session_id.to_string(), session.clone());
        }
        Ok(session)
    }

    /// 设置会话上下文中的指定键值对
    pub async fn set_context(
        &self,
        session_id: &str,
        key: &str,
        value: Value,
    ) -> Result<(), AgentOSError> {
        if session_id.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "会话ID不能为空"));
        }
        if key.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "上下文键不能为空"));
        }
        self.ensure_session(session_id).await?;
        let mut sessions = self.sessions.lock()
            .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
        if let Some(session) = sessions.get_mut(session_id) {
            session.context.insert(key.to_string(), value);
            session.last_activity = now_rfc3339();
        }
        Ok(())
    }

    /// 获取会话上下文中指定键的值
    pub async fn get_context(
        &self,
        session_id: &str,
        key: &str,
    ) -> Result<Value, AgentOSError> {
        if session_id.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "会话ID不能为空"));
        }
        self.ensure_session(session_id).await?;
        let sessions = self.sessions.lock()
            .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
        Ok(sessions
            .get(session_id)
            .and_then(|s| s.context.get(key))
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// 删除会话上下文中的指定键
    pub async fn delete_context(&self, session_id: &str, key: &str) -> Result<(), AgentOSError> {
        if session_id.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "会话ID不能为空"));
        }
        if key.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "上下文键不能为空"));
        }
        self.ensure_session(session_id).await?;
        let mut sessions = self.sessions.lock()
            .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
        if let Some(session) = sessions.get_mut(session_id) {
            session.context.remove(key);
            session.last_activity = now_rfc3339();
        }
        Ok(())
    }

    /// 关闭指定会话（尽力取消在途运行并标记本地会话为非活跃）
    pub async fn close(&self, session_id: &str) -> Result<(), AgentOSError> {
        if session_id.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "会话ID不能为空"));
        }
        self.ensure_session(session_id).await?;
        let _ = self
            .api
            .rpc("agent.cancel", json!({ "session_id": session_id }))
            .await;
        let mut sessions = self.sessions.lock()
            .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
        if let Some(session) = sessions.get_mut(session_id) {
            session.status = SessionStatus::Inactive;
            session.last_activity = now_rfc3339();
        }
        Ok(())
    }

    /// 列出会话，支持分页（按最后活动时间倒序）
    pub async fn list(&self, opts: Option<&ListOptions>) -> Result<Vec<Session>, AgentOSError> {
        let mut snapshot = self.snapshot()?;
        snapshot.sort_by(|a, b| b.last_activity.cmp(&a.last_activity));
        Ok(paginate(snapshot, opts))
    }

    /// 列出指定用户的所有会话
    pub async fn list_by_user(
        &self,
        user_id: &str,
        opts: Option<&ListOptions>,
    ) -> Result<Vec<Session>, AgentOSError> {
        if user_id.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "用户ID不能为空"));
        }
        let mut snapshot = self.snapshot()?;
        snapshot.retain(|s| s.user_id.as_deref() == Some(user_id));
        snapshot.sort_by(|a, b| b.last_activity.cmp(&a.last_activity));
        Ok(paginate(snapshot, opts))
    }

    /// 列出当前所有活跃会话
    pub async fn list_active(&self) -> Result<Vec<Session>, AgentOSError> {
        let mut snapshot = self.snapshot()?;
        snapshot.retain(|s| s.status == SessionStatus::Active);
        snapshot.sort_by(|a, b| b.last_activity.cmp(&a.last_activity));
        Ok(snapshot)
    }

    /// 更新会话的元数据
    pub async fn update(
        &self,
        session_id: &str,
        metadata: HashMap<String, Value>,
    ) -> Result<Session, AgentOSError> {
        if session_id.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "会话ID不能为空"));
        }
        self.ensure_session(session_id).await?;
        let mut sessions = self.sessions.lock()
            .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
        let session = sessions.get_mut(session_id)
            .ok_or_else(|| AgentOSError::with_code(CODE_NOT_FOUND, "会话不存在"))?;
        session.metadata = metadata;
        session.last_activity = now_rfc3339();
        Ok(session.clone())
    }

    /// 刷新会话的活跃时间，防止过期
    pub async fn refresh(&self, session_id: &str) -> Result<(), AgentOSError> {
        if session_id.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "会话ID不能为空"));
        }
        self.ensure_session(session_id).await?;
        let mut sessions = self.sessions.lock()
            .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
        if let Some(session) = sessions.get_mut(session_id) {
            session.last_activity = now_rfc3339();
        }
        Ok(())
    }

    /// 检查指定会话是否已过期
    pub async fn is_expired(&self, session_id: &str) -> Result<bool, AgentOSError> {
        if session_id.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "会话ID不能为空"));
        }
        self.ensure_session(session_id).await?;
        let mut sessions = self.sessions.lock()
            .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
        let session = sessions.get_mut(session_id)
            .ok_or_else(|| AgentOSError::with_code(CODE_NOT_FOUND, "会话不存在"))?;
        if session.status == SessionStatus::Expired {
            return Ok(true);
        }
        if let Ok(last) = chrono::DateTime::parse_from_rfc3339(&session.last_activity) {
            let age = chrono::Utc::now().signed_duration_since(last.with_timezone(&chrono::Utc));
            if age > chrono::Duration::hours(SESSION_TTL_HOURS) {
                session.status = SessionStatus::Expired;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// 获取会话总数
    pub async fn count(&self) -> Result<i64, AgentOSError> {
        let sessions = self.sessions.lock()
            .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
        Ok(sessions.len() as i64)
    }

    /// 获取活跃会话数
    pub async fn count_active(&self) -> Result<i64, AgentOSError> {
        let sessions = self.sessions.lock()
            .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
        Ok(sessions
            .values()
            .filter(|s| s.status == SessionStatus::Active)
            .count() as i64)
    }

    /// 清理所有已过期的会话，返回清理数量
    pub async fn clean_expired(&self) -> Result<i64, AgentOSError> {
        let now = chrono::Utc::now();
        let mut sessions = self.sessions.lock()
            .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
        let ids: Vec<String> = sessions
            .iter()
            .filter(|(_, session)| {
                if session.status == SessionStatus::Expired {
                    return true;
                }
                chrono::DateTime::parse_from_rfc3339(&session.last_activity)
                    .map(|last| {
                        now.signed_duration_since(last.with_timezone(&chrono::Utc))
                            > chrono::Duration::hours(SESSION_TTL_HOURS)
                    })
                    .unwrap_or(false)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in &ids {
            sessions.remove(id);
        }
        Ok(ids.len() as i64)
    }

    async fn ensure_session(&self, session_id: &str) -> Result<(), AgentOSError> {
        let exists = {
            let sessions = self.sessions.lock()
                .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
            sessions.contains_key(session_id)
        };
        if !exists {
            self.get(session_id).await?;
        }
        Ok(())
    }

    fn snapshot(&self) -> Result<Vec<Session>, AgentOSError> {
        let sessions = self.sessions.lock()
            .map_err(|_| AgentOSError::internal("会话注册表锁已损坏"))?;
        Ok(sessions.values().cloned().collect())
    }
}

fn paginate(sessions: Vec<Session>, opts: Option<&ListOptions>) -> Vec<Session> {
    let mut page = 1;
    let mut page_size = 20;
    if let Some(options) = opts {
        if let Some(pagination) = &options.pagination {
            if pagination.page > 0 {
                page = pagination.page;
            }
            if pagination.page_size > 0 {
                page_size = pagination.page_size;
            }
        }
    }
    let offset = ((page - 1) * page_size) as usize;
    if offset >= sessions.len() {
        return Vec::new();
    }
    let end = (offset + page_size as usize).min(sessions.len());
    sessions[offset..end].to_vec()
}

fn generate_session_id() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 10];
    rand::thread_rng().fill_bytes(&mut bytes);
    let hex = |slice: &[u8]| -> String {
        slice.iter().map(|b| format!("{:02x}", b)).collect()
    };
    format!("sess_{}_{}", hex(&bytes[..8]), hex(&bytes[8..]))
}
