#![doc = "OxideJS - Register-based VM with epoch arena memory"]
//!
//! 本体在 `oxide_async`（VM 核心、session GC、绑定、属性/IC/代理与 Promise
//! 运行时 + 微任务队列），此处整体再导出，既有 `oxide_props::...` 路径与宏
//! 保持不变。

pub use oxide_async::*;
/// 通用消息队列：`crossbeam_channel` 的薄封装（本体在 `oxide_kernel`）。
pub use oxide_kernel::message_queue;
/// JS 值类型再导出（来自 `oxide_types`），作为本 crate 公共 API 的一部分。
pub use oxide_types::value::JsValue;
