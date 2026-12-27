use oxide_engine::Engine;
use oxide_kernel::kernel::KernelConfig;
use oxide_runtime_api::{same_value_zero, to_integer_or_infinity, to_length, to_string};
use oxide_types::value::JsValue;

fn eval_js(source: &str) -> String {
    let engine = Engine::new(KernelConfig::minimal());
    let value = engine.eval(source).expect("JS 执行应成功");
    to_string(value)
}

#[test]
fn format_range_long_cross_month() {
    let out = eval_js(
        "const f = new Intl.DateTimeFormat(\"en-US\", { dateStyle: \"long\" }); \
         f.formatRange(new Date(2026, 0, 30).getTime(), new Date(2026, 2, 2).getTime())",
    );
    assert!(out.contains("2026"), "区间应含年份：{out}");
    assert!(out.contains('–'), "区间应含连接号：{out}");
    assert!(!out.contains("M0"), "月名不应落到字段码兜底：{out}");
}

#[test]
fn format_range_to_parts_long_sources() {
    let out = eval_js(
        "const f = new Intl.DateTimeFormat(\"en-US\", { dateStyle: \"long\" }); \
         f.formatRangeToParts(new Date(2026, 0, 30).getTime(), new Date(2026, 2, 2).getTime()) \
          .map(p => p.source).join(\",\")",
    );
    assert!(out.contains("startRange"), "应含 startRange：{out}");
    assert!(out.ends_with("endRange"), "末段 source 应为 endRange：{out}");
}

#[test]
fn test_to_integer_or_infinity_nan() {
    assert_eq!(to_integer_or_infinity(JsValue::float(f64::NAN)), 0.0);
}

#[test]
fn test_to_integer_or_infinity_zero() {
    assert_eq!(to_integer_or_infinity(JsValue::float(0.0)), 0.0);
    assert_eq!(to_integer_or_infinity(JsValue::float(-0.0)), 0.0);
}

#[test]
fn test_to_integer_or_infinity_infinity() {
    assert_eq!(to_integer_or_infinity(JsValue::float(f64::INFINITY)), f64::INFINITY);
    assert_eq!(to_integer_or_infinity(JsValue::float(f64::NEG_INFINITY)), f64::NEG_INFINITY);
}

#[test]
fn test_to_integer_or_infinity_truncation() {
    assert_eq!(to_integer_or_infinity(JsValue::float(3.7)), 3.0);
    assert_eq!(to_integer_or_infinity(JsValue::float(-3.7)), -3.0);
}

#[test]
fn test_to_integer_or_infinity_int() {
    assert_eq!(to_integer_or_infinity(JsValue::int(42)), 42.0);
}

#[test]
fn test_to_length_nan() {
    assert_eq!(to_length(JsValue::float(f64::NAN)), 0);
}

#[test]
fn test_to_length_negative() {
    assert_eq!(to_length(JsValue::float(-1.0)), 0);
    assert_eq!(to_length(JsValue::int(-42)), 0);
}

#[test]
fn test_to_length_positive() {
    assert_eq!(to_length(JsValue::float(100.0)), 100);
    assert_eq!(to_length(JsValue::int(999)), 999);
}

#[test]
fn test_to_length_overflow_clamp() {
    assert_eq!(to_length(JsValue::float(1e100)), 9_007_199_254_740_991);
}

#[test]
fn test_same_value_zero_nan() {
    assert!(same_value_zero(JsValue::float(f64::NAN), JsValue::float(f64::NAN)));
}

#[test]
fn test_same_value_zero_positive_and_negative_zero() {
    assert!(same_value_zero(JsValue::float(0.0), JsValue::float(-0.0)));
    assert!(same_value_zero(JsValue::float(-0.0), JsValue::float(0.0)));
}

#[test]
fn test_same_value_zero_equal_numbers() {
    assert!(same_value_zero(JsValue::float(42.0), JsValue::float(42.0)));
    assert!(same_value_zero(JsValue::int(42), JsValue::int(42)));
    assert!(same_value_zero(JsValue::int(42), JsValue::float(42.0)));
}

#[test]
fn test_same_value_zero_different_numbers() {
    assert!(!same_value_zero(JsValue::float(1.0), JsValue::float(2.0)));
}

#[test]
fn test_same_value_zero_null_undefined() {
    assert!(same_value_zero(JsValue::null(), JsValue::null()));
    assert!(same_value_zero(JsValue::undefined(), JsValue::undefined()));
    assert!(!same_value_zero(JsValue::null(), JsValue::undefined()));
}

/// 偏移串按 UTCOffset 文法：两个 MinuteSecond 收，杂位数拒。
#[test]
fn dtf_time_zone_offset_grammar() {
    let ok = |tz: &str| {
        eval_js(&format!(
            "new Intl.DateTimeFormat(\"en\", {{timeZone:\"{tz}\"}}).resolvedOptions().timeZone"
        ))
    };
    assert_eq!(ok("+05:30:00"), "+05:30");
    assert_eq!(ok("+12:34:56"), "+12:34");
    assert_eq!(ok("+13"), "+13:00");
    assert_eq!(ok("-0530"), "-05:30");
    let range = |tz: &str| {
        eval_js(&format!(
            "(()=>{{try{{new Intl.DateTimeFormat(\"en\",{{timeZone:\"{tz}\"}});return \"NO\"}}catch(e){{return e instanceof RangeError?\"R\":\"O\"}}}})()"
        ))
    };
    for bad in ["+13234", "+135678", "+222700", "-170100", "+24", "+23:0", "-02:3200", "+3", "-10.50"] {
        assert_eq!(range(bad), "R", "{bad} 应 RangeError");
    }
}

/// calendar 按 ULI 校验：空串、短子标签、超长子标签、多子标签都拒。
#[test]
fn dtf_calendar_uli() {
    let range = |cal: &str| {
        eval_js(&format!(
            "(()=>{{try{{new Intl.DateTimeFormat(\"en\",{{calendar:\"{cal}\"}});return \"NO\"}}catch(e){{return e instanceof RangeError?\"R\":\"O\"}}}})()"
        ))
    };
    for bad in [
        "",
        "a",
        "ab",
        "abcdefghi",
        "abc-abcdefghi",
        "!invalid!",
        "-gregory-",
        "gregory-",
        "gregory--",
        "gregory-nu",
        "gregory-nu-",
        "gregory-nu-latn",
    ] {
        assert_eq!(range(bad), "R", "calendar {bad:?} 应 RangeError");
    }
    let ok = |cal: &str| {
        eval_js(&format!(
            "new Intl.DateTimeFormat(\"en\", {{calendar:\"{cal}\"}}).resolvedOptions().calendar"
        ))
    };
    assert_eq!(ok("gregory"), "gregory");
    assert_eq!(ok("buddhist"), "buddhist");
    assert_eq!(ok("iso8601"), "iso8601");
}

/// Intl timeZone 主标识（ECMA-402）：链接名保留原标识（大小写修正），不折到链接目标。
/// Europe/Bratislava、Australia/Canberra、Pacific/Truk、Etc/UCT、Etc/GMT0 均保留。
/// 只有 Temporal 面把 Europe/Bratislava 折 Prague。
#[test]
fn dtf_time_zone_preserves_link_names() {
    let tz = |z: &str| {
        eval_js(&format!(
            "new Intl.DateTimeFormat(\"en\", {{timeZone:\"{z}\"}}).resolvedOptions().timeZone"
        ))
    };
    assert_eq!(tz("Europe/Bratislava"), "Europe/Bratislava");
    assert_eq!(tz("Europe/Prague"), "Europe/Prague");
    assert_eq!(tz("Australia/Canberra"), "Australia/Canberra");
    assert_eq!(tz("Pacific/Truk"), "Pacific/Truk");
    assert_eq!(tz("Etc/UCT"), "Etc/UCT");
    assert_eq!(tz("Etc/GMT0"), "Etc/GMT0");
}

/// timeZoneName short 用 CLDR metazone 简称，按时刻偏移判别标准时与夏令时。
#[test]
fn dtf_time_zone_name_short_metazone() {
    let part = |tz: &str, jan: bool| {
        let month = if jan { 0 } else { 6 };
        eval_js(&format!(
            "new Intl.DateTimeFormat(\"en\",{{timeZone:\"{tz}\",timeZoneName:\"short\",year:\"numeric\",month:\"numeric\",day:\"numeric\"}}).formatToParts(new Date(Date.UTC(2026,{month},15))).find(p=>p.type===\"timeZoneName\").value"
        ))
    };
    assert_eq!(part("America/New_York", true), "EST");
    assert_eq!(part("America/New_York", false), "EDT");
    assert_eq!(part("Europe/London", true), "GMT");
    assert_eq!(part("Europe/London", false), "BST");
    assert_eq!(part("Asia/Tokyo", true), "JST");
    assert_eq!(part("Asia/Tokyo", false), "JST");
    // 偏移区保留 GMT 形式。
    let off = eval_js(
        "new Intl.DateTimeFormat(\"en\",{timeZone:\"+08:00\",timeZoneName:\"short\",year:\"numeric\",month:\"numeric\",day:\"numeric\"}).formatToParts(new Date(Date.UTC(2026,0,15))).find(p=>p.type===\"timeZoneName\").value",
    );
    assert_eq!(off, "GMT+08");
}
