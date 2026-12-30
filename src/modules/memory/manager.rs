// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK - 记忆管理器实现
// Version: 0.1.21
//
// 与服务端 mem_d 的真实 JSON-RPC 契约对齐（mem.write / mem.get /
// mem.search / mem.recent / mem.delete / mem.evolve / mem.get_stats）；
// 服务端不存在 REST /api/v1/memories 资源路由，update/clear 显式拒绝。

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::client::APIClient;
use crate::error::{AgentOSError, CODE_MISSING_PARAMETER};
use crate::modules::rpc_helpers::{now_rfc3339, result_map, unsupported, value_to_map};
use crate::types::{ListOptions, Memory, MemoryLayer, MemorySearchResult};
use crate::utils::{get_i64, get_string};

const MEM_RECENT_MAX: i32 = 1000;

/// MemoryManager 管理记忆完整生命周期
pub struct MemoryManager {
    api: Arc<dyn APIClient>,
}

impl MemoryManager {
    /// 创建新的记忆管理器实例
    pub fn new(api: Arc<dyn APIClient>) -> Self {
        MemoryManager { api }
    }

    /// 写入一条新记忆到指定层级
    pub async fn write(&self, content: &str, layer: MemoryLayer) -> Result<Memory, AgentOSError> {
        self.write_with_options(content, layer, None).await
    }

    /// 使用元数据选项写入新记忆（mem.write）
    pub async fn write_with_options(
        &self,
        content: &str,
        layer: MemoryLayer,
        metadata: Option<HashMap<String, Value>>,
    ) -> Result<Memory, AgentOSError> {
        if content.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "记忆内容不能为空"));
        }

        let mut stored = metadata.clone().unwrap_or_default();
        stored.insert("layer".to_string(), Value::String(layer.as_str().to_string()));

        let result = self
            .api
            .rpc(
                "mem.write",
                json!({
                    "data": content,
                    "metadata": Value::Object(stored.into_iter().collect()),
                }),
            )
            .await?;
        let data = result_map(result, "记忆写入响应格式异常")?;
        let record_id = get_string(&data, "record_id");
        if record_id.is_empty() {
            return Err(AgentOSError::invalid_response("记忆写入响应缺少 record_id"));
        }

        let now = now_rfc3339();
        Ok(Memory {
            id: record_id,
            content: content.to_string(),
            layer,
            score: 1.0,
            metadata: metadata.unwrap_or_default(),
            created_at: now.clone(),
            updated_at: now,
        })
    }

    /// 获取指定记忆的详细信息（mem.get）
    pub async fn get(&self, memory_id: &str) -> Result<Memory, AgentOSError> {
        if memory_id.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "记忆ID不能为空"));
        }
        let result = self
            .api
            .rpc("mem.get", json!({ "record_id": memory_id }))
            .await?;
        let data = result_map(result, "记忆详情响应格式异常")?;
        Ok(parse_memory_payload(memory_id, &data))
    }

    /// 搜索记忆，返回按相关度排序的结果（mem.search + 逐条 mem.get 水合）
    pub async fn search(
        &self,
        query: &str,
        top_k: i32,
    ) -> Result<MemorySearchResult, AgentOSError> {
        if query.is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "搜索查询不能为空"));
        }
        let top_k = if top_k <= 0 { 10 } else { top_k };
        let limit = top_k.clamp(10, 100);

        let result = self
            .api
            .rpc("mem.search", json!({ "query": query, "limit": limit }))
            .await?;
        let data = result_map(result, "记忆搜索响应格式异常")?;
        let hits = data
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut memories = Vec::with_capacity(hits.len());
        for item in hits {
            let record_id = item
                .get("record_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if record_id.is_empty() {
                continue;
            }
            let mut memory = match self.get(&record_id).await {
                Ok(m) => m,
                Err(_) => continue,
            };
            memory.score = item.get("score").and_then(Value::as_f64).unwrap_or(0.0);
            memories.push(memory);
        }

        let total = data
            .get("total")
            .and_then(Value::as_i64)
            .unwrap_or(memories.len() as i64);
        Ok(MemorySearchResult {
            memories,
            total,
            query: query.to_string(),
            top_k: limit,
        })
    }

    /// 在指定层级内搜索记忆
    pub async fn search_by_layer(
        &self,
        query: &str,
        layer: MemoryLayer,
        top_k: i32,
    ) -> Result<MemorySearchResult, AgentOSError> {
        let requested = if top_k <= 0 { 10 } else { top_k };
        let result = self.search(query, requested).await?;
        let filtered: Vec<Memory> = result
            .memories
            .into_iter()
            .filter(|m| m.layer == layer)
            .take(requested as usize)
            .collect();
        let total = filtered.len() as i64;
        Ok(MemorySearchResult {
            memories: filtered,
            total,
            query: query.to_string(),
            top_k: requested,
        })
    }

    /// 更新指定记忆的内容（mem_d 不支持原地更新，显式拒绝）
    pub async fn update(&self, _memory_id: &str, _content: &str) -> Result<Memory, AgentOSError> {
        Err(unsupported("mem_d 记忆原地更新接口"))
    }

    /// 删除指定记忆（mem.delete）
    pub async fn delete(&self, memory_id: &str) -> Result<(), AgentOSError> {
        if memory_id.trim().is_empty() {
            return Err(AgentOSError::with_code(CODE_MISSING_PARAMETER, "记忆ID不能为空"));
        }
        self.api
            .rpc("mem.delete", json!({ "record_id": memory_id }))
            .await?;
        Ok(())
    }

    /// 列出记忆，按 mem.recent 取足量后在本地切页
    pub async fn list(&self, opts: Option<&ListOptions>) -> Result<Vec<Memory>, AgentOSError> {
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
        let need = (page * page_size).clamp(1, MEM_RECENT_MAX);

        let result = self
            .api
            .rpc("mem.recent", json!({ "limit": need }))
            .await?;
        let data = result_map(result, "记忆列表响应格式异常")?;
        let records = data
            .get("records")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let memories: Vec<Memory> = records
            .iter()
            .filter_map(parse_recent_record)
            .collect();
        let offset = ((page - 1) * page_size) as usize;
        if offset >= memories.len() {
            return Ok(Vec::new());
        }
        let end = (offset + page_size as usize).min(memories.len());
        Ok(memories[offset..end].to_vec())
    }

    /// 按层级列出记忆
    pub async fn list_by_layer(
        &self,
        layer: MemoryLayer,
        opts: Option<&ListOptions>,
    ) -> Result<Vec<Memory>, AgentOSError> {
        let memories = self.list(opts).await?;
        Ok(memories.into_iter().filter(|m| m.layer == layer).collect())
    }

    /// 获取记忆总数（mem.count）
    pub async fn count(&self) -> Result<i64, AgentOSError> {
        let result = self.api.rpc("mem.count", json!({})).await?;
        if result.is_null() {
            return Ok(0);
        }
        let data = result_map(result, "记忆计数响应格式异常")?;
        Ok(get_i64(&data, "count"))
    }

    /// 清空所有记忆数据（mem_d 不提供批量清空接口，显式拒绝）
    pub async fn clear(&self) -> Result<(), AgentOSError> {
        Err(unsupported("mem_d 清空全部记忆接口"))
    }

    /// 批量写入多条记忆
    pub async fn batch_write(
        &self,
        memories: &[(String, MemoryLayer)],
    ) -> Result<Vec<Memory>, AgentOSError> {
        let mut results = Vec::with_capacity(memories.len());
        for (content, layer) in memories {
            results.push(self.write(content, *layer).await?);
        }
        Ok(results)
    }

    /// 触发记忆演化过程（取最近一条记录作为演化源）
    pub async fn evolve(&self) -> Result<(), AgentOSError> {
        let result = self
            .api
            .rpc("mem.recent", json!({ "limit": 1 }))
            .await?;
        let data = result_map(result, "记忆列表响应格式异常")?;
        let record_id = data
            .get("records")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|rec| rec.get("record_id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if record_id.is_empty() {
            return Ok(());
        }
        self.api
            .rpc("mem.evolve", json!({ "record_id": record_id }))
            .await?;
        Ok(())
    }

    /// 获取各层级的记忆统计数据（mem.get_stats）
    pub async fn get_stats(&self) -> Result<HashMap<String, i64>, AgentOSError> {
        let result = self.api.rpc("mem.get_stats", json!({})).await?;
        let mut stats = HashMap::new();
        if result.is_object() {
            flatten_int_stats(&result, &mut stats);
        }
        Ok(stats)
    }
}

fn parse_memory_payload(memory_id: &str, data: &HashMap<String, Value>) -> Memory {
    let meta = parse_metadata(data.get("metadata"));
    let now = now_rfc3339();
    Memory {
        id: memory_id.to_string(),
        content: get_string(data, "data"),
        layer: pick_layer(&meta),
        score: 0.0,
        metadata: strip_layer(meta),
        created_at: now.clone(),
        updated_at: now,
    }
}

fn parse_recent_record(record: &Value) -> Option<Memory> {
    let rec = value_to_map(record);
    let record_id = get_string(&rec, "record_id");
    if record_id.is_empty() {
        return None;
    }
    let meta = parse_metadata(rec.get("metadata"));
    let created_at = rec
        .get("created_at")
        .and_then(Value::as_i64)
        .and_then(|sec| chrono::DateTime::<chrono::Utc>::from_timestamp(sec, 0))
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_else(now_rfc3339);
    Some(Memory {
        id: record_id,
        content: get_string(&rec, "data"),
        layer: pick_layer(&meta),
        score: 0.0,
        metadata: strip_layer(meta),
        created_at: created_at.clone(),
        updated_at: created_at,
    })
}

fn parse_metadata(raw: Option<&Value>) -> HashMap<String, Value> {
    match raw {
        Some(Value::Object(obj)) => obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Some(Value::String(text)) => serde_json::from_str::<HashMap<String, Value>>(text)
            .unwrap_or_default(),
        _ => HashMap::new(),
    }
}

fn pick_layer(meta: &HashMap<String, Value>) -> MemoryLayer {
    meta.get("layer")
        .and_then(Value::as_str)
        .and_then(MemoryLayer::from_str)
        .unwrap_or(MemoryLayer::L1)
}

fn strip_layer(mut meta: HashMap<String, Value>) -> HashMap<String, Value> {
    meta.remove("layer");
    meta
}

fn flatten_int_stats(input: &Value, out: &mut HashMap<String, i64>) {
    if let Some(obj) = input.as_object() {
        for (key, value) in obj {
            if let Some(n) = value.as_i64() {
                out.insert(key.clone(), n);
            } else if let Some(n) = value.as_f64() {
                out.insert(key.clone(), n as i64);
            } else if value.is_object() {
                flatten_int_stats(value, out);
            }
        }
    }
}
