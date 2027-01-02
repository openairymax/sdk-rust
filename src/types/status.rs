// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK - /health 与 /metrics 响应契约类型
// 字段表与 Python/Go/TypeScript SDK 共用；与网关真实响应逐字段对齐。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// HealthStatus 健康检查返回状态（字段对齐网关 /health）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthStatus {
    /// 健康状态 healthy|degraded
    pub status: String,
    /// 健康判定布尔值
    pub healthy: bool,
    /// 服务名（gateway）
    pub service: String,
    /// 版本
    pub version: String,
    /// 构建标识
    pub build: String,
    /// 服务启动 epoch 秒
    pub epoch: i64,
    /// 健康详情
    pub detail: String,
}

/// RuntimeMetrics 运行时计数（字段对齐 /metrics 的 runtime 对象）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeMetrics {
    pub total_tasks: i64,
    pub active_tasks: i64,
    pub queued_tasks: i64,
    pub active_sessions: i64,
    pub registered_agents: i64,
    pub memory_records: i64,
    pub sched_available: bool,
    pub mem_available: bool,
}

/// EvolutionMetrics 演化回路快照（字段对齐 /metrics 的 evolution 对象）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvolutionMetrics {
    pub available: bool,
    pub source: String,
    pub reason: String,
    pub metrics: HashMap<String, f64>,
}

/// GatewayMetrics 网关入口计数（字段对齐 /metrics 的 gateway 对象）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewayMetrics {
    pub requests_total: i64,
    pub requests_failed: i64,
    pub bytes_received: i64,
    pub bytes_sent: i64,
    pub avg_time_ms: f64,
    pub min_time_ms: f64,
    pub max_time_ms: f64,
    pub current_concurrent: i64,
    pub peak_concurrent: i64,
}

/// Metrics 系统运行指标快照（字段对齐网关 /metrics）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Metrics {
    pub status: String,
    pub uptime_seconds: i64,
    pub runtime: RuntimeMetrics,
    pub evolution: EvolutionMetrics,
    pub gateway: GatewayMetrics,
}
