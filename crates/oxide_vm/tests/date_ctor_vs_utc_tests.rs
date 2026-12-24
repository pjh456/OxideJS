//! Date 构造器与 Date.UTC 对拍语料：同一组入参分别走两条时间组装路径，
//! 比对结果关系。
//!
//! 两条路径：Date.UTC 走规范形态 make_day + make_time + make_date_ms；
//! Date 构造器走自研 make_local_timestamp。期望关系：local - utc 等于本地
//! 偏移的相反数（local - utc == -offset）。不满足即为分歧。
//!
//! 矩阵覆盖：常规年份、跨夏令时切换（空档与歧义）、负毫秒、超范围年份
//! （±100000 与 ±1e10）、非整数入参、月/日溢出、TimeClip 包络边界。

// 本独立目标不用 to_str 与 EvalResult，共享模块的未用导出按目标豁免。
#[allow(dead_code, unused_imports)]
#[path = "support/mod.rs"]
mod support;

fn eval_num(source: &str) -> f64 {
    let mut vm = support::new_vm();
    let result = match support::run(&mut vm, source) {
        Ok(value) => value,
        Err(e) => {
            let (kind, rest) = e.message.split_once(": ").unwrap_or(("", e.message.as_str()));
            match kind {
                "parse error" => panic!("parse: {}", e.debug),
                "compile error" => panic!("compile: {rest}"),
                _ => panic!("run: {rest}"),
            }
        }
    };
    result.as_double()
}

/// 同一组入参走两条路，返回 (utc, local)。
fn compare(y: &str, m: &str, d: &str, h: &str, min: &str, sec: &str, ms: &str) -> (f64, f64) {
    let utc = eval_num(&format!("Date.UTC({y}, {m}, {d}, {h}, {min}, {sec}, {ms})"));
    let local = eval_num(&format!("new Date({y}, {m}, {d}, {h}, {min}, {sec}, {ms}).getTime()"));
    (utc, local)
}

/// 本地偏移（毫秒）：getTimezoneOffset 返回分钟（西为正），取负。
fn local_offset_ms(local: f64) -> f64 {
    -eval_num(&format!("new Date({local}).getTimezoneOffset() * 60000"))
}

/// 断言两条路一致：local - utc 等于 -offset（本地偏移的相反数）。
fn assert_consistent(y: &str, m: &str, d: &str, h: &str, min: &str, sec: &str, ms: &str) {
    let (utc, local) = compare(y, m, d, h, min, sec, ms);
    assert!(utc.is_finite() && local.is_finite(), "both paths must be finite");
    let offset = local_offset_ms(local);
    assert!(
        (local - utc + offset).abs() < 1e-9,
        "local - utc = {}, expected -offset = {}",
        local - utc,
        -offset
    );
}

/// 断言两条路都 NaN。
fn assert_both_nan(y: &str, m: &str, d: &str, h: &str, min: &str, sec: &str, ms: &str) {
    let (utc, local) = compare(y, m, d, h, min, sec, ms);
    assert!(utc.is_nan() && local.is_nan(), "both paths must be NaN");
}

/// 设置 TZ 为 America/New_York（有夏令时：EST UTC-5，EDT UTC-4）。
fn set_tz_ny() {
    std::env::set_var("TZ", "America/New_York");
}

/// 常规年份：2024-06-15 10:30:45.123，年中时刻，无进位，无夏令时边界。
/// 两条路应一致：local - utc = -offset（EDT，-4h）。
#[test]
fn normal_year() {
    set_tz_ny();
    assert_consistent("2024", "5", "15", "10", "30", "45", "123");
}

/// 夏令时歧义：2024-11-03 01:30 出现两次（EDT 然后 EST）。
/// 两条路都取最早（EDT）。local - utc = -offset（EDT，-4h）。
#[test]
fn dst_fall_ambiguity() {
    set_tz_ny();
    assert_consistent("2024", "10", "2", "1", "30", "0", "0");
}

/// 夏令时空档：2024-03-10 02:30 EST 不存在（时钟从 02:00 EST 跳到 03:00 EDT）。
/// 构造器把空档时刻映射到转换前时刻，local - utc 等于 -offset，两条路一致。
#[test]
fn dst_spring_gap() {
    set_tz_ny();
    assert_consistent("2024", "2", "9", "2", "30", "0", "0");
}

/// 夏令时空档边界：2024-03-10 02:00，第一个不存在的分钟。
/// 构造器映射到转换前时刻，local - utc 等于 -offset，两条路一致。
#[test]
fn dst_spring_gap_exact_transition() {
    set_tz_ny();
    assert_consistent("2024", "2", "9", "2", "0", "0", "0");
}

/// 负毫秒：ms = -500，两条路同样截断。
#[test]
fn negative_millisecond() {
    set_tz_ny();
    assert_consistent("2024", "5", "15", "10", "30", "45", "-500");
}

/// 负毫秒进位：ms = -1000，从秒借位。两条路线性化一致。
#[test]
fn negative_millisecond_rollover() {
    set_tz_ny();
    assert_consistent("2024", "5", "15", "10", "30", "45", "-1000");
}

/// 超范围年份 +100000：在 TimeClip 包络内（±8.64e15 ms ≈ ±2.4e8 年）。
#[test]
fn year_100000() {
    set_tz_ny();
    assert_consistent("100000", "0", "1", "0", "0", "0", "0");
}

/// 超范围年份 -100000：负年，proleptic Gregorian 用 div_euclid。
#[test]
fn year_neg_100000() {
    set_tz_ny();
    assert_consistent("-100000", "0", "1", "0", "0", "0", "0");
}

/// 远溢出 +1e10：naive_ms ≈ 3.15e20 > 8.64e15，两条路都 NaN。
#[test]
fn year_1e10() {
    set_tz_ny();
    assert_both_nan("1e10", "0", "1", "0", "0", "0", "0");
}

/// 远溢出 -1e10：两条路都 NaN。
#[test]
fn year_neg_1e10() {
    set_tz_ny();
    assert_both_nan("-1e10", "0", "1", "0", "0", "0", "0");
}

/// 非整数年：y = 2024.7 截断为 2024。
#[test]
fn non_integer_year() {
    set_tz_ny();
    assert_consistent("2024.7", "5", "15", "10", "30", "45", "123");
}

/// 非整数月：m = 1.9 截断为 1（二月）。
#[test]
fn non_integer_month() {
    set_tz_ny();
    assert_consistent("2024", "1.9", "15", "0", "0", "0", "0");
}

/// 非整数日：d = 15.5 截断为 15。
#[test]
fn non_integer_day() {
    set_tz_ny();
    assert_consistent("2024", "5", "15.5", "0", "0", "0", "0");
}

/// 非整数毫秒：ms = 123.456 截断为 123。
#[test]
fn non_integer_millisecond() {
    set_tz_ny();
    assert_consistent("2024", "5", "15", "10", "30", "45", "123.456");
}

/// 月溢出：m = 12 → 2025 年 1 月。
#[test]
fn month_rollover() {
    set_tz_ny();
    assert_consistent("2024", "12", "1", "0", "0", "0", "0");
}

/// 负月：m = -1 → 2023 年 12 月。
#[test]
fn negative_month() {
    set_tz_ny();
    assert_consistent("2024", "-1", "1", "0", "0", "0", "0");
}

/// 日溢出：d = 32 → 2024 年 7 月 1 日（六月有 30 天）。
#[test]
fn day_rollover() {
    set_tz_ny();
    assert_consistent("2024", "5", "32", "0", "0", "0", "0");
}

/// 年 0..99 映射：y = 99 → 1999（MakeFullYear）。
#[test]
fn year_0_99_mapping() {
    set_tz_ny();
    assert_consistent("99", "0", "1", "0", "0", "0", "0");
}

/// TimeClip 包络边界：275760 年 1 月 1 日 = 8.6399778816e15 ms，有效。
#[test]
fn time_clip_boundary() {
    set_tz_ny();
    assert_consistent("275760", "0", "1", "0", "0", "0", "0");
}

/// TimeClip 包络边界外一天：275761 年 1 月 1 日 = 8.6400094176e15 ms，NaN。
#[test]
fn time_clip_boundary_plus_one_day() {
    set_tz_ny();
    assert_both_nan("275761", "0", "1", "0", "0", "0", "0");
}

/// 负侧 TimeClip 包络边界：-271820 年 1 月 1 日 = -8.6399778816e15 ms，有效。
#[test]
fn time_clip_boundary_negative() {
    set_tz_ny();
    assert_consistent("-271820", "0", "1", "0", "0", "0", "0");
}

/// 负侧 TimeClip 包络边界外：-271821 年 1 月 1 日 = -8.6400094176e15 ms，NaN。
#[test]
fn time_clip_boundary_negative_plus_one_day() {
    set_tz_ny();
    assert_both_nan("-271821", "0", "1", "0", "0", "0", "0");
}
