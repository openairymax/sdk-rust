// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK - JSON-RPC 真实契约测试
// Version: 0.1.21

use agentrt_rs::{
    APIClient, AgentOSError, CODE_NOT_FOUND, CODE_NOT_SUPPORTED, ListOptions, MemoryLayer,
    MemoryManager, PaginationOptions, SessionManager, SessionStatus, SkillManager, SkillStatus,
    TaskManager, TaskStatus,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use agentrt_rs::types::{APIResponse, RequestOption};

struct MockClient {
    handler: Box<dyn Fn(&str, &Value) -> Result<Value, AgentOSError> + Send + Sync>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl MockClient {
    fn new<F>(handler: F) -> Arc<Self>
    where
        F: Fn(&str, &Value) -> Result<Value, AgentOSError> + Send + Sync + 'static,
    {
        Arc::new(Self {
            handler: Box::new(handler),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl APIClient for MockClient {
    async fn get(&self, _path: &str, _opts: Option<Vec<RequestOption>>) -> Result<APIResponse, AgentOSError> {
        Err(AgentOSError::with_code(CODE_NOT_SUPPORTED, "not used"))
    }

    async fn post(&self, _path: &str, _body: Option<&Value>, _opts: Option<Vec<RequestOption>>) -> Result<APIResponse, AgentOSError> {
        Err(AgentOSError::with_code(CODE_NOT_SUPPORTED, "not used"))
    }

    async fn put(&self, _path: &str, _body: Option<&Value>, _opts: Option<Vec<RequestOption>>) -> Result<APIResponse, AgentOSError> {
        Err(AgentOSError::with_code(CODE_NOT_SUPPORTED, "not used"))
    }

    async fn delete(&self, _path: &str, _opts: Option<Vec<RequestOption>>) -> Result<APIResponse, AgentOSError> {
        Err(AgentOSError::with_code(CODE_NOT_SUPPORTED, "not used"))
    }

    async fn rpc(&self, method: &str, params: Value) -> Result<Value, AgentOSError> {
        self.calls.lock().unwrap().push((method.to_string(), params.clone()));
        (self.handler)(method, &params)
    }
}

#[tokio::test]
async fn task_manager_uses_sched_contract() {
    let client = MockClient::new(|method, params| match method {
        "sched.schedule_task" => Ok(json!({"task_id": "t1"})),
        "sched.get_task" => {
            if params["task_id"] == "t1" {
                Ok(json!({
                    "task_id": "t1",
                    "status": "canceled",
                    "priority": 3,
                    "output": "partial",
                    "created_at_ms": 1700000000000i64,
                }))
            } else {
                Ok(json!({"task_id": "t2", "status": "completed", "output": "done"}))
            }
        }
        "sched.get_stats" => Ok(json!({"total_tasks": 9})),
        "sched.cancel" => Ok(json!({})),
        _ => Err(AgentOSError::with_code(CODE_NOT_SUPPORTED, "unexpected")),
    });
    let mgr = TaskManager::new(client.clone());

    let task = mgr.submit("测试任务").await.unwrap();
    assert_eq!(task.id, "t1");
    assert_eq!(task.status, TaskStatus::Pending);
    let calls = client.calls();
    assert_eq!(calls[0].0, "sched.schedule_task");
    assert_eq!(calls[0].1["task"]["task_description"], "测试任务");

    let fetched = mgr.get("t1").await.unwrap();
    assert_eq!(fetched.status, TaskStatus::Cancelled);
    assert_eq!(fetched.priority, 3);

    assert_eq!(mgr.query("t2").await.unwrap(), TaskStatus::Completed);
    mgr.cancel("t1").await.unwrap();
    assert_eq!(mgr.count().await.unwrap(), 9);

    let list_err = mgr.list(None).await.unwrap_err();
    assert_eq!(list_err.code(), CODE_NOT_SUPPORTED);
    let delete_err = mgr.delete("t1").await.unwrap_err();
    assert_eq!(delete_err.code(), CODE_NOT_SUPPORTED);
}

#[tokio::test]
async fn memory_manager_uses_mem_contract() {
    let client = MockClient::new(|method, params| match method {
        "mem.write" => Ok(json!({"record_id": "m1"})),
        "mem.get" => match params["record_id"].as_str().unwrap_or("") {
            "m1" => Ok(json!({
                "data": "body",
                "metadata": "{\"layer\":\"L2\",\"source\":\"test\"}",
            })),
            "m2" => Ok(json!({"data": "b2", "metadata": "{\"layer\":\"L3\"}"})),
            _ => Err(AgentOSError::with_code(CODE_NOT_FOUND, "missing")),
        },
        "mem.search" => Ok(json!({
            "results": [
                {"record_id": "m1", "score": 0.9},
                {"record_id": "m2", "score": 0.5}
            ],
            "total": 2
        })),
        "mem.recent" => Ok(json!({
            "records": [
                {"record_id": "m1", "data": "a", "metadata": "{\"layer\":\"L1\"}"}
            ]
        })),
        "mem.count" => Ok(json!({"count": 7})),
        "mem.evolve" => Ok(json!({})),
        "mem.get_stats" => Ok(json!({"L1": 10, "nested": {"L3": 5}})),
        _ => Err(AgentOSError::with_code(CODE_NOT_SUPPORTED, "unexpected")),
    });
    let mgr = MemoryManager::new(client.clone());

    let mut meta = HashMap::new();
    meta.insert("source".to_string(), Value::String("test".to_string()));
    let mem = mgr.write_with_options("hello", MemoryLayer::L2, Some(meta)).await.unwrap();
    assert_eq!(mem.id, "m1");
    let calls = client.calls();
    assert_eq!(calls[0].1["metadata"]["layer"], "L2");

    let fetched = mgr.get("m1").await.unwrap();
    assert_eq!(fetched.layer, MemoryLayer::L2);
    assert_eq!(fetched.metadata["source"], "test");
    assert!(!fetched.metadata.contains_key("layer"));

    let search = mgr.search("q", 3).await.unwrap();
    assert_eq!(search.top_k, 10);
    assert_eq!(search.memories.len(), 2);
    let search_call = client
        .calls()
        .into_iter()
        .find(|(m, _)| m == "mem.search")
        .unwrap();
    assert_eq!(search_call.1["limit"], json!(10));

    let filtered = mgr.search_by_layer("q", MemoryLayer::L3, 10).await.unwrap();
    assert_eq!(filtered.memories.len(), 1);
    assert_eq!(filtered.memories[0].id, "m2");

    assert_eq!(mgr.list(None).await.unwrap().len(), 1);
    assert_eq!(mgr.count().await.unwrap(), 7);
    mgr.evolve().await.unwrap();
    let stats = mgr.get_stats().await.unwrap();
    assert_eq!(stats["L1"], 10);
    assert_eq!(stats["L3"], 5);

    assert_eq!(mgr.update("m1", "x").await.unwrap_err().code(), CODE_NOT_SUPPORTED);
    assert_eq!(mgr.clear().await.unwrap_err().code(), CODE_NOT_SUPPORTED);
}

#[tokio::test]
async fn session_manager_uses_local_registry_and_turns() {
    let client = MockClient::new(|method, _params| match method {
        "agent.turns" => Ok(json!({"turns": [{"session_id": "sess_remote"}]})),
        "agent.cancel" => Ok(json!({})),
        _ => Err(AgentOSError::with_code(CODE_NOT_SUPPORTED, "unexpected")),
    });
    let mgr = SessionManager::new(client.clone());

    let session = mgr.create().await.unwrap();
    assert!(session.id.starts_with("sess_"));
    assert_eq!(session.status, SessionStatus::Active);

    mgr.set_context(&session.id, "k", json!("v")).await.unwrap();
    assert_eq!(mgr.get_context(&session.id, "k").await.unwrap(), json!("v"));
    mgr.delete_context(&session.id, "k").await.unwrap();
    assert!(mgr.get_context(&session.id, "k").await.unwrap().is_null());

    let remote = mgr.get("sess_remote").await.unwrap();
    assert_eq!(remote.metadata["turns"], json!(1));
    let missing = mgr.get("sess_missing").await.unwrap_err();
    assert_eq!(missing.code(), CODE_NOT_FOUND);

    mgr.close(&session.id).await.unwrap();
    let closed = mgr.get(&session.id).await.unwrap();
    assert_eq!(closed.status, SessionStatus::Inactive);
    let calls = client.calls();
    assert!(calls.iter().any(|(m, p)| m == "agent.cancel" && p["session_id"] == session.id));
}

#[tokio::test]
async fn skill_manager_uses_tool_contract() {
    let client = MockClient::new(|method, params| match method {
        "tool.get_tool" => Ok(json!({
            "id": "sk1",
            "name": "test-skill",
            "description": "desc",
            "available": true,
            "input_schema": {"required": ["path"]},
        })),
        "tool.list_tools" => Ok(json!([
            {
                "id": "sk1",
                "name": "FileRead",
                "description": "read file",
                "available": true,
                "input_schema": {"required": ["path"]}
            },
            {"id": "sk2", "name": "Shell", "description": "run command", "available": false}
        ])),
        "tool.execute_tool" => {
            if params["tool_id"] == "sk_fail" {
                Ok(json!({"success": false, "err": {"diag": "boom", "class": "exec"}}))
            } else {
                Ok(json!({"success": true, "output": "executed"}))
            }
        }
        _ => Err(AgentOSError::with_code(CODE_NOT_SUPPORTED, "unexpected")),
    });
    let mgr = SkillManager::new(client.clone());

    let skill = mgr.get("sk1").await.unwrap();
    assert_eq!(skill.name, "test-skill");
    assert_eq!(skill.status, SkillStatus::Active);

    let result = mgr.execute("sk1", None).await.unwrap();
    assert!(result.success);
    assert_eq!(result.output, Some(json!("executed")));
    let failed = mgr.execute("sk_fail", None).await.unwrap();
    assert!(!failed.success);
    assert_eq!(failed.error.as_deref(), Some("boom"));

    let all = mgr.list(None).await.unwrap();
    assert_eq!(all.len(), 2);
    let loaded = mgr.list_loaded().await.unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(mgr.count().await.unwrap(), 2);
    assert_eq!(mgr.count_loaded().await.unwrap(), 1);

    let (valid, errors) = mgr.validate("sk1", None).await.unwrap();
    assert!(!valid);
    assert_eq!(errors.len(), 1);
    let mut params = HashMap::new();
    params.insert("path".to_string(), json!("/tmp"));
    let (valid, errors) = mgr.validate("sk1", Some(params)).await.unwrap();
    assert!(valid);
    assert!(errors.is_empty());

    let found = mgr.search("file", 5).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, "sk1");

    assert_eq!(mgr.unload("sk1").await.unwrap_err().code(), CODE_NOT_SUPPORTED);
    assert_eq!(mgr.delete("sk1").await.unwrap_err().code(), CODE_NOT_SUPPORTED);
    assert_eq!(mgr.get_stats("sk1").await.unwrap_err().code(), CODE_NOT_SUPPORTED);
}

#[tokio::test]
async fn memory_list_pagination_uses_recent_limit() {
    let client = MockClient::new(|method, params| match method {
        "mem.recent" => {
            assert_eq!(params["limit"], json!(10));
            Ok(json!({"records": [
                {"record_id": "m1", "data": "a", "metadata": "{\"layer\":\"L1\"}"}
            ]}))
        }
        _ => Err(AgentOSError::with_code(CODE_NOT_SUPPORTED, "unexpected")),
    });
    let mgr = MemoryManager::new(client);
    let opts = ListOptions {
        pagination: Some(PaginationOptions { page: 1, page_size: 10 }),
        ..Default::default()
    };
    let items = mgr.list(Some(&opts)).await.unwrap();
    assert_eq!(items.len(), 1);
}
