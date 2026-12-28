//! 跨语法域共享的 emit 辅助：解构绑定、可选链、类字段初始化、类属性键、环境记录描述。

pub mod binding;
pub mod chain;
pub mod class_field;
pub mod class_key;
pub mod env_record;
pub mod string_pool;
pub mod target;
