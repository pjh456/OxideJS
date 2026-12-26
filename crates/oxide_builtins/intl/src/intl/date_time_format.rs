//! Intl.DateTimeFormat 实现面：构造器选项解析与校验、`format` / `formatRange` /
//! `formatToParts` / `formatRangeToParts` / `resolvedOptions`。
//!
//! 实例的解析后选项存于命名键（普通 JS 对象），品牌判定走类型标签。格式化由
//! ICU4X datetime 承担：解析后选项折算成 UTS35 语义骨架，`DateTimeFieldBag` 把
//! 骨架转成动态字段集，格式化器走 `DateTimeFormatter`；区间格式化走
//! `DateRangeFormatter`（CLDR 区间模式）。时区偏移由 temporal 的 tzdb 数据提供。

use icu::calendar::cal::Iso;
use icu::datetime::{
    fieldbag::DateTimeFieldBag,
    fieldsets::{enums::CompositeDateTimeFieldSet, YMD},
    input::{UtcOffset, ZonedDateTime},
    DateTimeFormatter, DateTimeFormatterPreferences,
};
use writeable::{PartsWrite, Writeable};

use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_runtime_api::{to_boolean, to_number_full, to_object, to_string_full, NativeResult, ProtoKind, VmHost};
use oxide_types::object::{JsObject, PropAttributes};
use oxide_types::value::JsValue;

use super::data;
use super::native::{engine_error, make_array_from_list};
use super::number_format::{
    get_option, get_option_enum, new_plain_object, parse_locale, receiver, resolve_locales, set_prop, unwrap_intl,
};
use oxide_builtins_temporal::temporal::time_zone::zone_offset_seconds;

/// 解析后的 DateTimeFormat 选项（构造期决议，存于实例命名键的 JS 对象）。
#[derive(Clone)]
struct ResolvedDtf {
    locale: String,
    calendar: String,
    numbering_system: String,
    time_zone: String,
    hour_cycle: Option<String>,
    date_style: Option<String>,
    time_style: Option<String>,
    weekday: Option<String>,
    era: Option<String>,
    year: Option<String>,
    month: Option<String>,
    day: Option<String>,
    day_period: Option<String>,
    hour: Option<String>,
    minute: Option<String>,
    second: Option<String>,
    fractional_second_digits: Option<u8>,
    time_zone_name: Option<String>,
    skeleton: String,
}

/// `Intl.DateTimeFormat(locales, options)` 构造器：解析并校验选项，决议解析后
/// 选项存入实例命名键，置 DateTimeFormat 类型标签。
pub fn date_time_format_constructor<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    // 先定实例：选项解析触发嵌套 native 调用会清零构造标记，pick 须先行。
    let (ptr, ret) = match super::native::intl_ctor_pick(vm, args, ProtoKind::DateTimeFormatProto, true) {
        Ok(pair) => pair,
        Err(e) => return NativeResult::Err(e),
    };
    let resolved = match parse_dtf_options(vm, args) {
        Ok(r) => r,
        Err(e) => return NativeResult::Err(e),
    };
    let opts_obj = store_resolved(vm, &resolved);
    let obj = unsafe { &mut *ptr };
    obj.type_tag = JsObject::OBJ_TYPE_DATE_TIME_FORMAT;
    let si = vm.perm_intern("\0dtfr");
    vm.set_or_create_prop_value(obj, si, opts_obj);
    let sk = vm.perm_intern("\0dtfs");
    let v = vm.new_string_owned(resolved.skeleton.clone());
    vm.set_or_create_prop_value(obj, sk, v);
    NativeResult::Ok(ret)
}

/// 解析并校验构造选项，返回决议后的选项（纯决议，不触碰实例）。
fn parse_dtf_options<H: VmHost>(vm: &mut H, args: &[u8]) -> Result<ResolvedDtf, JsValue> {
    let locales = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    let options_arg = if args.len() < 3 { JsValue::undefined() } else { vm.reg(args[2]) };
    let options = if options_arg.is_undefined() {
        JsValue::undefined()
    } else {
        to_object(options_arg, vm).map_err(|e| engine_error(vm, &e))?
    };

    // 选项读取序：localeMatcher、ca/nu/hc/hour12（ResolveOptions 面）、timeZone、
    // Table 16 各分量、formatMatcher、dateStyle、timeStyle。
    let _locale_matcher = get_option_enum(vm, options, "localeMatcher", &["best fit", "lookup"], "best fit")?;
    let ca_opt = get_option(vm, options, "calendar")?;
    let nu_opt = get_option(vm, options, "numberingSystem")?;
    let hour12_opt = get_option(vm, options, "hour12")?;
    let hc_opt = get_option(vm, options, "hourCycle")?;
    let hour12 = if hour12_opt.is_undefined() { None } else { Some(to_boolean(hour12_opt)) };
    let hour_cycle_opt = if hc_opt.is_undefined() {
        None
    } else {
        Some(get_option_enum(vm, options, "hourCycle", &["h11", "h12", "h23", "h24"], "h23")?)
    };

    let locales_list = resolve_locales(vm, locales, options)?;
    let locale = locales_list[0].clone();

    let locale_ca = locale_ext_value(&locale, "ca");
    let locale_nu = super::number_format::locale_nu_extension(&locale);
    let calendar = if !ca_opt.is_undefined() {
        let c = to_string_full(ca_opt, vm).map_err(|e| engine_error(vm, &e))?;
        c.to_ascii_lowercase()
    } else if !locale_ca.is_empty() {
        locale_ca
    } else {
        "gregory".to_string()
    };
    if !is_uli_calendar(&calendar) {
        return Err(oxide_runtime_api::error::create_range_error(vm, "invalid calendar"));
    }
    let numbering_system = if !nu_opt.is_undefined() {
        let ns = to_string_full(nu_opt, vm).map_err(|e| engine_error(vm, &e))?;
        ns.to_ascii_lowercase()
    } else if !locale_nu.is_empty() {
        locale_nu
    } else {
        "latn".to_string()
    };

    // hourCycle 决议：hour12 优先，其次 hourCycle 选项，再次 locale -u-hc-，最后 locale 默认。
    let hour_cycle = match (hour12, hour_cycle_opt) {
        (Some(true), _) => {
            let hc = if locale_language(&locale) == "ja" { "h11" } else { "h12" };
            Some(hc.to_string())
        }
        (Some(false), _) => Some("h23".to_string()),
        (None, Some(hc)) => Some(hc),
        (None, None) => {
            let ext = locale_ext_value(&locale, "hc");
            if !ext.is_empty() {
                Some(ext)
            } else {
                Some(default_hour_cycle(&locale).to_string())
            }
        }
    };

    // timeZone：偏移串归一 ±HH:MM；IANA 区名解规范名（大小写不敏感），UTC 特判。
    let tz_opt = get_option(vm, options, "timeZone")?;
    let time_zone = if tz_opt.is_undefined() {
        "UTC".to_string()
    } else {
        let tz = to_string_full(tz_opt, vm).map_err(|e| engine_error(vm, &e))?;
        resolve_time_zone(vm, &tz)?
    };

    // Table 16 各分量（读取序即表序）。
    let weekday = get_option_enum(vm, options, "weekday", &["narrow", "short", "long"], "")?;
    let era = get_option_enum(vm, options, "era", &["narrow", "short", "long"], "")?;
    let year = get_option_enum(vm, options, "year", &["2-digit", "numeric"], "")?;
    let month = get_option_enum(vm, options, "month", &["2-digit", "numeric", "narrow", "short", "long"], "")?;
    let day = get_option_enum(vm, options, "day", &["2-digit", "numeric"], "")?;
    let day_period = get_option_enum(vm, options, "dayPeriod", &["narrow", "short", "long"], "")?;
    let hour = get_option_enum(vm, options, "hour", &["2-digit", "numeric"], "")?;
    let minute = get_option_enum(vm, options, "minute", &["2-digit", "numeric"], "")?;
    let second = get_option_enum(vm, options, "second", &["2-digit", "numeric"], "")?;
    let tz_name = get_option_enum(
        vm,
        options,
        "timeZoneName",
        &["short", "long", "shortOffset", "longOffset", "shortGeneric", "longGeneric"],
        "",
    )?;
    let frac_opt = get_option(vm, options, "fractionalSecondDigits")?;
    let fractional_second_digits = if frac_opt.is_undefined() {
        None
    } else {
        let n = to_number_full(frac_opt, vm).map_err(|e| engine_error(vm, &e))?;
        if !n.is_finite() || n.fract() != 0.0 || !(1.0..=3.0).contains(&n) {
            return Err(oxide_runtime_api::error::create_range_error(vm, "fractionalSecondDigits out of range"));
        }
        Some(n as u8)
    };
    let _format_matcher = get_option_enum(vm, options, "formatMatcher", &["basic", "best fit"], "best fit")?;
    let date_style = get_option_enum(vm, options, "dateStyle", &["full", "long", "medium", "short"], "")?;
    let time_style = get_option_enum(vm, options, "timeStyle", &["full", "long", "medium", "short"], "")?;

    let has_explicit = |o: &str| !o.is_empty();
    let date_style = if date_style.is_empty() { None } else { Some(date_style) };
    let time_style = if time_style.is_empty() { None } else { Some(time_style) };
    let any_explicit = [
        has_explicit(&weekday),
        has_explicit(&era),
        has_explicit(&year),
        has_explicit(&month),
        has_explicit(&day),
        has_explicit(&day_period),
        has_explicit(&hour),
        has_explicit(&minute),
        has_explicit(&second),
        has_explicit(&tz_name),
        fractional_second_digits.is_some(),
    ]
    .iter()
    .any(|b| *b);

    let (date_style, time_style, skeleton, fields) = if date_style.is_some() || time_style.is_some() {
        if any_explicit {
            return Err(oxide_runtime_api::error::create_type_error(
                vm,
                "dateStyle/timeStyle conflict with components",
            ));
        }
        let skel = style_skeleton(date_style.as_deref(), time_style.as_deref(), hour_cycle.as_deref());
        let fields = style_fields(date_style.as_deref(), time_style.as_deref(), hour_cycle.as_deref());
        (date_style, time_style, skel, fields)
    } else {
        // 无样式：构造器 required=any、defaults=date；全空时补 numeric 年月日。
        let mut f = fields_from_options(
            &OptionStrings {
                weekday: &weekday,
                era: &era,
                year: &year,
                month: &month,
                day: &day,
                day_period: &day_period,
                hour: &hour,
                minute: &minute,
                second: &second,
                tz_name: &tz_name,
            },
            fractional_second_digits,
        );
        if f.weekday.is_none()
            && f.era.is_none()
            && f.year.is_none()
            && f.month.is_none()
            && f.day.is_none()
            && f.day_period.is_none()
            && f.hour.is_none()
            && f.minute.is_none()
            && f.second.is_none()
            && f.fractional_second_digits.is_none()
            && f.time_zone_name.is_none()
        {
            f.year = Some("numeric".to_string());
            f.month = Some("numeric".to_string());
            f.day = Some("numeric".to_string());
        }
        let skel = skeleton_from_fields(&f, hour_cycle.as_deref());
        (date_style, time_style, skel, f)
    };

    let weekday = fields.weekday;
    let era = fields.era;
    let year = fields.year;
    let month = fields.month;
    let day = fields.day;
    let day_period = fields.day_period;
    let hour = fields.hour;
    let minute = fields.minute;
    let second = fields.second;
    let fractional_second_digits = fields.fractional_second_digits;
    let time_zone_name = fields.time_zone_name;

    let resolved = ResolvedDtf {
        locale,
        calendar,
        numbering_system,
        time_zone,
        hour_cycle,
        date_style,
        time_style,
        weekday,
        era,
        year,
        month,
        day,
        day_period,
        hour,
        minute,
        second,
        fractional_second_digits,
        time_zone_name,
        skeleton,
    };
    Ok(resolved)
}

/// 样式映射的字段集（DateTimeStyleFormat 的固定 CLDR 折算）。
struct StyleFields {
    weekday: Option<String>,
    era: Option<String>,
    year: Option<String>,
    month: Option<String>,
    day: Option<String>,
    day_period: Option<String>,
    hour: Option<String>,
    minute: Option<String>,
    second: Option<String>,
    fractional_second_digits: Option<u8>,
    time_zone_name: Option<String>,
}

fn style_fields(date_style: Option<&str>, time_style: Option<&str>, hc: Option<&str>) -> StyleFields {
    let mut f = StyleFields {
        weekday: None,
        era: None,
        year: None,
        month: None,
        day: None,
        day_period: None,
        hour: None,
        minute: None,
        second: None,
        fractional_second_digits: None,
        time_zone_name: None,
    };
    let s = |x: &str| Some(x.to_string());
    if let Some(ds) = date_style {
        match ds {
            "full" => {
                f.era = s("short");
                f.year = s("numeric");
                f.month = s("long");
                f.day = s("numeric");
                f.weekday = s("long");
            }
            "long" => {
                f.year = s("numeric");
                f.month = s("long");
                f.day = s("numeric");
            }
            "medium" => {
                f.year = s("numeric");
                f.month = s("short");
                f.day = s("numeric");
            }
            _ => {
                f.year = s("2-digit");
                f.month = s("numeric");
                f.day = s("numeric");
            }
        }
    }
    if let Some(ts) = time_style {
        if ts == "full" {
            f.fractional_second_digits = Some(3);
        }
        f.hour = s("numeric");
        f.minute = s("numeric");
        f.second = s("numeric");
        let _ = hc;
    }
    f
}

fn style_skeleton(date_style: Option<&str>, time_style: Option<&str>, hc: Option<&str>) -> String {
    let f = style_fields(date_style, time_style, hc);
    skeleton_from_fields(&f, hc)
}

/// 无样式选项的字段集。
struct OptionStrings<'a> {
    weekday: &'a str,
    era: &'a str,
    year: &'a str,
    month: &'a str,
    day: &'a str,
    day_period: &'a str,
    hour: &'a str,
    minute: &'a str,
    second: &'a str,
    tz_name: &'a str,
}

fn fields_from_options(o: &OptionStrings, frac: Option<u8>) -> StyleFields {
    let s = |x: &str| if x.is_empty() { None } else { Some(x.to_string()) };
    StyleFields {
        weekday: s(o.weekday),
        era: s(o.era),
        year: s(o.year),
        month: s(o.month),
        day: s(o.day),
        day_period: s(o.day_period),
        hour: s(o.hour),
        minute: s(o.minute),
        second: s(o.second),
        fractional_second_digits: frac,
        time_zone_name: s(o.tz_name),
    }
}

/// 字段集折算 UTS35 语义骨架（ICU4X fieldbag 解析）。
fn skeleton_from_fields(f: &StyleFields, hc: Option<&str>) -> String {
    let mut skel = String::new();
    let h12 = matches!(hc, Some("h11") | Some("h12"));
    if let Some(e) = &f.era {
        skel.push_str(match e.as_str() {
            "narrow" => "GGGGG",
            "long" => "GGGG",
            _ => "G",
        });
    }
    if let Some(y) = &f.year {
        skel.push_str(if y == "2-digit" { "yy" } else { "y" });
    }
    if let Some(m) = &f.month {
        skel.push_str(match m.as_str() {
            "2-digit" => "MM",
            "narrow" => "MMMMM",
            "short" => "MMM",
            "long" => "MMMM",
            _ => "M",
        });
    }
    if let Some(d) = &f.day {
        skel.push_str(if d == "2-digit" { "dd" } else { "d" });
    }
    if let Some(w) = &f.weekday {
        skel.push_str(match w.as_str() {
            "narrow" => "EEEEE",
            "long" => "EEEE",
            _ => "E",
        });
    }
    if let Some(dp) = &f.day_period {
        skel.push_str(match dp.as_str() {
            "narrow" => "BBBBB",
            "long" => "BBBB",
            _ => "B",
        });
    }
    if let Some(h) = &f.hour {
        let two = h == "2-digit";
        skel.push_str(match (h12, two) {
            (true, true) => "hh",
            (true, false) => "h",
            (false, true) => "HH",
            (false, false) => "H",
        });
    }
    if let Some(m) = &f.minute {
        skel.push_str(if m == "2-digit" { "mm" } else { "m" });
    }
    if let Some(s) = &f.second {
        skel.push_str(if s == "2-digit" { "ss" } else { "s" });
    }
    if let Some(n) = f.fractional_second_digits {
        skel.push_str(&"S".repeat(n as usize));
    }
    if let Some(z) = &f.time_zone_name {
        skel.push_str(match z.as_str() {
            "long" => "zzzz",
            "longOffset" => "OOOO",
            "shortOffset" => "O",
            "longGeneric" => "vvvv",
            "shortGeneric" => "v",
            _ => "z",
        });
    }
    if skel.is_empty() {
        skel.push('y');
    }
    skel
}

/// locale 语言子标签（小写）。
fn locale_language(locale: &str) -> String {
    locale.split('-').next().unwrap_or("").to_ascii_lowercase()
}

/// locale 的 `-u-<key>-` 扩展值（小写），无则空串。
fn locale_ext_value(locale: &str, key: &str) -> String {
    let Some((_, ext)) = locale.split_once("-u-") else {
        return String::new();
    };
    let mut parts = ext.split('-');
    while let Some(p) = parts.next() {
        if p.eq_ignore_ascii_case(key) {
            if let Some(v) = parts.next() {
                return v.to_ascii_lowercase();
            }
        }
    }
    String::new()
}

/// locale 默认小时周期（CLDR 默认折算的简表）。
fn default_hour_cycle(locale: &str) -> &'static str {
    match locale_language(locale).as_str() {
        "ja" => "h11",
        "en" | "ar" | "hi" | "zh" | "ko" => "h12",
        _ => "h23",
    }
}

/// timeZone 选项解析：偏移串归一 ±HH:MM；UTC 特判；IANA 区名解规范名。
fn resolve_time_zone<H: VmHost>(vm: &mut H, tz: &str) -> Result<String, JsValue> {
    let trimmed = tz.trim();
    if trimmed.eq_ignore_ascii_case("UTC") {
        return Ok("UTC".to_string());
    }
    if let Some(off) = parse_offset_string(trimmed) {
        return Ok(format_offset_zone(off));
    }
    if let Some(name) = oxide_builtins_temporal::temporal::time_zone::tz_canonical_name_ci(trimmed) {
        return Ok(name.to_string());
    }
    Err(oxide_runtime_api::error::create_range_error(vm, "invalid time zone"))
}

/// 偏移串按 ECMA-402 UTCOffset 文法解析为秒：±HH、±HHMM、±HH:MM、±HH:MM:SS。
/// 小时 00-23，分秒 00-59，字段均为两位十进制；其余形态返 None。
fn parse_offset_string(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.is_empty() || !matches!(b[0], b'+' | b'-') {
        return None;
    }
    let sign = if b[0] == b'-' { -1 } else { 1 };
    let d = &b[1..];
    let (hour, minute, second) = match d.len() {
        2 => (offset_pair(d[0], d[1])?, 0, 0),
        4 => (offset_pair(d[0], d[1])?, offset_pair(d[2], d[3])?, 0),
        5 if d[2] == b':' => (offset_pair(d[0], d[1])?, offset_pair(d[3], d[4])?, 0),
        8 if d[2] == b':' && d[5] == b':' => {
            (offset_pair(d[0], d[1])?, offset_pair(d[3], d[4])?, offset_pair(d[6], d[7])?)
        }
        _ => return None,
    };
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some(sign * (hour * 3600 + minute * 60 + second))
}

/// 两个 ASCII 十进制位折算为 0-99；任一非数字返 None。
fn offset_pair(a: u8, b: u8) -> Option<i64> {
    if !a.is_ascii_digit() || !b.is_ascii_digit() {
        return None;
    }
    Some((a - b'0') as i64 * 10 + (b - b'0') as i64)
}

/// calendar 按 Unicode Locale Identifier 类型校验：至多两个子标签，每个 3-8 位
/// ASCII 字母数字，以 `-` 连接。不满足返 false（构造期抛 RangeError）。
fn is_uli_calendar(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.is_empty() || parts.len() > 2 {
        return false;
    }
    parts
        .iter()
        .all(|p| (3..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// 偏移秒格式化为 ±HH:MM。
fn format_offset_zone(off: i64) -> String {
    let sign = if off < 0 { '-' } else { '+' };
    let a = off.unsigned_abs();
    format!("{sign}{:02}:{:02}", a / 3600, (a % 3600) / 60)
}

/// 把解析后选项写入普通 JS 对象（实例命名键载荷 / resolvedOptions 同源）。
fn store_resolved<H: VmHost>(vm: &mut H, r: &ResolvedDtf) -> JsValue {
    let obj = new_plain_object(vm);
    let sv = |vm: &mut H, s: &str| vm.new_string(s);
    {
        let v = vm.new_string_owned(r.locale.clone());
        set_prop(vm, obj, "locale", v);
    }
    {
        let v = sv(vm, &r.calendar);
        set_prop(vm, obj, "calendar", v);
    }
    {
        let v = vm.new_string_owned(r.numbering_system.clone());
        set_prop(vm, obj, "numberingSystem", v);
    }
    {
        let v = vm.new_string_owned(r.time_zone.clone());
        set_prop(vm, obj, "timeZone", v);
    }
    // hourCycle / hour12：仅当格式含小时时暴露（构造期已决定 hour_cycle）。
    if r.hour.is_some() {
        if let Some(hc) = &r.hour_cycle {
            let v = vm.new_string_owned(hc.clone());
            set_prop(vm, obj, "hourCycle", v);
            let v = JsValue::bool(hc == "h11" || hc == "h12");
            set_prop(vm, obj, "hour12", v);
        }
    }
    if let Some(ds) = &r.date_style {
        let v = vm.new_string_owned(ds.clone());
        set_prop(vm, obj, "dateStyle", v);
    }
    if let Some(ts) = &r.time_style {
        let v = vm.new_string_owned(ts.clone());
        set_prop(vm, obj, "timeStyle", v);
    }
    // 分量：仅当两样式均无时暴露（规范 Table 15）。
    if r.date_style.is_none() && r.time_style.is_none() {
        let opt_str = |vm: &mut H, key: &str, o: &Option<String>| {
            if let Some(s) = o {
                let v = vm.new_string_owned(s.clone());
                set_prop(vm, obj, key, v);
            }
        };
        opt_str(vm, "weekday", &r.weekday);
        opt_str(vm, "era", &r.era);
        opt_str(vm, "year", &r.year);
        opt_str(vm, "month", &r.month);
        opt_str(vm, "day", &r.day);
        opt_str(vm, "dayPeriod", &r.day_period);
        opt_str(vm, "hour", &r.hour);
        opt_str(vm, "minute", &r.minute);
        opt_str(vm, "second", &r.second);
        opt_str(vm, "timeZoneName", &r.time_zone_name);
        if let Some(n) = r.fractional_second_digits {
            set_prop(vm, obj, "fractionalSecondDigits", JsValue::float(f64::from(n)));
        }
    }
    obj
}

/// 从实例命名键读回解析后选项。
fn read_resolved<H: VmHost>(vm: &mut H, dtf: JsValue) -> ResolvedDtf {
    let ptr = dtf.as_js_object_ptr();
    let obj = unsafe { &*ptr };
    let si = vm.perm_intern("\0dtfr");
    let stored = vm.resolve_property(obj, si).unwrap_or(JsValue::undefined());
    let sptr = stored.as_js_object_ptr();
    let so = unsafe { &*sptr };
    let sk = vm.perm_intern("\0dtfs");
    let skeleton = vm
        .lookup_str(vm.resolve_property(obj, sk).unwrap_or(JsValue::undefined()))
        .unwrap_or_default();
    let get = |key: &str| -> JsValue {
        let si = vm.perm_intern(key);
        vm.resolve_property(so, si).unwrap_or(JsValue::undefined())
    };
    let str_of = |key: &str| vm.lookup_str(get(key)).unwrap_or_default();
    let opt = |key: &str| {
        let v = get(key);
        if v.is_undefined() {
            None
        } else {
            Some(str_of(key))
        }
    };
    let frac = get("fractionalSecondDigits");
    ResolvedDtf {
        locale: str_of("locale"),
        calendar: str_of("calendar"),
        numbering_system: str_of("numberingSystem"),
        time_zone: str_of("timeZone"),
        hour_cycle: opt("hourCycle"),
        date_style: opt("dateStyle"),
        time_style: opt("timeStyle"),
        weekday: opt("weekday"),
        era: opt("era"),
        year: opt("year"),
        month: opt("month"),
        day: opt("day"),
        day_period: opt("dayPeriod"),
        hour: opt("hour"),
        minute: opt("minute"),
        second: opt("second"),
        fractional_second_digits: if frac.is_undefined() {
            None
        } else {
            let n = if frac.is_int() { i64::from(frac.as_int()) } else { frac.as_double() as i64 };
            Some(n as u8)
        },
        time_zone_name: opt("timeZoneName"),
        skeleton,
    }
}

/// `get Intl.DateTimeFormat.prototype.format`：返回绑定到当前实例的格式化函数。
pub fn date_time_format_format_getter<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let dtf = match unwrap_intl(
        vm,
        this_val,
        JsObject::OBJ_TYPE_DATE_TIME_FORMAT,
        ProtoKind::DateTimeFormatProto,
        "format",
    ) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(e),
    };
    let function_proto = JsValue::from_js_object(vm.builtin_proto(ProtoKind::FunctionProto));
    let mut func = JsObject::new_empty(EMPTY_SHAPE_ID, function_proto);
    func.set_function(true);
    // SAFETY: date_time_format_bound_format 是合法 NativeFn 函数项。
    func.set_native_fn(Some(unsafe {
        oxide_types::object::NativeFnPtr::from_raw(date_time_format_bound_format::<H> as *const ())
    }));
    func.set_native_arg_count(1);
    let boxed: Box<JsValue> = Box::new(dtf);
    func.set_native_data(Box::into_raw(boxed) as *mut u8);
    let func = vm.alloc_object(func);
    let fo = unsafe { &mut *func };
    let len_si = vm.perm_intern("length");
    let _ = vm.define_data_property(fo, len_si, JsValue::int(1), PropAttributes::new(false, false, true));
    let name_si = vm.perm_intern("name");
    {
        let v = vm.new_string("");
        let _ = vm.define_data_property(fo, name_si, v, PropAttributes::new(false, false, true));
    }
    NativeResult::Ok(JsValue::from_js_object(func))
}

/// 绑定格式化函数：从 callee（reg 254）的 native_data 盒取回实例，格式化第一个实参。
pub fn date_time_format_bound_format<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let callee = vm.reg(254);
    let dtf = match callee.as_js_object_ptr() {
        ptr if ptr.is_null() => JsValue::undefined(),
        ptr => {
            let obj = unsafe { &*ptr };
            let data = obj.native_data();
            if data.is_null() {
                JsValue::undefined()
            } else {
                unsafe { *(data as *const JsValue) }
            }
        }
    };
    let value = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    let ms = match to_epoch_ms(vm, value) {
        Ok(ms) => ms,
        Err(e) => return NativeResult::Err(e),
    };
    let r = read_resolved(vm, dtf);
    let s = format_dtf(&r, ms);
    NativeResult::Ok(vm.new_string_owned(s))
}

/// ToNumber → TimeClip → 整数毫秒；NaN 抛 RangeError。
fn to_epoch_ms<H: VmHost>(vm: &mut H, value: JsValue) -> Result<i64, JsValue> {
    let x = to_number_full(value, vm).map_err(|e| engine_error(vm, &e))?;
    if x.is_nan() || x.abs() > 8.64e15 {
        return Err(oxide_runtime_api::error::create_range_error(vm, "invalid time value"));
    }
    Ok(x as i64)
}

/// 时区在 `ms` 时刻的 UTC 偏移秒。
fn zone_offset_secs(time_zone: &str, ms: i64) -> i64 {
    zone_offset_seconds(time_zone, ms.div_euclid(1000)).unwrap_or(0)
}

/// 构造 icu_time ZonedDateTime。
fn to_zdt(time_zone: &str, ms: i64) -> ZonedDateTime<Iso, UtcOffset> {
    let off = zone_offset_secs(time_zone, ms);
    let offset = UtcOffset::try_from_seconds(off as i32).unwrap_or_default();
    ZonedDateTime::from_epoch_milliseconds_and_utc_offset(ms, offset)
}

/// ICU4X 格式化器偏好：locale 串带 -u-ca/-nu/-hc。
fn dtf_prefs(r: &ResolvedDtf) -> DateTimeFormatterPreferences {
    let mut l = super::number_format::strip_ext_key(&r.locale, "ca");
    l = super::number_format::strip_ext_key(&l, "nu");
    l = super::number_format::strip_ext_key(&l, "hc");
    let mut ext: Vec<String> = Vec::new();
    ext.push(format!("ca-{}", r.calendar));
    if let Some(hc) = &r.hour_cycle {
        // ICU4X 的 HourCycle 只认 h11/h12/h23/c12/c24，没有 h24；h24 映射到 c24
        // （ICU4X 内按 24 小时 H23 渲染）。直接传 hc-h24 会让整个 -u- 扩展解析
        // 失败，回退 locale 默认小时周期。
        let icu_hc = if hc == "h24" { "c24" } else { hc.as_str() };
        ext.push(format!("hc-{icu_hc}"));
    }
    ext.push(format!("nu-{}", r.numbering_system));
    let s = format!("{l}-u-{}", ext.join("-"));
    let loc = parse_locale(&s);
    DateTimeFormatterPreferences::from(&loc)
}

/// 字段集折算：剥除时区字段（timeZoneName 由本模块手工补 part），转动态日期时间字段集。
fn dtf_field_set(skeleton: &str) -> CompositeDateTimeFieldSet {
    let skel: String = skeleton.chars().filter(|c| !matches!(c, 'z' | 'O' | 'v')).collect();
    let skel = if skel.is_empty() { "y".to_string() } else { skel };
    let cfset = DateTimeFieldBag::from_skeleton(&skel).to_composite_field_set();
    CompositeDateTimeFieldSet::try_from_composite_field_set(cfset).unwrap_or(CompositeDateTimeFieldSet::Date(
        icu::datetime::fieldsets::enums::DateFieldSet::YMD(YMD::medium()),
    ))
}

/// timeZoneName part：由时区与样式折算。IANA 区的 short/shortGeneric 用 CLDR
/// metazone 简称（按 ms 时刻偏移判别标准时与夏令时），偏移区保留 GMT 形式。
fn zone_name_part(time_zone: &str, style: &str, ms: i64) -> String {
    let off = zone_offset_secs(time_zone, ms);
    let sign = if off < 0 { '-' } else { '+' };
    let a = off.unsigned_abs();
    let hh = a / 3600;
    let mm = (a % 3600) / 60;
    let is_offset_zone = time_zone.starts_with('+') || time_zone.starts_with('-');
    match style {
        "shortOffset" => format!("GMT{sign}{hh:02}"),
        "longOffset" => format!("GMT{sign}{hh:02}:{mm:02}"),
        "short" | "shortGeneric" => {
            if is_offset_zone {
                format!("GMT{sign}{hh:02}")
            } else if let Some(name) = metazone_short_en(time_zone, off) {
                name
            } else {
                time_zone.rsplit('/').next().unwrap_or(time_zone).to_string()
            }
        }
        _ => {
            if is_offset_zone {
                format!("GMT{sign}{hh:02}:{mm:02}")
            } else {
                time_zone.to_string()
            }
        }
    }
}

/// CLDR metazone 简称（en）：(IANA 区, 标准名, 夏令名, 标准时偏移秒)。无夏令时的区
/// 夏令名与标准名相同。偏移等于标准偏移取标准名，否则取夏令名。
const METAZONE_EN: &[(&str, &str, &str, i64)] = &[
    ("America/New_York", "EST", "EDT", -18000),
    ("America/Toronto", "EST", "EDT", -18000),
    ("America/Chicago", "CST", "CDT", -21600),
    ("America/Denver", "MST", "MDT", -25200),
    ("America/Phoenix", "MST", "MST", -25200),
    ("America/Los_Angeles", "PST", "PDT", -28800),
    ("America/Vancouver", "PST", "PDT", -28800),
    ("America/Anchorage", "AKST", "AKDT", -32400),
    ("America/Halifax", "AST", "ADT", -14400),
    ("America/Sao_Paulo", "BRT", "BRT", -10800),
    ("Europe/London", "GMT", "BST", 0),
    ("Europe/Dublin", "GMT", "IST", 0),
    ("Europe/Paris", "CET", "CEST", 3600),
    ("Europe/Berlin", "CET", "CEST", 3600),
    ("Europe/Prague", "CET", "CEST", 3600),
    ("Europe/Bratislava", "CET", "CEST", 3600),
    ("Europe/Madrid", "CET", "CEST", 3600),
    ("Europe/Rome", "CET", "CEST", 3600),
    ("Europe/Amsterdam", "CET", "CEST", 3600),
    ("Europe/Vienna", "CET", "CEST", 3600),
    ("Europe/Zurich", "CET", "CEST", 3600),
    ("Europe/Stockholm", "CET", "CEST", 3600),
    ("Europe/Oslo", "CET", "CEST", 3600),
    ("Europe/Copenhagen", "CET", "CEST", 3600),
    ("Europe/Budapest", "CET", "CEST", 3600),
    ("Europe/Warsaw", "CET", "CEST", 3600),
    ("Europe/Athens", "EET", "EEST", 7200),
    ("Europe/Helsinki", "EET", "EEST", 7200),
    ("Europe/Kyiv", "EET", "EEST", 7200),
    ("Europe/Moscow", "MSK", "MSK", 10800),
    ("Europe/Istanbul", "TRT", "TRT", 10800),
    ("Asia/Istanbul", "TRT", "TRT", 10800),
    ("Asia/Tokyo", "JST", "JST", 32400),
    ("Asia/Seoul", "KST", "KST", 32400),
    ("Asia/Shanghai", "CST", "CST", 28800),
    ("Asia/Hong_Kong", "CST", "CST", 28800),
    ("Asia/Singapore", "SGT", "SGT", 28800),
    ("Asia/Kolkata", "IST", "IST", 19800),
    ("Asia/Karachi", "PKT", "PKT", 18000),
    ("Asia/Dubai", "GST", "GST", 14400),
    ("Asia/Jerusalem", "IST", "IDT", 7200),
    ("Asia/Tehran", "IRST", "IRDT", 12600),
    ("Australia/Sydney", "AEST", "AEDT", 36000),
    ("Australia/Brisbane", "AEST", "AEST", 36000),
    ("Australia/Perth", "AWST", "AWST", 28800),
    ("Australia/Adelaide", "ACST", "ACDT", 34200),
    ("Pacific/Auckland", "NZST", "NZDT", 43200),
    ("Pacific/Honolulu", "HST", "HST", -36000),
    ("Africa/Cairo", "EET", "EEST", 7200),
    ("Africa/Johannesburg", "SAST", "SAST", 7200),
];

/// 查 IANA 区在偏移 `off` 时刻的 en metazone 简称；区不在表内返 None。
fn metazone_short_en(time_zone: &str, off: i64) -> Option<String> {
    METAZONE_EN
        .iter()
        .find(|(z, _, _, _)| *z == time_zone)
        .map(
            |(_, std, dst, std_off)| {
                if off == *std_off {
                    (*std).to_string()
                } else {
                    (*dst).to_string()
                }
            },
        )
}

/// 单点格式化主流程。
fn format_dtf(r: &ResolvedDtf, ms: i64) -> String {
    let zdt = to_zdt(&r.time_zone, ms);
    let mut s = data::with_blob(|dp| {
        let fset = dtf_field_set(&r.skeleton);
        let prefs = dtf_prefs(r);
        match DateTimeFormatter::<CompositeDateTimeFieldSet>::try_new_unstable(&dp, prefs, fset) {
            Ok(f) => {
                let mut s = String::new();
                let _ = f.format(&zdt).write_to(&mut s);
                s
            }
            Err(_) => format!("{:?}", zdt),
        }
    });
    if let Some(style) = &r.time_zone_name {
        s.push(' ');
        s.push_str(&zone_name_part(&r.time_zone, style, ms));
    }
    s
}

/// `Intl.DateTimeFormat.prototype.formatToParts(date)`：分段数组。
pub fn date_time_format_format_to_parts<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let dtf = match receiver(
        vm,
        args,
        JsObject::OBJ_TYPE_DATE_TIME_FORMAT,
        ProtoKind::DateTimeFormatProto,
        "Intl.DateTimeFormat.prototype.formatToParts",
    ) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(e),
    };
    let value = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    let ms = match to_epoch_ms(vm, value) {
        Ok(ms) => ms,
        Err(e) => return NativeResult::Err(e),
    };
    let r = read_resolved(vm, dtf);
    let parts = format_dtf_parts(&r, ms);
    let items: Vec<JsValue> = parts
        .iter()
        .map(|(ty, val)| {
            let obj = new_plain_object(vm);
            {
                let v = vm.new_string(ty);
                set_prop(vm, obj, "type", v);
            }
            {
                let v = vm.new_string_owned(val.clone());
                set_prop(vm, obj, "value", v);
            }
            obj
        })
        .collect();
    NativeResult::Ok(make_array_from_list(vm, &items))
}

/// 分段渲染：ICU parts 经栈式收集器，part 值映射 ECMA 类型；
/// timeZoneName 无 tzdb 简称数据，按样式手工补 part。
fn format_dtf_parts(r: &ResolvedDtf, ms: i64) -> Vec<(&'static str, String)> {
    let zdt = to_zdt(&r.time_zone, ms);
    let mut parts = data::with_blob(|dp| {
        let fset = dtf_field_set(&r.skeleton);
        let prefs = dtf_prefs(r);
        match DateTimeFormatter::<CompositeDateTimeFieldSet>::try_new_unstable(&dp, prefs, fset) {
            Ok(f) => {
                let mut collector = PartCollector::default();
                let _ = f.format(&zdt).write_to_parts(&mut collector);
                collector.finish().into_iter().map(|(t, v)| (map_part_type(t), v)).collect()
            }
            Err(_) => vec![("literal", format!("{:?}", zdt))],
        }
    });
    if let Some(style) = &r.time_zone_name {
        parts.push(("timeZoneName", zone_name_part(&r.time_zone, style, ms)));
    }
    parts
}

/// ICU part 值映射 ECMA-402 part 类型。
fn map_part_type(t: &str) -> &'static str {
    match t {
        "year" => "year",
        "month" => "month",
        "day" => "day",
        "weekday" => "weekday",
        "era" => "era",
        "hour" => "hour",
        "minute" => "minute",
        "second" => "second",
        "dayPeriod" => "dayPeriod",
        "timeZoneName" => "timeZoneName",
        "relatedYear" => "relatedYear",
        "yearName" => "yearName",
        _ => "literal",
    }
}

/// `Intl.DateTimeFormat.prototype.formatRange(start, end)`：区间字符串。
pub fn date_time_format_format_range<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let dtf = match receiver(
        vm,
        args,
        JsObject::OBJ_TYPE_DATE_TIME_FORMAT,
        ProtoKind::DateTimeFormatProto,
        "Intl.DateTimeFormat.prototype.formatRange",
    ) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(e),
    };
    let start = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    let end = if args.len() < 3 { JsValue::undefined() } else { vm.reg(args[2]) };
    let ms1 = match to_epoch_ms(vm, start) {
        Ok(ms) => ms,
        Err(e) => return NativeResult::Err(e),
    };
    let ms2 = match to_epoch_ms(vm, end) {
        Ok(ms) => ms,
        Err(e) => return NativeResult::Err(e),
    };
    let r = read_resolved(vm, dtf);
    let s = format_dtf_range(&r, ms1, ms2);
    NativeResult::Ok(vm.new_string_owned(s))
}

/// 区间格式化主流程：两段单日格式化加连接号。区间 pattern 在借用 blob 上
/// 读未初始化月名，改用干净的双单日路径。
fn format_dtf_range(r: &ResolvedDtf, ms1: i64, ms2: i64) -> String {
    let mut s = format!("{} – {}", format_dtf(r, ms1), format_dtf(r, ms2));
    if let Some(style) = &r.time_zone_name {
        s.push(' ');
        s.push_str(&zone_name_part(&r.time_zone, style, ms1));
    }
    s
}

/// `Intl.DateTimeFormat.prototype.formatRangeToParts(start, end)`：分段数组（带 source）。
pub fn date_time_format_format_range_to_parts<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let dtf = match receiver(
        vm,
        args,
        JsObject::OBJ_TYPE_DATE_TIME_FORMAT,
        ProtoKind::DateTimeFormatProto,
        "Intl.DateTimeFormat.prototype.formatRangeToParts",
    ) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(e),
    };
    let start = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    let end = if args.len() < 3 { JsValue::undefined() } else { vm.reg(args[2]) };
    let ms1 = match to_epoch_ms(vm, start) {
        Ok(ms) => ms,
        Err(e) => return NativeResult::Err(e),
    };
    let ms2 = match to_epoch_ms(vm, end) {
        Ok(ms) => ms,
        Err(e) => return NativeResult::Err(e),
    };
    let r = read_resolved(vm, dtf);
    let parts = format_dtf_range_parts(&r, ms1, ms2);
    let items: Vec<JsValue> = parts
        .iter()
        .map(|(ty, val, src)| {
            let obj = new_plain_object(vm);
            {
                let v = vm.new_string(ty);
                set_prop(vm, obj, "type", v);
            }
            {
                let v = vm.new_string_owned(val.clone());
                set_prop(vm, obj, "value", v);
            }
            {
                let v = vm.new_string(src);
                set_prop(vm, obj, "source", v);
            }
            obj
        })
        .collect();
    NativeResult::Ok(make_array_from_list(vm, &items))
}

/// 区间分段渲染：RANGE_START/RANGE_END 帧定 source。
fn format_dtf_range_parts(r: &ResolvedDtf, ms1: i64, ms2: i64) -> Vec<(&'static str, String, &'static str)> {
    let a = format_dtf_parts(r, ms1);
    let b = format_dtf_parts(r, ms2);
    let mut parts: Vec<(&'static str, String, &'static str)> =
        a.into_iter().map(|(t, v)| (t, v, "startRange")).collect();
    parts.push(("literal", " – ".to_string(), "shared"));
    parts.extend(b.into_iter().map(|(t, v)| (t, v, "endRange")));
    if let Some(style) = &r.time_zone_name {
        parts.push(("timeZoneName", zone_name_part(&r.time_zone, style, ms1), "startRange"));
    }
    parts
}

/// `Intl.DateTimeFormat.prototype.resolvedOptions()`：解析后选项的普通对象副本。
pub fn date_time_format_resolved_options<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let dtf = match receiver(
        vm,
        args,
        JsObject::OBJ_TYPE_DATE_TIME_FORMAT,
        ProtoKind::DateTimeFormatProto,
        "Intl.DateTimeFormat.prototype.resolvedOptions",
    ) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(e),
    };
    let r = read_resolved(vm, dtf);
    let obj = store_resolved(vm, &r);
    NativeResult::Ok(obj)
}

/// writeable parts 收集器：栈式帧。数字字段经 decimal 的嵌套 with_part 写出，
/// 嵌套 part 合并进外层字段 part，保留字段类型；顶层分隔符用 write_str 在空栈
/// 时写入，累积到 lit，下一 part 开始前或收尾时落为 literal part，保证顺序。
#[derive(Default)]
struct PartCollector {
    parts: Vec<(&'static str, String)>,
    stack: Vec<(&'static str, String)>,
    lit: String,
}

impl std::fmt::Write for PartCollector {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        if let Some((_, buf)) = self.stack.last_mut() {
            buf.push_str(s);
        } else {
            self.lit.push_str(s);
        }
        Ok(())
    }
}

impl PartsWrite for PartCollector {
    type SubPartsWrite = PartCollector;
    fn with_part(
        &mut self, part: writeable::Part, mut f: impl FnMut(&mut Self::SubPartsWrite) -> std::fmt::Result,
    ) -> std::fmt::Result {
        if !self.lit.is_empty() {
            let lit = std::mem::take(&mut self.lit);
            self.parts.push(("literal", lit));
        }
        self.stack.push((part.value, String::new()));
        let r = f(self);
        if let Some((p, buf)) = self.stack.pop() {
            match self.stack.last_mut() {
                Some((_, parent)) => {
                    if !buf.is_empty() {
                        parent.push_str(&buf);
                    }
                }
                None => {
                    if !buf.is_empty() {
                        self.parts.push((p, buf));
                    }
                }
            }
        }
        r
    }
}

impl PartCollector {
    /// 收尾：把残留的顶层字面量落为 literal part，返回全部分段。
    fn finish(mut self) -> Vec<(&'static str, String)> {
        if !self.lit.is_empty() {
            self.parts.push(("literal", std::mem::take(&mut self.lit)));
        }
        self.parts
    }
}
