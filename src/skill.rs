// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK Skill（兼容包装）
// Version: 0.1.21
//
// 与服务端 tool_d 的真实 JSON-RPC 契约对齐（tool.get_tool / tool.execute_tool）。

use serde_json::{json, Value};
use std::collections::HashMap;

use crate::{AgentOSError, Client};

/// Skill result
#[derive(Debug)]
pub struct SkillResult {
    pub success: bool,
    pub output: Option<Value>,
    pub error: Option<String>,
}

/// Skill info
#[derive(Debug)]
pub struct SkillInfo {
    pub name: String,
    pub description: String,
    pub version: String,
    pub parameters: HashMap<String, Value>,
}

type Result<T> = std::result::Result<T, AgentOSError>;

/// Skill
#[derive(Debug, Clone)]
pub struct Skill {
    client: Client,
    name: String,
}

impl Skill {
    /// Create a new Skill object
    pub fn new(client: Client, name: String) -> Self {
        Skill { client, name }
    }

    /// Execute the skill with the given parameters
    pub async fn execute(&self, parameters: Option<HashMap<String, Value>>) -> Result<SkillResult> {
        let params = Value::Object(parameters.unwrap_or_default().into_iter().collect());
        let value = self
            .client
            .rpc(
                "tool.execute_tool",
                json!({ "tool_id": self.name, "params": params }),
            )
            .await?;
        let obj = value
            .as_object()
            .ok_or_else(|| AgentOSError::invalid_response("技能执行响应格式异常"))?;

        let success = match obj.get("success") {
            Some(Value::Bool(v)) => *v,
            Some(Value::Number(n)) => n.as_i64() == Some(1),
            _ => false,
        };
        let mut error = None;
        if !success {
            let message = if let Some(err) = obj.get("err").and_then(Value::as_object) {
                let diag = err.get("diag").and_then(Value::as_str).unwrap_or("");
                let class = err.get("class").and_then(Value::as_str).unwrap_or("");
                if !diag.is_empty() {
                    diag.to_string()
                } else if !class.is_empty() {
                    class.to_string()
                } else {
                    "工具执行失败".to_string()
                }
            } else if let Some(code) = obj.get("error_code").and_then(Value::as_i64) {
                format!("工具执行失败（错误码 {}）", code)
            } else {
                "工具执行失败".to_string()
            };
            error = Some(message);
        }
        Ok(SkillResult {
            success,
            output: obj.get("output").cloned(),
            error,
        })
    }

    /// Get information about the skill
    pub async fn get_info(&self) -> Result<SkillInfo> {
        let value = self
            .client
            .rpc("tool.get_tool", json!({ "tool_id": self.name }))
            .await?;
        let obj = value
            .as_object()
            .ok_or_else(|| AgentOSError::invalid_response("技能信息响应格式异常"))?;

        let description = obj
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut parameters = HashMap::new();
        if let Some(schema) = obj.get("input_schema").and_then(Value::as_object) {
            for (k, v) in schema {
                parameters.insert(k.clone(), v.clone());
            }
        }
        Ok(SkillInfo {
            name: self.name.clone(),
            description,
            version: "1.0.0".to_string(),
            parameters,
        })
    }
}
