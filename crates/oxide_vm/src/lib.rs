#![doc = "OxideJS - Register-based VM with epoch arena memory"]
//!
//! 字节码执行与运行时内核层的公开路径：本体在 `oxide_props`（含 Vm、
//! dispatch、session GC、绑定与属性/IC/代理五模块），此处整体再导出，
//! 既有 `oxide_vm::...` 路径与宏保持不变。

pub use oxide_props::*;
