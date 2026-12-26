//! OxideJS 核心域内置实现：Iterator 包装与迭代协议、JSON parse/stringify、
//! 模块命名空间 `__module*` native 组与 toSource 遗留扩展。
//!
//! 存储与共享结构常驻 `oxide_runtime_api`：`MapInner` 在 `map` 模块、
//! `SetKey`/`SetInner` 在 `set` 模块、TypedArray vtable 在 `ta_view`、
//! Object 属性助手在 `object`，本 crate 经显式路径取用；模块命名空间条目表
//! 机制（`ModuleNsTable` 家族）常驻 `oxide_runtime_api::module_ns`，
//! `__module*` native 组在本 crate `module` 模块。

pub mod iterator;
pub mod json;
pub mod module;
pub mod to_source;
