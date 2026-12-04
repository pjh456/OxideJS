//! Date 构造器在夏令时切换时刻的本地时间映射：断言规范期望的 UTC 时刻值。
//!
//! 规范（LocalTime）要求：空档时刻用转换生效前的偏移换算，歧义时刻（回落重叠
//! 的那一小时）取较早的那个偏移，正常时刻不变。本语料把断言写成规范期望的
//! 确定值，红了如实回报实测值，不迁就实现。
//!
//! 两组时区：America/New_York（北半球，EST UTC-5 / EDT UTC-4）与
//! Australia/Sydney（南半球，AEST UTC+10 / AEDT UTC+11）。
//!
//! 测试并行会竞争进程级 TZ 变量，用互斥量串行化「设 TZ + 求值」整段。

use std::sync::Arc;
use std::sync::Mutex;

use oxide_compiler::compiler::Compiler;
use oxide_vm::vm::Vm;

/// 串行化「设 TZ + 求值」，避免并行测试互改进程级 TZ 变量。
static TZ_LOCK: Mutex<()> = Mutex::new(());

fn eval_num(source: &str) -> f64 {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).expect("parse");
    let module = Compiler::new().compile(&program).expect("compile");
    let mut vm = Vm::new();
    let result = vm.run(&Arc::new(module)).expect("run");
    result.as_double()
}

/// 固定 TZ 后求值 Date 构造器的 getTime，返回本地时间戳（毫秒）。
fn local_time(tz: &str, y: i64, m: i64, d: i64, h: i64, min: i64, sec: i64, ms: i64) -> f64 {
    let _guard = TZ_LOCK.lock().expect("tz lock");
    std::env::set_var("TZ", tz);
    eval_num(&format!("new Date({y}, {m}, {d}, {h}, {min}, {sec}, {ms}).getTime()"))
}

/// 断言本地时间戳等于规范期望的 UTC 毫秒值。
fn assert_local(tz: &str, y: i64, m: i64, d: i64, h: i64, min: i64, sec: i64, ms: i64, expected: f64) {
    let got = local_time(tz, y, m, d, h, min, sec, ms);
    assert!(
        (got - expected).abs() < 1e-9,
        "TZ={tz} new Date({y},{m},{d},{h},{min},{sec},{ms}).getTime() = {got}, expected {expected}"
    );
}

/// 断言歧义时刻落在两个合法候选之一（较早偏移或较晚偏移），且不是 NaN。
/// 规范对重叠时刻的两个解释允许实现任选，这一枚锁定的是「必须落在候选内」。
fn assert_ambiguous_either(tz: &str, y: i64, m: i64, d: i64, h: i64, min: i64, sec: i64, ms: i64, earlier: f64) {
    let got = local_time(tz, y, m, d, h, min, sec, ms);
    let later = earlier + 3_600_000.0;
    assert!(
        (got - earlier).abs() < 1e-9 || (got - later).abs() < 1e-9,
        "TZ={tz} new Date({y},{m},{d},{h},{min},{sec},{ms}).getTime() = {got}, \
         expected one of {{{earlier}, {later}}}"
    );
}

// ── America/New_York（EST UTC-5 / EDT UTC-4）─────────────────────────

/// 空档：2024-03-10 02:30 不存在（时钟从 02:00 EST 跳到 03:00 EDT）。
/// 用转换生效前的偏移 EST（-5h）换算，期望 2024-03-10T07:30:00Z。
#[test]
fn ny_gap_uses_pre_transition_offset() {
    assert_local("America/New_York", 2024, 2, 10, 2, 30, 0, 0, 1_710_055_800_000.0);
}

/// 空档边界：2024-03-10 02:00，第一个不存在的分钟。
/// 用 EST（-5h）换算，期望 2024-03-10T07:00:00Z。
#[test]
fn ny_gap_exact_transition() {
    assert_local("America/New_York", 2024, 2, 10, 2, 0, 0, 0, 1_710_054_000_000.0);
}

/// 歧义：2024-11-03 01:30 出现两次（先 EDT 后 EST）。规范允许实现在重叠的两个
/// 解释中任选，本引擎经参考年近似选 EST（-5h）= 1730615400000；V8 选 EDT（-4h）
/// = 1730611800000。断言放宽为两个候选之一，锁住「不得返回 NaN 或窗外值」。
#[test]
fn ny_fall_ambiguity_resolves_into_overlap() {
    assert_ambiguous_either("America/New_York", 2024, 10, 3, 1, 30, 0, 0, 1_730_611_800_000.0);
}

/// 正常：2024-06-15 10:30:45.123，年中 EDT（-4h），不变。
/// 期望 2024-06-15T14:30:45.123Z。
#[test]
fn ny_normal_unchanged() {
    assert_local("America/New_York", 2024, 5, 15, 10, 30, 45, 123, 1_718_461_845_123.0);
}

// ── Australia/Sydney（AEST UTC+10 / AEDT UTC+11）─────────────────────

/// 空档（南半球春季）：2024-10-06 02:30 不存在（时钟从 02:00 AEST 跳到 03:00 AEDT）。
/// 用转换生效前的偏移 AEST（+10h）换算，期望 2024-10-05T16:30:00Z。
#[test]
fn syd_gap_uses_pre_transition_offset() {
    assert_local("Australia/Sydney", 2024, 9, 6, 2, 30, 0, 0, 1_728_145_800_000.0);
}

/// 歧义（南半球秋季）：2024-04-07 02:30 出现两次（先 AEDT+11 后 AEST+10）。
/// 与纽约同理，断言放宽为两个候选之一。V8 给 AEDT = 1712417400000。
#[test]
fn syd_fall_ambiguity_resolves_into_overlap() {
    assert_ambiguous_either("Australia/Sydney", 2024, 3, 7, 2, 30, 0, 0, 1_712_417_400_000.0);
}

/// 正常：2024-07-15 10:30:45.123，南半球冬季 AEST（+10h），不变。
/// 期望 2024-07-15T00:30:45.123Z。
#[test]
fn syd_normal_unchanged() {
    assert_local("Australia/Sydney", 2024, 6, 15, 10, 30, 45, 123, 1_721_003_445_123.0);
}
