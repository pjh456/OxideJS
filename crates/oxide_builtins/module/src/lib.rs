//! OxideJS 模块求值域内置实现：模块命名空间 `__module*` native 组、
//! toSource 遗留扩展与 eval 全局函数。键遍历与命名空间导出排序等共享
//! 辅助留 `oxide_builtins_core::object`，本 crate 取用。

pub mod eval;
pub mod module;
pub mod to_source;
