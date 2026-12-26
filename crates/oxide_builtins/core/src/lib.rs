//! OxideJS 核心域内置实现：Object、Reflect、Function、Error 构造器与原型方法、
//! Proxy、Console、全局函数（URI 编解码与 Annex B escape/unescape）、占位 stub、
//! Iterator 包装与迭代协议、JSON parse/stringify、模块命名空间 `__module*`
//! native 组与 toSource 遗留扩展。
//!
//! 存储与共享结构常驻 `oxide_runtime_api`：`MapInner` 在 `map` 模块、
//! `SetKey`/`SetInner` 在 `set` 模块、TypedArray vtable 在 `ta_view`、
//! 模块命名空间条目表机制（`ModuleNsTable` 家族）在 `module_ns`、
//! Error 的 `create_*` 助手在 `error`、强转函数族在根导出，本 crate 经显式
//! 路径取用；`__module*` native 组在本 crate `module` 模块。

pub mod console;
pub mod error;
pub mod function;
pub mod global;
pub mod iterator;
pub mod json;
pub mod module;
pub mod object;
pub mod proxy;
pub mod reflect;
pub mod stubs;
pub mod to_source;
