//! 日志级别过滤契约验证：级别槽是进程级全局状态（`OnceLock` 里的过滤器与进程
//! 环境变量），放在独立测试二进制里与库内其它测试隔离，文件内顺序执行两枚用例。

use std::sync::Once;

use oxide_log::{init, is_enabled, set_level, Level, LogConfig, Output, SubsystemId, SUBSYSTEM_COUNT};
use tracing::Level as TracingLevel;

static INIT_ONCE: Once = Once::new();

/// 初始化全局日志 subscriber。幂等：本文件内多枚用例共享同一个 subscriber，
/// 各用例自行复位所需级别，不依赖初始化时的级别。
fn ensure_init() {
    INIT_ONCE.call_once(|| {
        init(&LogConfig {
            output: Output::Stderr,
            levels: [Level::Off; SUBSYSTEM_COUNT],
        });
    });
}

/// 按子系统级别过滤的既有契约：子系统设为 `Off` 时它的事件不产出，其它子系统
/// 不受牵连。未打补丁的基线同样满足本契约——日志宏补丁只是把同一份级别槽的
/// 判读从订阅者层前移到事件构造之前，判读标准没有改变。
#[test]
fn off_subsystem_drops_events_while_other_subsystems_keep_their_level() {
    ensure_init();

    // 只放开 Builtins 到 DEBUG，其余子系统保持初始的 Off。
    set_level(SubsystemId::Builtins, Level::Debug);

    // Off 子系统连 ERROR 都不产出；被放开的子系统按级别产出，级别越高放行越多。
    for id in [SubsystemId::Vm, SubsystemId::Ic, SubsystemId::Kernel] {
        assert!(!is_enabled(id, &TracingLevel::ERROR), "{id:?} 应为关闭");
    }
    assert!(is_enabled(SubsystemId::Builtins, &TracingLevel::ERROR));
    assert!(is_enabled(SubsystemId::Builtins, &TracingLevel::DEBUG));
    assert!(!is_enabled(SubsystemId::Builtins, &TracingLevel::TRACE), "TRACE 高于 DEBUG 级别不产出");

    // 复位 Builtins 到 Off，恢复初始状态供下一枚用例使用。
    set_level(SubsystemId::Builtins, Level::Off);
}

/// 运行期级别调整的即时生效契约：`set_level` 与 `OXIDE_LOG` 覆盖都直接写同一份
/// 级别槽，改级别后下一条事件立即按新级别产出或丢弃，无需重建 subscriber。
/// `OXIDE_LOG` 的生效路径是 `apply_env_levels` 解析后走同一条 `set_level` 写入。
#[test]
fn set_level_and_env_override_take_effect_immediately() {
    ensure_init();

    // 初始 Off：任何级别的事件都不产出。
    assert!(!is_enabled(SubsystemId::Vm, &TracingLevel::TRACE));

    // 运行期把 Vm 提到 TRACE：WARN 事件立即产出，无需重新初始化。
    set_level(SubsystemId::Vm, Level::Warn);
    assert!(is_enabled(SubsystemId::Vm, &TracingLevel::WARN));

    // 运行期降回 Off：同一子系统的事件立即恢复丢弃。
    set_level(SubsystemId::Vm, Level::Off);
    assert!(!is_enabled(SubsystemId::Vm, &TracingLevel::WARN));

    // `OXIDE_LOG=oxide::builtins=debug` 的覆盖立即生效，且不牵连其它子系统。
    std::env::set_var("OXIDE_LOG", "oxide::builtins=debug");
    oxide_log::subsystem::apply_env_levels();
    assert!(is_enabled(SubsystemId::Builtins, &TracingLevel::DEBUG));
    assert!(!is_enabled(SubsystemId::Builtins, &TracingLevel::TRACE));
    assert!(!is_enabled(SubsystemId::Kernel, &TracingLevel::ERROR));

    // `OXIDE_LOG=oxide=info` 快捷写法批量放开全部子系统，INFO 立即产出。
    std::env::set_var("OXIDE_LOG", "oxide=info");
    oxide_log::subsystem::apply_env_levels();
    assert!(is_enabled(SubsystemId::Kernel, &TracingLevel::INFO));
    assert!(is_enabled(SubsystemId::Ic, &TracingLevel::INFO));
    assert!(!is_enabled(SubsystemId::Kernel, &TracingLevel::DEBUG), "INFO 级别不产出 DEBUG");

    // 复位全部子系统到 Off，避免环境变量残留影响其它测试。
    std::env::remove_var("OXIDE_LOG");
    for id in [SubsystemId::Vm, SubsystemId::Ic, SubsystemId::Kernel, SubsystemId::Builtins] {
        set_level(id, Level::Off);
    }
}
