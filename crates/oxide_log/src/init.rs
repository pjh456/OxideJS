//! 日志初始化。
//!
//! `init` 一次性初始化全局 `tracing` subscriber，输出可定向到 stderr / stdout /
//! 按日滚动的文件 / 追加写的精确文件；[`set_level`] 与 `get_subsystem` 提供运行期
//! 级别控制。
//! 重复调用 `init` 幂等（内部 `Once`），后续调用不生效。
//! 时间戳统一毫秒精度（`MillisTime`，`epoch秒.毫秒`），供 GC 周期关联与
//! 跨进程现场拼接。

use std::fs::OpenOptions;
use std::io;
use std::path::PathBuf;
use std::sync::{Once, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::FormatTime;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer;

use crate::filter::SubsystemFilter;
use crate::level::Level;
use crate::subsystem::{self, SubsystemId, SUBSYSTEM_COUNT};

/// 毫秒精度时间戳：tracing 缺省 `SystemTime` 为秒精度，GC 周期关联与跨进程
/// 现场拼接需要毫秒级；输出 `epoch秒.毫秒`。
struct MillisTime;

impl FormatTime for MillisTime {
    fn format_time(&self, w: &mut Writer<'_>) -> std::fmt::Result {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        write!(w, "{}.{:03}", now.as_secs(), now.subsec_millis())
    }
}

/// 日志输出目标。
#[derive(Debug, Clone)]
pub enum Output {
    /// 写到标准错误（默认）。
    Stderr,
    /// 写到标准输出。
    Stdout,
    /// 按日滚动写入 `dir` 目录下的 `oxide.log`。
    File(PathBuf),
    /// 追加写入指定文件（不滚动）。
    FileExact(PathBuf),
}

/// 日志初始化配置。
///
/// `levels` 按 [`SubsystemId`] 的下标顺序给出各子系统初始级别；
/// 默认值为输出到 stderr 且全部子系统关闭。
pub struct LogConfig {
    pub output: Output,
    pub levels: [Level; SUBSYSTEM_COUNT],
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            output: Output::Stderr,
            levels: [Level::Off; SUBSYSTEM_COUNT],
        }
    }
}

static INIT: Once = Once::new();
static SUBSYSTEM: OnceLock<SubsystemFilter> = OnceLock::new();
static FILE_GUARD: OnceLock<tracing_appender::non_blocking::WorkerGuard> = OnceLock::new();

/// 获取全局 [`SubsystemFilter`]，供日志宏在检查级别时使用。
///
/// # Panics
///
/// 若在调用 [`init`] 之前调用会 panic——日志宏必须发生在初始化之后。
pub fn get_subsystem() -> &'static SubsystemFilter {
    SUBSYSTEM.get().expect("oxide_log::init() must be called before logging")
}

/// 运行期调整指定子系统的日志级别。
///
/// 直接写全局过滤器，无需重新初始化 subscriber。
pub fn set_level(id: SubsystemId, level: Level) {
    get_subsystem().set_level(id, level);
}

/// 日志事件转发前的级别预判，供日志宏在构造事件之前调用。
///
/// 判读与订阅者层的子系统过滤器一致：子系统级别为 `Off`、或事件级别高于
/// 该子系统当前级别时不放行。判定读的是同一份原子级别槽，因此 [`set_level`]
/// 与 `OXIDE_LOG` 环境变量的覆盖都即时生效。
///
/// # 边界与前提
/// - [`init`] 之前调用返回 `false`：此时全局没有 subscriber，事件本就丢弃，
///   预判不会改变可观察行为（也不像 [`get_subsystem`] 那样 panic）。
#[inline]
pub fn is_enabled(id: SubsystemId, level: &tracing::Level) -> bool {
    let Some(filter) = SUBSYSTEM.get() else {
        return false;
    };
    let max = filter.get_level(id);
    max != Level::Off && *level <= max.as_tracing_level()
}

/// 初始化全局日志 subscriber。
///
/// 按 [`LogConfig::levels`] 设置各子系统初始级别，再读取 `OXIDE_LOG` 环境变量
/// 覆盖，最后按 `output` 组装 subscriber。内部以 `Once` 保证只执行一次。
pub fn init(config: &LogConfig) {
    INIT.call_once(|| {
        let filter = SubsystemFilter::new();
        for (i, level) in config.levels.iter().enumerate() {
            let id = match i {
                0 => SubsystemId::Vm,
                1 => SubsystemId::Ic,
                2 => SubsystemId::Kernel,
                3 => SubsystemId::Builtins,
                _ => continue,
            };
            filter.set_level(id, *level);
        }
        SUBSYSTEM.set(filter.clone()).ok();

        let env_filter = EnvFilter::try_from_env("OXIDE_LOG").unwrap_or_else(|_| EnvFilter::new("oxide=trace"));

        subsystem::apply_env_levels();

        let stderr_layer = tracing_subscriber::fmt::Layer::default()
            .with_writer(io::stderr)
            .with_ansi(false)
            .with_timer(MillisTime)
            .compact();

        match &config.output {
            Output::Stderr => {
                let subscriber = tracing_subscriber::Registry::default()
                    .with(env_filter)
                    .with(stderr_layer.with_filter(filter));
                subscriber.init();
            }
            Output::Stdout => {
                let stdout_layer = tracing_subscriber::fmt::Layer::default()
                    .with_writer(io::stdout)
                    .with_ansi(false)
                    .with_timer(MillisTime)
                    .compact();
                let subscriber = tracing_subscriber::Registry::default()
                    .with(env_filter)
                    .with(stdout_layer.with_filter(filter));
                subscriber.init();
            }
            Output::File(dir) => {
                let file_appender = tracing_appender::rolling::daily(dir, "oxide.log");
                let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);
                FILE_GUARD.set(guard).ok();

                let file_layer = tracing_subscriber::fmt::Layer::default()
                    .with_writer(non_blocking)
                    .with_ansi(false)
                    .with_timer(MillisTime)
                    .compact();

                let subscriber = tracing_subscriber::Registry::default()
                    .with(env_filter)
                    .with(stderr_layer.with_filter(filter.clone()))
                    .with(file_layer.with_filter(filter));
                subscriber.init();
            }
            Output::FileExact(path) => {
                // 同步写：低频诊断事件，不引入 non_blocking 与 FILE_GUARD 全局槽。
                // 打开失败响亮失败：静默回落 stderr 会让日志文件永远为空，更难诊断。
                let file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .expect("打开日志文件失败：server 启动时打开自家临时目录下的文件失败是异常情形");

                let file_layer = tracing_subscriber::fmt::Layer::default()
                    .with_writer(file)
                    .with_ansi(false)
                    .with_timer(MillisTime)
                    .compact();

                let subscriber = tracing_subscriber::Registry::default()
                    .with(env_filter)
                    .with(file_layer.with_filter(filter));
                subscriber.init();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing::Level as TracingLevel;

    /// 日志宏前置预判的三条契约：按子系统级别过滤、运行期改级别即时生效、
    /// `OXIDE_LOG` 形式的级别串即时生效。
    ///
    /// 三条断言写在同一枚测试里：级别状态是进程级全局（`OnceLock` 里的过滤器
    /// 与进程环境变量），拆成多枚测试在同一进程内会互相改状态。
    #[test]
    fn is_enabled_gates_by_subsystem_level_and_follows_updates() {
        init(&LogConfig::default());

        // 初始全关：任何级别的事件都不放行。
        for id in [SubsystemId::Vm, SubsystemId::Ic, SubsystemId::Kernel, SubsystemId::Builtins] {
            assert!(!is_enabled(id, &TracingLevel::ERROR), "{id:?} 初始应为关闭");
        }

        // 按子系统级别过滤：只放开 Vm 到 WARN，INFO 与 TRACE 被挡，其它子系统不受影响。
        set_level(SubsystemId::Vm, Level::Warn);
        assert!(is_enabled(SubsystemId::Vm, &TracingLevel::ERROR));
        assert!(is_enabled(SubsystemId::Vm, &TracingLevel::WARN));
        assert!(!is_enabled(SubsystemId::Vm, &TracingLevel::INFO));
        assert!(!is_enabled(SubsystemId::Vm, &TracingLevel::TRACE));
        assert!(!is_enabled(SubsystemId::Ic, &TracingLevel::ERROR));

        // 运行期把同一子系统降到 ERROR：WARN 立刻不再放行，判读不需要重建 subscriber。
        set_level(SubsystemId::Vm, Level::Error);
        assert!(is_enabled(SubsystemId::Vm, &TracingLevel::ERROR));
        assert!(!is_enabled(SubsystemId::Vm, &TracingLevel::WARN));

        // `OXIDE_LOG` 级别串走同一条 set_level 路径：逐子系统写法与 `oxide=<level>`
        // 快捷写法都立即生效，未提到的子系统不被顺带放开。
        std::env::set_var("OXIDE_LOG", "oxide::builtins=debug");
        crate::subsystem::apply_env_levels();
        assert!(is_enabled(SubsystemId::Builtins, &TracingLevel::DEBUG));
        assert!(!is_enabled(SubsystemId::Builtins, &TracingLevel::TRACE));
        assert!(!is_enabled(SubsystemId::Kernel, &TracingLevel::ERROR));
        std::env::set_var("OXIDE_LOG", "oxide=info");
        crate::subsystem::apply_env_levels();
        assert!(is_enabled(SubsystemId::Kernel, &TracingLevel::INFO));
        assert!(!is_enabled(SubsystemId::Vm, &TracingLevel::DEBUG));
        std::env::remove_var("OXIDE_LOG");
    }
}
