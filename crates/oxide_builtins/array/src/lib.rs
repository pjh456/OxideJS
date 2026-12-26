//! OxideJS Array 内置实现：constructor、静态方法与全部 Array.prototype 方法。
//! 目录模块按职责分 `common` 共享助手、`from` 构造器与静态方法、`element`
//! 元素变更与查找、`iterate` 高阶迭代、`sort_iterator` 排序与迭代协议、
//! `immutable` ES2023 不可变方法族；共享助手（`from_engine_error`、
//! `create_new_array`、`to_integer_or_infinity_bounded`、`is_constructor_value`、
//! `arraylike_get`）留 `oxide_runtime_api` 常驻模块，本 crate 反向取用。

pub mod array;
