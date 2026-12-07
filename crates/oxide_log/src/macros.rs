//! 内部日志转发宏。
//!
//! [`__log_event`] 是 `$crate::tracing::event!` 的薄封装，供外部 crate 统一
//! 转发日志事件，避免各处直接依赖 `tracing` 的路径。
//!
//! 转发前先按子系统级别做一次轻量检查：日志关闭时只付一次原子读的代价，
//! 不进入 `tracing` 的订阅者过滤与字段格式化路径。解释器派发循环等热路径
//! 每条指令都可能带一条 trace 事件，若每次都走完订阅者判定，关闭日志的
//! 默认形态下也要为不产出的日志付微秒级代价。子系统 id 由 target 字面量
//! 在编译期折出，判定所用级别与订阅者层的过滤读的是同一份原子级别槽，
//! 因此运行期 `set_level` 与 `OXIDE_LOG` 覆盖仍然即时生效。

#[macro_export]
macro_rules! __log_event {
    ($target:expr, $level:expr, $($arg:tt)*) => {{
        // target 恒为字面量：子系统 id 在编译期折出，运行期不参与判定。
        const SUBSYSTEM_ID: $crate::subsystem::SubsystemId = $crate::subsystem::subsystem_of($target);
        if $crate::is_enabled(SUBSYSTEM_ID, &$level) {
            $crate::tracing::event!(target: $target, $level, $($arg)*)
        }
    }};
}
