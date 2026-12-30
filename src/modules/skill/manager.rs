// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK - 技能管理器实现
// Version: 0.1.21
//
// 与服务端 tool_d 的真实 JSON-RPC 契约对齐（tool.list_tools /
// tool.get_tool / tool.execute_tool）；服务端不存在 REST /api/v1/skills
// 资源路由，也没有 load/unload/update/delete 语义，相应操作显式拒绝。

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::client::APIClient;
use crate::error::{AgentOSError, CODE_MISSING_PARAMETER, CODE_NOT_FOUND, CODE_NOT_SUPPORTED};
use crate::modules::rpc_helpers::{now_rfc3339, result_map, unsupported, value_to_map};
use crate::types::{ListOptions, Skill, SkillInfo, SkillResult, SkillStatus};
use crate::utils::get_string;

/// SkillManager 管理技能完整生命周期
pub struct SkillManager {
    api: Arc<dyn APIClient>,
}

impl SkillManager {
    /// 创建新的技能管理器实例
    pub fn new(api: Arc<dyn APIClient>) -> Self {
        SkillManager { api }
    }

    /// 加载指定技能到运行时（tool_d 无加载态，读取定义并校验可用性）
    pub async fn load(&self, skill_name: &str) -> Result<SkillInfo, AgentOSError> {
        self.get_info(skill_name).await
    }

    /// 获取指定技能的详细信息（tool.get_tool）
    pub async fn get(&self, skill_name: &str) -> Result<Skill, AgentOSError> {
        if skill_name.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "技能ID不能为空"));
        }
        let result = self
            .api
            .rpc("tool.get_tool", json!({ "tool_id": skill_name }))
            .await?;
        let data = result_map(result, "技能详情响应格式异常")?;
        Ok(parse_skill_from_definition(&data, skill_name))
    }

    /// 执行指定技能（tool.execute_tool）
    pub async fn execute(
        &self,
        skill_name: &str,
        parameters: Option<HashMap<String, Value>>,
    ) -> Result<SkillResult, AgentOSError> {
        if skill_name.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "技能ID不能为空"));
        }
        let params = parameters.unwrap_or_default();
        let result = self
            .api
            .rpc(
                "tool.execute_tool",
                json!({
                    "tool_id": skill_name,
                    "params": Value::Object(params.into_iter().collect()),
                }),
            )
            .await?;
        let data = result_map(result, "技能执行响应格式异常")?;
        Ok(parse_skill_result(&data))
    }

    /// 卸载指定技能（tool_d 没有卸载/注销 RPC，显式拒绝）
    pub async fn unload(&self, _skill_name: &str) -> Result<(), AgentOSError> {
        Err(unsupported("tool_d 技能卸载接口"))
    }

    /// 列出技能，支持分页（tool.list_tools 返回裸数组，本地切页）
    pub async fn list(&self, opts: Option<&ListOptions>) -> Result<Vec<Skill>, AgentOSError> {
        let defs = self.list_definitions().await?;
        let skills: Vec<Skill> = defs
            .iter()
            .map(|def| parse_skill_from_definition(def, ""))
            .collect();
        Ok(paginate_skills(skills, opts))
    }

    /// 列出当前已加载的技能（available != false 的工具）
    pub async fn list_loaded(&self) -> Result<Vec<Skill>, AgentOSError> {
        let defs = self.list_definitions().await?;
        Ok(defs
            .iter()
            .filter(|def| is_available(def))
            .map(|def| parse_skill_from_definition(def, ""))
            .collect())
    }

    /// 注册新的技能（tool.register 需要 executable，签名无法安全构造）
    pub async fn register(
        &self,
        _name: &str,
        _description: &str,
        _parameters: Option<HashMap<String, Value>>,
    ) -> Result<Skill, AgentOSError> {
        Err(AgentOSError::with_code(
            CODE_NOT_SUPPORTED,
            "tool.register 需要 executable 路径，请直接调用 client.rpc(\"tool.register\", ...)",
        ))
    }

    /// 更新指定技能的描述和参数（tool_d 没有更新 RPC，显式拒绝）
    pub async fn update(
        &self,
        _skill_name: &str,
        _description: &str,
        _parameters: Option<HashMap<String, Value>>,
    ) -> Result<Skill, AgentOSError> {
        Err(unsupported("tool_d 技能更新接口"))
    }

    /// 删除指定技能（tool_d 没有注销/删除 RPC，显式拒绝）
    pub async fn delete(&self, _skill_name: &str) -> Result<(), AgentOSError> {
        Err(unsupported("tool_d 技能删除接口"))
    }

    /// 获取指定技能的只读元信息
    pub async fn get_info(&self, skill_name: &str) -> Result<SkillInfo, AgentOSError> {
        if skill_name.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "技能ID不能为空"));
        }
        let result = self
            .api
            .rpc("tool.get_tool", json!({ "tool_id": skill_name }))
            .await?;
        let data = result_map(result, "技能信息响应格式异常")?;
        let mut name = get_string(&data, "name");
        if name.is_empty() {
            name = skill_name.to_string();
        }
        let desc = get_string(&data, "description");
        Ok(SkillInfo {
            name,
            description: if desc.is_empty() { None } else { Some(desc) },
            version: Some("1.0.0".to_string()),
            parameters: extract_parameters(&data),
        })
    }

    /// 验证技能参数是否合法（按目录项 input_schema.required 校验必填项）
    pub async fn validate(
        &self,
        skill_name: &str,
        parameters: Option<HashMap<String, Value>>,
    ) -> Result<(bool, Vec<String>), AgentOSError> {
        if skill_name.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "技能ID不能为空"));
        }
        let defs = self.list_definitions().await?;
        let target = defs
            .iter()
            .find(|def| get_string(def, "id") == skill_name)
            .ok_or_else(|| {
                AgentOSError::with_code(
                    CODE_NOT_FOUND,
                    &format!("技能不存在或不可见: {}", skill_name),
                )
            })?;
        let params = parameters.unwrap_or_default();
        let mut errors = Vec::new();
        if let Some(required) = target
            .get("input_schema")
            .and_then(Value::as_object)
            .and_then(|schema| schema.get("required"))
            .and_then(Value::as_array)
        {
            for item in required {
                if let Some(key) = item.as_str() {
                    if !key.is_empty() && !params.contains_key(key) {
                        errors.push(format!("缺少必填参数: {}", key));
                    }
                }
            }
        }
        Ok((errors.is_empty(), errors))
    }

    /// 获取技能总数
    pub async fn count(&self) -> Result<i64, AgentOSError> {
        Ok(self.list_definitions().await?.len() as i64)
    }

    /// 获取已加载技能数（可用工具数）
    pub async fn count_loaded(&self) -> Result<i64, AgentOSError> {
        let defs = self.list_definitions().await?;
        Ok(defs.iter().filter(|def| is_available(def)).count() as i64)
    }

    /// 搜索技能（按名称/描述子串匹配，服务端无检索 RPC）
    pub async fn search(&self, query: &str, top_k: i32) -> Result<Vec<Skill>, AgentOSError> {
        if query.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "搜索查询不能为空"));
        }
        let limit = if top_k <= 0 { 10 } else { top_k } as usize;
        let needle = query.to_lowercase();
        let defs = self.list_definitions().await?;
        Ok(defs
            .iter()
            .filter(|def| {
                let name = get_string(def, "name").to_lowercase();
                let desc = get_string(def, "description").to_lowercase();
                name.contains(&needle) || desc.contains(&needle)
            })
            .take(limit)
            .map(|def| parse_skill_from_definition(def, ""))
            .collect())
    }

    /// 批量执行多个技能
    pub async fn batch_execute(
        &self,
        requests: &[(String, HashMap<String, Value>)],
    ) -> Result<Vec<SkillResult>, AgentOSError> {
        let mut results = Vec::with_capacity(requests.len());
        for (skill_id, params) in requests {
            results.push(self.execute(skill_id, Some(params.clone())).await?);
        }
        Ok(results)
    }

    /// 获取指定技能的执行统计数据（tool_d 只提供全局统计，显式拒绝）
    pub async fn get_stats(&self, _skill_name: &str) -> Result<HashMap<String, i64>, AgentOSError> {
        Err(unsupported("tool_d 单技能统计接口"))
    }

    async fn list_definitions(&self) -> Result<Vec<HashMap<String, Value>>, AgentOSError> {
        let result = self.api.rpc("tool.list_tools", json!({})).await?;
        let items = match result.as_array() {
            Some(arr) => arr.clone(),
            None => return Ok(Vec::new()),
        };
        Ok(items.iter().map(value_to_map).collect())
    }
}

fn is_available(def: &HashMap<String, Value>) -> bool {
    def.get("available")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn parse_skill_from_definition(def: &HashMap<String, Value>, fallback_id: &str) -> Skill {
    let mut id = get_string(def, "id");
    if id.is_empty() {
        id = fallback_id.to_string();
    }
    let mut name = get_string(def, "name");
    if name.is_empty() {
        name = id.clone();
    }
    let status = if is_available(def) {
        SkillStatus::Active
    } else {
        SkillStatus::Inactive
    };
    let mut metadata = HashMap::new();
    let reason = get_string(def, "denied_reason");
    if !reason.is_empty() {
        metadata.insert("deniedReason".to_string(), Value::String(reason));
    }
    let desc = get_string(def, "description");
    Skill {
        id,
        name,
        version: Some("1.0.0".to_string()),
        description: if desc.is_empty() { None } else { Some(desc) },
        status,
        parameters: extract_parameters(def),
        metadata,
        created_at: now_rfc3339(),
    }
}

fn extract_parameters(def: &HashMap<String, Value>) -> HashMap<String, Value> {
    if let Some(schema) = def.get("input_schema").and_then(Value::as_object) {
        return schema.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    }
    let mut out = HashMap::new();
    if let Some(items) = def.get("params").and_then(Value::as_array) {
        for item in items {
            if let Some(name) = item.get("name").and_then(Value::as_str) {
                if !name.is_empty() {
                    let schema = item.get("schema").cloned().unwrap_or(Value::Null);
                    out.insert(name.to_string(), schema);
                }
            }
        }
    }
    out
}

fn parse_skill_result(data: &HashMap<String, Value>) -> SkillResult {
    let success = match data.get("success") {
        Some(Value::Bool(v)) => *v,
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        _ => false,
    };
    let mut error = None;
    if !success {
        let message = if let Some(err) = data.get("err").and_then(Value::as_object) {
            let diag = err.get("diag").and_then(Value::as_str).unwrap_or("");
            let class = err.get("class").and_then(Value::as_str).unwrap_or("");
            if !diag.is_empty() {
                diag.to_string()
            } else if !class.is_empty() {
                class.to_string()
            } else {
                "工具执行失败".to_string()
            }
        } else if let Some(code) = data.get("error_code").and_then(Value::as_i64) {
            format!("工具执行失败（错误码 {}）", code)
        } else {
            "工具执行失败".to_string()
        };
        error = Some(message);
    }
    SkillResult {
        success,
        output: data.get("output").cloned(),
        error,
    }
}

fn paginate_skills(skills: Vec<Skill>, opts: Option<&ListOptions>) -> Vec<Skill> {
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
    if offset >= skills.len() {
        return Vec::new();
    }
    let end = (offset + page_size as usize).min(skills.len());
    skills[offset..end].to_vec()
}
