//! OxideJS Temporal 内置实现：Now / Instant / PlainDate / PlainTime /
//! PlainDateTime / PlainMonthDay / PlainYearMonth / ZonedDateTime / Duration
//! 目录模块树。时区数据由 timezone_provider 内嵌 tzdb 提供，系统时钟由
//! chrono 承担，日历换算走 crates.io temporal。

pub mod temporal;
