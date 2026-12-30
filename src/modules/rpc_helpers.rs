// SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
// SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

// AgentRT Rust SDK - 模块层 RPC 结果解析辅助
// Version: 0.1.21

use serde_json::Value;
use std::collections::HashMap;

use crate::error::{AgentOSError, CODE_NOT_SUPPORTED};
use crate::utils::get_string;

pub(crate) fn unsupported(feature: &str) -> AgentOSError {
    AgentOSError::with_code(
        CODE_NOT_SUPPORTED,
        &format!("{} 不被 0.1.21 网关支持", feature),
    )
}

pub(crate) fn result_map(
    value: Value,
    err_msg: &str,
) -> Result<HashMap<String, Value>, AgentOSError> {
    value
        .as_object()
        .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .ok_or_else(|| AgentOSError::invalid_response(err_msg))
}

pub(crate) fn value_to_map(value: &Value) -> HashMap<String, Value> {
    value
        .as_object()
        .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

pub(crate) fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

pub(crate) fn time_from_ms_or_string(
    data: &HashMap<String, Value>,
    ms_key: &str,
    str_key: &str,
) -> Option<String> {
    if let Some(ms) = data.get(ms_key).and_then(Value::as_i64) {
        if ms > 0 {
            return chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
                .map(|dt| dt.to_rfc3339());
        }
    }
    let raw = get_string(data, str_key);
    if raw.is_empty() {
        None
    } else {
        Some(raw)
    }
}
