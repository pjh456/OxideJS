//! Intl 特性域：命名空间对象、十组构造器/原型对、`getCanonicalLocales` 与
//! Locale 构造器（骨架阶段）。
//!
//! 规范化走 ICU4X（CLDR 49，见 `data` 模块），结构校验遵循 UTS35（不接受
//! BCP47 宽松形式）。真实格式化语义（format / formatToParts / resolvedOptions /
//! compare 等）由后续任务填充。

mod cldr;
mod collator;
mod data;
mod date_time_format;
mod native;
mod number_format;
mod plural_rules;

pub use collator::*;
pub use date_time_format::*;
pub use native::*;
pub use number_format::*;
pub use plural_rules::*;
