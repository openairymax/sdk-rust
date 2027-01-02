// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// 网关 /health 与 /metrics 响应契约解析。
// 字段表与 Python/Go/TypeScript SDK 共用同一份定义；
// 缺字段或类型不符一律返回 InvalidResponse，不用零值伪造。

use serde_json::{Map, Value};
use std::collections::HashMap;

use crate::error::AgentOSError;
use crate::types::{
    EvolutionMetrics, GatewayMetrics, HealthStatus, Metrics, RuntimeMetrics,
};

fn err(path: &str) -> AgentOSError {
    AgentOSError::invalid_response(&format!("协议字段缺失或类型错误: {}", path))
}

fn req_obj<'a>(obj: &'a Map<String, Value>, path: &str, key: &str) -> Result<&'a Map<String, Value>, AgentOSError> {
    obj.get(key)
        .and_then(|v| v.as_object())
        .ok_or_else(|| err(&format!("{}.{}", path, key)))
}

fn req_str(obj: &Map<String, Value>, path: &str, key: &str) -> Result<String, AgentOSError> {
    obj.get(key)
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| err(&format!("{}.{}", path, key)))
}

fn req_bool(obj: &Map<String, Value>, path: &str, key: &str) -> Result<bool, AgentOSError> {
    obj.get(key)
        .and_then(|v| v.as_bool())
        .ok_or_else(|| err(&format!("{}.{}", path, key)))
}

fn req_i64(obj: &Map<String, Value>, path: &str, key: &str) -> Result<i64, AgentOSError> {
    let value = obj.get(key).ok_or_else(|| err(&format!("{}.{}", path, key)))?;
    if let Some(v) = value.as_i64() {
        return Ok(v);
    }
    if let Some(v) = value.as_f64() {
        if v.is_finite() && v.fract() == 0.0 && v >= i64::MIN as f64 && v <= i64::MAX as f64 {
            return Ok(v as i64);
        }
    }
    Err(err(&format!("{}.{}", path, key)))
}

fn req_f64(obj: &Map<String, Value>, path: &str, key: &str) -> Result<f64, AgentOSError> {
    obj.get(key)
        .and_then(|v| {
            if v.is_boolean() {
                None
            } else {
                v.as_f64()
            }
        })
        .ok_or_else(|| err(&format!("{}.{}", path, key)))
}

fn parse_runtime(root: &Map<String, Value>) -> Result<RuntimeMetrics, AgentOSError> {
    let rt = req_obj(root, "metrics", "runtime")?;
    Ok(RuntimeMetrics {
        total_tasks: req_i64(rt, "metrics.runtime", "total_tasks")?,
        active_tasks: req_i64(rt, "metrics.runtime", "active_tasks")?,
        queued_tasks: req_i64(rt, "metrics.runtime", "queued_tasks")?,
        active_sessions: req_i64(rt, "metrics.runtime", "active_sessions")?,
        registered_agents: req_i64(rt, "metrics.runtime", "registered_agents")?,
        memory_records: req_i64(rt, "metrics.runtime", "memory_records")?,
        sched_available: req_bool(rt, "metrics.runtime", "sched_available")?,
        mem_available: req_bool(rt, "metrics.runtime", "mem_available")?,
    })
}

fn parse_evolution(root: &Map<String, Value>) -> Result<EvolutionMetrics, AgentOSError> {
    let ev = req_obj(root, "metrics", "evolution")?;
    let available = req_bool(ev, "metrics.evolution", "available")?;
    if available {
        let source = req_str(ev, "metrics.evolution", "source")?;
        let raw = req_obj(ev, "metrics.evolution", "metrics")?;
        let mut metrics = HashMap::with_capacity(raw.len());
        for (key, value) in raw {
            let number = if value.is_boolean() {
                None
            } else {
                value.as_f64()
            }
            .ok_or_else(|| err(&format!("metrics.evolution.metrics.{}", key)))?;
            metrics.insert(key.clone(), number);
        }
        return Ok(EvolutionMetrics {
            available: true,
            source,
            reason: String::new(),
            metrics,
        });
    }
    Ok(EvolutionMetrics {
        available: false,
        source: String::new(),
        reason: req_str(ev, "metrics.evolution", "reason")?,
        metrics: HashMap::new(),
    })
}

fn parse_gateway(root: &Map<String, Value>) -> Result<GatewayMetrics, AgentOSError> {
    let gw = req_obj(root, "metrics", "gateway")?;
    let mut out = GatewayMetrics {
        requests_total: req_i64(gw, "metrics.gateway", "requests_total")?,
        requests_failed: req_i64(gw, "metrics.gateway", "requests_failed")?,
        bytes_received: req_i64(gw, "metrics.gateway", "bytes_received")?,
        bytes_sent: req_i64(gw, "metrics.gateway", "bytes_sent")?,
        avg_time_ms: 0.0,
        min_time_ms: 0.0,
        max_time_ms: 0.0,
        current_concurrent: 0,
        peak_concurrent: 0,
    };
    if gw.contains_key("avg_time_ms") {
        out.avg_time_ms = req_f64(gw, "metrics.gateway", "avg_time_ms")?;
    }
    if gw.contains_key("min_time_ms") {
        out.min_time_ms = req_f64(gw, "metrics.gateway", "min_time_ms")?;
    }
    if gw.contains_key("max_time_ms") {
        out.max_time_ms = req_f64(gw, "metrics.gateway", "max_time_ms")?;
    }
    if gw.contains_key("current_concurrent") {
        out.current_concurrent = req_i64(gw, "metrics.gateway", "current_concurrent")?;
    }
    if gw.contains_key("peak_concurrent") {
        out.peak_concurrent = req_i64(gw, "metrics.gateway", "peak_concurrent")?;
    }
    Ok(out)
}

pub(super) fn parse_health(raw: &Value) -> Result<HealthStatus, AgentOSError> {
    let obj = raw
        .as_object()
        .ok_or_else(|| err("health"))?;
    Ok(HealthStatus {
        status: req_str(obj, "health", "status")?,
        healthy: req_bool(obj, "health", "healthy")?,
        service: req_str(obj, "health", "service")?,
        version: req_str(obj, "health", "version")?,
        build: req_str(obj, "health", "build")?,
        epoch: req_i64(obj, "health", "epoch")?,
        detail: req_str(obj, "health", "detail")?,
    })
}

pub(super) fn parse_metrics(raw: &Value) -> Result<Metrics, AgentOSError> {
    let obj = raw.as_object().ok_or_else(|| err("metrics"))?;
    Ok(Metrics {
        status: req_str(obj, "metrics", "status")?,
        uptime_seconds: req_i64(obj, "metrics", "uptime_seconds")?,
        runtime: parse_runtime(obj)?,
        evolution: parse_evolution(obj)?,
        gateway: parse_gateway(obj)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_real_health_shape() {
        let raw = json!({
            "status": "healthy", "healthy": true, "service": "gateway",
            "version": "0.1.21", "build": "b1", "epoch": 7, "detail": "ok"
        });
        let health = parse_health(&raw).expect("real health shape must parse");
        assert!(health.healthy);
        assert_eq!(health.service, "gateway");
        assert_eq!(health.epoch, 7);
    }

    #[test]
    fn rejects_old_health_shape() {
        let raw = json!({"status": "healthy", "version": "0.1.21", "uptime": 1, "checks": {}});
        assert!(matches!(parse_health(&raw), Err(AgentOSError::InvalidResponse(_))));
    }

    #[test]
    fn parses_real_metrics_shape() {
        let raw = json!({
            "status": "operational", "uptime_seconds": 12,
            "runtime": {"total_tasks": 5, "active_tasks": 2, "queued_tasks": 1,
                "active_sessions": 3, "registered_agents": 4, "memory_records": 6,
                "sched_available": true, "mem_available": true},
            "evolution": {"available": true, "source": "monit", "metrics": {"step": 2}},
            "gateway": {"requests_total": 10, "requests_failed": 1, "bytes_received": 100,
                "bytes_sent": 200, "avg_time_ms": 1.5, "min_time_ms": 1,
                "max_time_ms": 2, "current_concurrent": 1, "peak_concurrent": 2}
        });
        let metrics = parse_metrics(&raw).expect("real metrics shape must parse");
        assert_eq!(metrics.runtime.total_tasks, 5);
        assert_eq!(metrics.evolution.metrics["step"], 2.0);
        assert_eq!(metrics.gateway.peak_concurrent, 2);
    }

    #[test]
    fn rejects_old_metrics_shape() {
        let raw = json!({"tasks_total": 5, "tasks_completed": 3, "cpu_usage": 0.5});
        assert!(matches!(parse_metrics(&raw), Err(AgentOSError::InvalidResponse(_))));
    }

    #[test]
    fn parses_recorded_fixtures() {
        let health: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/gateway_health.json"))
                .expect("health fixture json");
        let health = parse_health(&health).expect("recorded health fixture must parse");
        assert!(health.healthy);
        assert_eq!(health.epoch, 1760000000);

        let metrics: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/gateway_metrics.json"))
                .expect("metrics fixture json");
        let metrics = parse_metrics(&metrics).expect("recorded metrics fixture must parse");
        assert_eq!(metrics.uptime_seconds, 120);
        assert_eq!(metrics.runtime.total_tasks, 5);
        assert_eq!(metrics.gateway.peak_concurrent, 2);
    }

    #[test]
    fn mutated_fixtures_fail_contract() {
        let mut health: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/gateway_health.json"))
                .expect("health fixture json");
        let moved = health.as_object_mut().unwrap().remove("healthy").unwrap();
        health.as_object_mut().unwrap().insert("healthy_old".to_string(), moved);
        assert!(matches!(parse_health(&health), Err(AgentOSError::InvalidResponse(_))));

        let mut metrics: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/gateway_metrics.json"))
                .expect("metrics fixture json");
        let runtime = metrics.as_object_mut().unwrap().get_mut("runtime").unwrap();
        let moved = runtime.as_object_mut().unwrap().remove("total_tasks").unwrap();
        runtime.as_object_mut().unwrap().insert("total_tasks_old".to_string(), moved);
        assert!(matches!(parse_metrics(&metrics), Err(AgentOSError::InvalidResponse(_))));
    }
}
