//! 子系统标识与日志级别解析。
//!
//! 引擎日志按子系统划分（VM / IC / Kernel / Builtins），各子系统可独立设置
//! 级别。`parse_level` 把字符串解析为 [`Level`]；`apply_env_levels` 读取
//! `OXIDE_LOG` 环境变量并按 `oxide=<level>` 形式的指令批量覆盖级别。

use crate::level::Level;

/// 引擎子系统标识。
///
/// `repr(usize)` 的值同时用作 [`SubsystemFilter`](crate::SubsystemFilter)
/// 内部原子级别数组的下标，故枚举顺序不可随意调整。
#[repr(usize)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubsystemId {
    /// 虚拟机执行循环（字节码解释器）。
    Vm = 0,
    /// 内联缓存（inline cache）相关路径。
    Ic = 1,
    /// 内核：对象模型、GC、运行时服务。
    Kernel = 2,
    /// 内置对象与内置函数实现。
    Builtins = 3,
}

/// 子系统总数，即 [`SubsystemId`] 变体个数，也是 `SubsystemFilter` 级别数组长度。
pub const SUBSYSTEM_COUNT: usize = 4;

/// 比较字节前缀（`const` 语境下 `str::starts_with` 不可用，逐字节比对自己实现）。
const fn has_prefix(hay: &str, needle: &str) -> bool {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if h.len() < n.len() {
        return false;
    }
    let mut i = 0;
    while i < n.len() {
        if h[i] != n[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// 逐字节比较两个字符串是否完全相同（`const` 语境下 `str` 不可比较）。
const fn is_same(text: &str, other: &str) -> bool {
    text.len() == other.len() && has_prefix(text, other)
}

/// 由日志 target 推导子系统标识（编译期可求值版本）。
///
/// 与订阅者层过滤器 `SubsystemFilter` 的 target 判读同语义：`oxide::` 后的
/// 首段决定子系统，未知 target 归 Kernel。
/// 日志宏用它把 target 字面量折成常量 id，使关闭日志时的级别预判不必在
/// 每次事件上做字符串匹配。
pub const fn subsystem_of(target: &str) -> SubsystemId {
    if is_same(target, "oxide::vm") {
        SubsystemId::Vm
    } else if is_same(target, "oxide::ic") {
        SubsystemId::Ic
    } else if is_same(target, "oxide::kernel") {
        SubsystemId::Kernel
    } else if is_same(target, "oxide::builtins") {
        SubsystemId::Builtins
    } else if has_prefix(target, "oxide::vm::") {
        SubsystemId::Vm
    } else if has_prefix(target, "oxide::ic::") {
        SubsystemId::Ic
    } else if has_prefix(target, "oxide::kernel::") {
        SubsystemId::Kernel
    } else if has_prefix(target, "oxide::builtins::") {
        SubsystemId::Builtins
    } else {
        SubsystemId::Kernel
    }
}

/// 把级别字符串解析为 [`Level`]，大小写不敏感。
///
/// 接受 `off` / `error` / `warn` / `info` / `debug` / `trace`，未知字符串返回
/// `None`。
pub fn parse_level(s: &str) -> Option<Level> {
    if s.eq_ignore_ascii_case("off") {
        Some(Level::Off)
    } else if s.eq_ignore_ascii_case("error") {
        Some(Level::Error)
    } else if s.eq_ignore_ascii_case("warn") {
        Some(Level::Warn)
    } else if s.eq_ignore_ascii_case("info") {
        Some(Level::Info)
    } else if s.eq_ignore_ascii_case("debug") {
        Some(Level::Debug)
    } else if s.eq_ignore_ascii_case("trace") {
        Some(Level::Trace)
    } else {
        None
    }
}

/// 从环境变量 `OXIDE_LOG` 应用启动时级别覆盖。
///
/// 指令格式为逗号分隔的 `target=level` 列表，如 `oxide::vm=debug,oxide::ic=info`；
/// `oxide=<level>` 为所有子系统的快捷写法。无效指令被静默跳过，
/// 若环境变量缺失则直接返回。
pub fn apply_env_levels() {
    let Ok(spec) = std::env::var("OXIDE_LOG") else {
        return;
    };
    for directive in spec.split(',') {
        let Some((target, level_str)) = directive.split_once('=') else {
            continue;
        };
        let Some(level) = parse_level(level_str.trim()) else {
            continue;
        };
        match target.trim() {
            "oxide" => {
                crate::set_level(SubsystemId::Vm, level);
                crate::set_level(SubsystemId::Ic, level);
                crate::set_level(SubsystemId::Kernel, level);
                crate::set_level(SubsystemId::Builtins, level);
            }
            "oxide::vm" => crate::set_level(SubsystemId::Vm, level),
            "oxide::ic" => crate::set_level(SubsystemId::Ic, level),
            "oxide::kernel" => crate::set_level(SubsystemId::Kernel, level),
            "oxide::builtins" => crate::set_level(SubsystemId::Builtins, level),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsystem_of_maps_engine_targets_to_subsystems() {
        assert_eq!(subsystem_of("oxide::vm"), SubsystemId::Vm);
        assert_eq!(subsystem_of("oxide::ic"), SubsystemId::Ic);
        assert_eq!(subsystem_of("oxide::kernel"), SubsystemId::Kernel);
        assert_eq!(subsystem_of("oxide::builtins"), SubsystemId::Builtins);
    }

    #[test]
    fn subsystem_of_maps_nested_targets_to_owner_subsystem() {
        assert_eq!(subsystem_of("oxide::vm::gc"), SubsystemId::Vm);
        assert_eq!(subsystem_of("oxide::ic::probe"), SubsystemId::Ic);
        assert_eq!(subsystem_of("oxide::builtins::json"), SubsystemId::Builtins);
    }

    #[test]
    fn subsystem_of_falls_back_to_kernel_for_unknown_targets() {
        // 未带 oxide:: 前缀、以及 oxide:: 下未知首段（如 test262 runner）均归 Kernel。
        assert_eq!(subsystem_of("regress::match"), SubsystemId::Kernel);
        assert_eq!(subsystem_of("oxide::test262"), SubsystemId::Kernel);
        assert_eq!(subsystem_of("oxide::vmx"), SubsystemId::Kernel);
        assert_eq!(subsystem_of(""), SubsystemId::Kernel);
    }

    #[test]
    fn subsystem_of_is_evaluable_at_compile_time() {
        // 日志宏依赖本映射可在 const 语境求值：const 初始化成功即该前提成立。
        const ID: SubsystemId = subsystem_of("oxide::vm");
        assert_eq!(ID, SubsystemId::Vm);
    }
}
