//! oxide_cli 库目标：再导出 server 子系统与完成值渲染，供集成测试跨进程引用。
//!
//! 二进制目标（`src/main.rs`）承载 CLI 分派（eval / run / compile / bench /
//! REPL）；server 主体在 `oxide_server`，bench 子系统在 `oxide_bench`，完成值
//! 渲染在 `oxide_engine::format_js_value`。集成测试（`tests/`）经本再导出或直接
//! 引用 `oxide_server` 起真实 server 进程主体。

pub use oxide_engine::format_js_value;
pub use oxide_server::server;
