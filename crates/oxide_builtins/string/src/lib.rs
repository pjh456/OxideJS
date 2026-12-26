//! OxideJS String 与 RegExp 内置实现：String 目录模块（common 文本通道、
//! basic 基础方法、regex 正则与匹配、locale 三方法）与 RegExp 构造器/原型。
//! 两模块同 crate，`regexp` 直接消费 `crate::string` 的文本通道；对
//! `oxide_runtime_api` 的强转、错误与迭代器接口保持依赖。

pub mod regexp;
pub mod string;
