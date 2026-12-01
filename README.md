**Language:** English | [简体中文](README_zh.md)

# Airymax Rust SDK

[![Version](https://img.shields.io/badge/version-0.1.9-5a6b7e)](https://atomgit.com/openairymax/sdk-rust)
[![License](https://img.shields.io/badge/license-AGPL--3.0+Apache--2.0-4a90d9)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-stable-DEA584?logo=rust&logoColor=white)](https://www.rust-lang.org)

> Official Rust development kit for the [Airymax](https://atomgit.com/openairymax/airymaxhub) AI Agent Runtime Platform.
> One of the leaf repositories aggregated by the [sdk](https://atomgit.com/openairymax/sdk) management repo.

---

## Overview

The **Airymax Rust SDK** (`agentrt-rs`, crate `agentrt_rs`) provides a memory-safe, zero-cost-abstraction interface to the Airymax runtime. It is the SDK of choice for performance- and safety-critical workloads.

Agent applications built on this SDK are **runtime tenants**: they invoke system capabilities through the SDK rather than touching kernel internals directly. The crate is async-first (Tokio), fully `serde`-typed, and exposes a typed error-code system that mirrors the runtime's response codes.

## API Architecture

Rust SDK 提供两层 API：

- **传输层**：`Client`（实现 `APIClient`），通过共享的 `reqwest` 连接池与服务端通信，提供 `get/post/put/delete` 等原始请求能力；另有 `new_client()` / `new_client_with_api_key()` 便捷构造函数。
- **领域层**：`TaskManager`、`MemoryManager`、`SessionManager`、`SkillManager`，均由 `Manager::new(Arc<dyn APIClient>)` 构造，封装任务、记忆、会话与技能平面。

```rust
use std::sync::Arc;
use agentrt_rs::{Client, TaskManager};

let client = Arc::new(Client::new("http://localhost:18789")?);
let tasks = TaskManager::new(client); // TaskManager::new(Arc<dyn APIClient>)
```


## Directory Structure

```
sdk-rust/
├── src/
│   ├── lib.rs                  # Crate root, public API exports
│   ├── client/
│   │   ├── mod.rs              # Client module entry
│   │   └── client.rs           # Client / APIClient implementation
│   ├── modules/                # Domain module managers
│   │   ├── mod.rs
│   │   ├── task/               # TaskManager
│   │   ├── memory/             # MemoryManager
│   │   ├── session/            # SessionManager
│   │   └── skill/              # SkillManager
│   ├── hook.rs                 # Hook system
│   ├── plugin.rs               # Plugin system
│   ├── telemetry.rs            # OpenTelemetry tracing
│   ├── syscall.rs              # Syscall bindings
│   ├── protocol.rs             # Protocol handling
│   ├── error.rs                # AgentOSError + error-code constants
│   ├── macros.rs               # Helper macros
│   ├── types/                  # Enums + domain models
│   ├── utils/                  # Helpers
│   └── task.rs / memory.rs / session.rs / skill.rs  # Legacy re-exports
├── tests/                      # Integration tests (managers, async, benchmarks)
├── Cargo.toml                  # Crate manifest (agentrt-rs)
└── README.md                   # This file
```

## Upstream & Downstream Dependencies

### Upstream

- **Runtime**: Connects to a running Airymax / AgentRT instance (`gateway_d`) over HTTP and JSON-RPC 2.0.
- **Protocol**: Speaks the AgentsIPC protocol defined in the platform `protocols/` tree.
- **Configuration**: Resolved from constructor arguments, then environment variables (`AGENTRT_ENDPOINT`, `AGENTRT_TIMEOUT`, `AGENTRT_API_KEY`), then a `http://127.0.0.1:18789` default.

### Downstream

- **Agent applications**: User-written agents depend on `agentrt-rs` to become runtime tenants.
- **Examples**: Reference agents in the platform `ecosystem/examples/`.

## Installation

Add the crate to your `Cargo.toml`:

```toml
[dependencies]
agentrt-rs = "0.1.9"
tokio = { version = "1", features = ["full"] }
```

**Requirements:** Rust edition 2021 (stable toolchain). Runtime dependencies: `reqwest` (HTTP), `tokio` (async runtime), `serde` / `serde_json` (serialization), `thiserror` / `anyhow` (errors), `async-trait`, `chrono`, `uuid`, `urlencoding`, `rand`, `once_cell`, `futures`.

## Quick Start

```rust
use std::sync::Arc;
use std::time::Duration;
use agentrt_rs::{Client, TaskManager};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Arc::new(Client::new("http://localhost:18789")?);
    let tasks = TaskManager::new(client);

    // 提交并等待任务
    let task = tasks.submit(r#"{"input": "analyze data"}"#).await?;
    let result = tasks.wait(&task.id, Duration::from_secs(60)).await?;
    println!("Task result: {:?}", result.output);

    Ok(())
}
```


### Authentication & configuration

```rust
use std::time::Duration;
use agentrt_rs::Client;

// 带 API Key
let client = Client::new_with_api_key("http://localhost:18789", "your-api-key")?;

// 或自定义超时
let client = Client::new_with_timeout("http://localhost:18789", Duration::from_secs(30))?;
```

### Module managers (lower-level API)

For fine-grained control the SDK also exposes the underlying managers (`TaskManager`, `MemoryManager`, `SessionManager`, `SkillManager`) that back the four planes.

```rust
use std::sync::Arc;
use agentrt_rs::{Client, MemoryLayer, MemoryManager};

let client = Arc::new(Client::new("http://localhost:18789")?);
let memory_mgr = MemoryManager::new(client);
let memory = memory_mgr.write("content", MemoryLayer::L1).await?;
let hits = memory_mgr.search("query", 5).await?;
```

## Build & Test

```bash
# Build
cargo build --release

# Run all tests
cargo test

# Run a specific integration test
cargo test --test managers_test

# Lint
cargo clippy --all-targets

# Generate docs
cargo doc --open
```

## Branch Strategy

This leaf repository is developed on **`develop/hubs-01`**; its `main` is a release snapshot. The aggregating `sdk` management repo develops directly on `main`.

## License

Dual-licensed under **AGPL v3 + Apache 2.0** (SPDX: `AGPL-3.0-or-later OR Apache-2.0`). See [LICENSE](LICENSE) for the full text.

Copyright (c) 2025-2026 **SPHARX Ltd.** All Rights Reserved.
