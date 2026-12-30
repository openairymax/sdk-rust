// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK Session（兼容包装）
// Version: 0.1.21
//
// agent_d 没有会话 CRUD RPC：上下文由 SDK 侧保存，close 尽力调用 agent.cancel。

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::error::CODE_MISSING_PARAMETER;
use crate::{AgentOSError, Client};

type Result<T> = std::result::Result<T, AgentOSError>;

/// Session
#[derive(Debug, Clone)]
pub struct Session {
    client: Client,
    id: String,
    context: Arc<Mutex<HashMap<String, Value>>>,
}

impl Session {
    /// Create a new Session object
    pub fn new(client: Client, id: String) -> Self {
        Session {
            client,
            id,
            context: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Set a context value for the session
    pub async fn set_context(&self, key: &str, value: Value) -> Result<bool> {
        if key.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "上下文键不能为空"));
        }
        let mut context = self
            .context
            .lock()
            .map_err(|_| AgentOSError::internal("会话上下文锁已损坏"))?;
        context.insert(key.to_string(), value);
        Ok(true)
    }

    /// Get a context value from the session
    pub async fn get_context(&self, key: &str) -> Result<Value> {
        let context = self
            .context
            .lock()
            .map_err(|_| AgentOSError::internal("会话上下文锁已损坏"))?;
        Ok(context.get(key).cloned().unwrap_or(Value::Null))
    }

    /// Close the session（尽力取消在途运行）
    pub async fn close(&self) -> Result<bool> {
        let _ = self
            .client
            .rpc("agent.cancel", json!({ "session_id": self.id }))
            .await;
        Ok(true)
    }
}
