//! Temporal.ZonedDateTime：ISO 字符串与 property bag 解析、构造、getter、
//! with/until/since、舍入、加减与格式化。

use chrono::{Datelike, NaiveDate};
use oxide_runtime_api::{to_number, to_string, NativeResult, ProtoKind, VmHost};
use oxide_types::object::JsObject;
use oxide_types::value::JsValue;

use super::common::native_try;
use super::common::{
    canonical_time_zone, civil_from_days, days_from_civil, days_in_month, ensure_zoned_date_time, fixed_offset_seconds,
    format_iso_year, format_offset_seconds_text, get_calendar_id, get_double_prop, get_instant_epoch_ns,
    initialize_temporal_receiver, is_ctor_call, local_to_epoch_ns, make_instant, make_zoned_date_time, parse_digits,
    parse_fractional_second_digits, parse_round_options, parse_temporal_string_impl, plain_date_time_object_parts,
    receiver_obj, reject_partial_object_with_calendar_or_time_zone, temporal_calendar_id, temporal_calendar_id_strict,
    temporal_option_number, temporal_option_string, temporal_option_value, temporal_overflow, temporal_string_strict,
    zoned_date_time_plain_parts, FractionalSecondDigitsInput, MAX_INSTANT_NS,
};
use super::difference::{
    add_days_iso, bubble_relative_duration, compare_iso_date, date_duration_sign, date_until_iso, difference_core,
    internal_duration_sign, nudge_to_calendar_unit, parse_difference_settings, round_instant_difference, DiffKind,
    DifferenceSettings, InternalDuration, IsoDateTime, RoundingSpec, DAY_NS, MAX_ISO_DAY, TIME_UNIT_NS,
};
use super::instant::{
    instant_rounding_mode, instant_string_without_annotations, parse_instant_string, primitive_to_bigint,
    round_instant_ns, InstantRoundingMode,
};
use super::time_zone::{
    named_zone_possible_epoch_ns, tz_gap_offsets, tz_gap_transition_epoch, tz_next_transition, tz_prev_transition,
    zone_offset_seconds,
};
use super::{
    days_in_month_iso, duration_like_values, duration_time_only_nanoseconds, is_leap_year_iso, make_duration,
    make_plain_date, make_plain_date_time, make_plain_time, plain_time_components, plain_time_components_signed,
    plain_time_like_ns, valid_iso_date, valid_plain_date_time_range,
};

/// `Temporal.ZonedDateTime` 构造器：保存纪元纳秒、固定偏移或 UTC 时区以及 ISO 日历。
pub fn zoned_date_time_constructor<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ctor_proto = vm.builtin_proto(ProtoKind::ZonedDateTimeProto);
    if !is_ctor_call(vm, args, ctor_proto) {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Class constructor Temporal.ZonedDateTime cannot be invoked without 'new'",
        ));
    }
    let epoch_raw = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    let epoch_ns = native_try!(primitive_to_bigint(vm, epoch_raw));
    if epoch_ns.unsigned_abs() > MAX_INSTANT_NS as u128 {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(
            vm,
            "ZonedDateTime outside supported range",
        ));
    }
    if args.len() < 3 || !vm.reg(args[2]).is_string() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "invalid time zone"));
    }
    let time_zone_input = to_string(vm.reg(args[2]));
    let Some(time_zone_id) = canonical_time_zone(&time_zone_input) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid time zone"));
    };
    let calendar = if args.len() >= 4 && !vm.reg(args[3]).is_undefined() {
        native_try!(temporal_calendar_id_strict(vm, vm.reg(args[3]))).unwrap_or_else(|| "iso8601".to_string())
    } else {
        "iso8601".to_string()
    };
    let epoch_value = vm.new_bigint(num_bigint::BigInt::from(epoch_ns));
    let time_zone_value = vm.new_string(&time_zone_id);
    let calendar_value = vm.new_string(&calendar);
    initialize_temporal_receiver(
        vm,
        args,
        JsObject::OBJ_TYPE_ZONED_DATE_TIME,
        [epoch_value, time_zone_value, calendar_value],
    )
}

/// `Temporal.ZonedDateTime.prototype.epochNanoseconds`：返回精确纪元纳秒。
pub fn zoned_date_time_epoch_nanoseconds<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    NativeResult::Ok(obj.get_prop_at(0))
}

/// `Temporal.ZonedDateTime.prototype.timeZoneId`：返回规范化时区标识符。
pub fn zoned_date_time_time_zone_id<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    NativeResult::Ok(obj.get_prop_at(1))
}

/// `Temporal.ZonedDateTime.prototype.calendarId`：读日历槽。
pub fn zoned_date_time_calendar_id<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    NativeResult::Ok(obj.get_prop_at(2))
}

/// 与 instant_string_without_annotations 同一次扫描并行提取末尾时区注解（不剥离）。
///
/// # 步骤
/// 1. 仿 instant_string_without_annotations 的注解扫描循环，跳过带 `=` 的 key 注解。
/// 2. 首个无 `=` 的注解按时间区形式校验（UTC 大小写 / ±HH / ±HH:MM / ±HHMM），命中即返回。
///
/// # 边界与前提
/// - 无时区注解或注解形式非法返回 None；critical（`!` 前缀）注解同样返回（带标记）。
/// - 不修改 instant_string_without_annotations 的返回；剥离与提取各自独立扫描。
/// - IANA 命名区（如 America/New_York）通过本函数校验，由调用方 canonical_time_zone 裁决。
pub(crate) fn extract_time_zone_annotation(input: &str) -> Option<(String, bool)> {
    let first_annotation = input.find('[')?;
    let mut rest = &input[first_annotation..];
    while !rest.is_empty() {
        let body_start = rest.strip_prefix('[')?;
        let close = body_start.find(']')?;
        let body = &body_start[..close];
        rest = &body_start[close + 1..];
        if body.is_empty() || (!rest.is_empty() && !rest.starts_with('[')) {
            return None;
        }
        let (critical, annotation) = match body.strip_prefix('!') {
            Some(value) => (true, value),
            None => (false, body),
        };

        // 带 `=` 的是 key 注解（u-ca 等），跳过继续扫描。
        if annotation.contains('=') {
            continue;
        }
        if !is_time_zone_annotation_value(annotation) {
            return None;
        }
        return Some((annotation.to_string(), critical));
    }
    None
}

/// 校验时区注解值：UTC/Z 大小写折叠、±HH / ±HH:MM / ±HHMM 数值偏移。
/// 非数值形式（IANA 命名区）原样放行，交由 canonical_time_zone 裁决。
fn is_time_zone_annotation_value(annotation: &str) -> bool {
    if annotation.eq_ignore_ascii_case("UTC") || annotation.eq_ignore_ascii_case("Z") {
        return true;
    }
    if !matches!(annotation.as_bytes().first(), Some(b'+' | b'-')) {
        return true;
    }
    let bytes = annotation.as_bytes();
    let hour_only = bytes.len() == 3 && bytes[1..3].iter().all(u8::is_ascii_digit);
    let hour_minute = bytes.len() == 6
        && bytes[3] == b':'
        && bytes[1..3].iter().all(u8::is_ascii_digit)
        && bytes[4..6].iter().all(u8::is_ascii_digit);
    let hour_minute_compact = bytes.len() == 5 && bytes[1..5].iter().all(u8::is_ascii_digit);
    if hour_only {
        return (bytes[1] - b'0') * 10 + bytes[2] - b'0' <= 23;
    }
    if hour_minute {
        let hour = (bytes[1] - b'0') * 10 + bytes[2] - b'0';
        let minute = (bytes[4] - b'0') * 10 + bytes[5] - b'0';
        return hour <= 23 && minute <= 59;
    }
    if hour_minute_compact {
        let hour = (bytes[1] - b'0') * 10 + bytes[2] - b'0';
        let minute = (bytes[3] - b'0') * 10 + bytes[4] - b'0';
        return hour <= 23 && minute <= 59;
    }
    false
}

/// 读 ZonedDateTime 的 options（disambiguation → offset 顺序），逐项 Get/转换/白名单校验。
///
/// # 步骤
/// 1. options 为 undefined 时返回默认（offset=default_offset，disambiguation=compatible）。
/// 2. 先 Get disambiguation 并立即转换 + 校验，再 Get offset 并立即转换 + 校验。
///
/// # 边界与前提
/// - default_offset 由调用方决定（from 用 reject，with 用 prefer）。
/// - options 为非对象原始值抛 TypeError；选项值不在白名单抛 RangeError。
fn zoned_date_time_options<H: VmHost>(
    vm: &mut H, args: &[u8], default_offset: &str,
) -> Result<(String, String), JsValue> {
    let options = if args.len() > 2 { vm.reg(args[2]) } else { JsValue::undefined() };
    if options.is_undefined() {
        return Ok((default_offset.to_string(), "compatible".to_string()));
    }
    if !options.is_object() {
        return Err(oxide_runtime_api::error::create_type_error(vm, "options must be an object"));
    }
    let ptr = options.as_js_object_ptr();
    if ptr.is_null() {
        return Err(oxide_runtime_api::error::create_type_error(vm, "options must be an object"));
    }
    let options_obj = unsafe { &*ptr };

    // 逐个选项处理：Get → ToString → 白名单，保证用户代码可观察的读序为
    // disambiguation 完整处理完后再处理 offset。
    let disambiguation_raw = temporal_option_value(vm, options_obj, options, "disambiguation")?;
    let disambiguation = if disambiguation_raw.is_undefined() {
        "compatible".to_string()
    } else {
        let value = temporal_option_string(vm, disambiguation_raw)?;
        if !matches!(value.as_str(), "compatible" | "earlier" | "later" | "reject") {
            return Err(oxide_runtime_api::error::create_range_error(vm, "invalid disambiguation"));
        }
        value
    };
    let offset_raw = temporal_option_value(vm, options_obj, options, "offset")?;
    let offset = if offset_raw.is_undefined() {
        default_offset.to_string()
    } else {
        let value = temporal_option_string(vm, offset_raw)?;
        if !matches!(value.as_str(), "prefer" | "use" | "ignore" | "reject") {
            return Err(oxide_runtime_api::error::create_range_error(vm, "invalid offset"));
        }
        value
    };
    Ok((offset, disambiguation))
}

/// 从剥注解后的 Instant 主体提取字符串内数值偏移秒数（±HH / ±HHMM / ±HH:MM / 亚秒形式）。
/// Z/z 结尾视为 0 秒；无偏移或偏移不可提取返回 None。
fn extract_string_offset_seconds(body: &str) -> Option<(i64, bool)> {
    let time_start = body.find(['T', 't', ' '])?;
    let time = &body[time_start + 1..];
    let offset_start = time
        .char_indices()
        .rev()
        .find_map(|(index, ch)| matches!(ch, '+' | '-').then_some(index))?;
    parse_any_offset_seconds(&time[offset_start..])
}

/// 解析数值偏移串（±HH / ±HHMM / ±HH:MM / ±HHMMSS / ±HH:MM:SS，可带小数秒）。
/// 返回 (秒数, 是否含秒分量)：秒分量在场即亚分钟精度，比较口径为精确一致。
pub(crate) fn parse_any_offset_seconds(value: &str) -> Option<(i64, bool)> {
    let bytes = value.as_bytes();
    let sign = match bytes.first() {
        Some(b'+') => 1_i64,
        Some(b'-') => -1_i64,
        _ => return None,
    };
    let mut cursor = 1usize;
    let hour = parse_digits(bytes, &mut cursor, 2)?;
    let colon_format = bytes.get(cursor) == Some(&b':');
    let minute = if colon_format {
        cursor += 1;
        parse_digits(bytes, &mut cursor, 2)?
    } else if matches!(bytes.get(cursor), Some(byte) if byte.is_ascii_digit()) {
        parse_digits(bytes, &mut cursor, 2)?
    } else {
        0
    };
    let (second, has_seconds) = if colon_format && bytes.get(cursor) == Some(&b':') {
        cursor += 1;
        (parse_digits(bytes, &mut cursor, 2)?, true)
    } else if !colon_format && matches!(bytes.get(cursor), Some(byte) if byte.is_ascii_digit()) {
        (parse_digits(bytes, &mut cursor, 2)?, true)
    } else {
        (0, false)
    };
    if matches!(bytes.get(cursor), Some(b'.' | b',')) {
        cursor += 1;
        while matches!(bytes.get(cursor), Some(byte) if byte.is_ascii_digit()) {
            cursor += 1;
        }
    }
    if cursor != bytes.len() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some(((hour * 3600 + minute * 60 + second) as i64 * sign, has_seconds))
}

/// 偏移舍入到分钟（half-expand：半值远离零），用于分钟精度比较口径。
/// 偏移量域 ±24h，unsigned_abs 无溢出面。
pub(crate) fn round_offset_to_minutes(seconds: i64) -> i64 {
    let sign = seconds.signum();
    let magnitude = seconds.unsigned_abs() + 30;
    (magnitude / 60 * 60) as i64 * sign
}

/// 输入偏移与 zone 偏移的一致性判定。
///
/// # 步骤
/// 1. 精确口径（输入含秒分量 / 对象支）：秒级相等。
/// 2. 分钟口径（字符串支默认）：zone 偏移舍入到分钟后与输入相等。
pub(crate) fn offset_matches(zone_offset_seconds: i64, input_offset_seconds: i64, match_exactly: bool) -> bool {
    if match_exactly {
        zone_offset_seconds == input_offset_seconds
    } else {
        round_offset_to_minutes(zone_offset_seconds) == input_offset_seconds
    }
}

/// 从 ZDT 对象 / ISO 字符串 / property bag 解析 (epoch_ns, time_zone_id, calendar_id) 三元组。
///
/// # 步骤
/// 1. ZDT 对象直拷三槽；字符串按 instant 解析 + 时区注解提取 + offset 选项决策。
/// 2. 其余对象按字段 bag 解析：timeZone 必填、offset 可选，冲突按 offset 选项处理。
/// 3. 非字符串原始值抛 TypeError。
///
/// # 边界与前提
/// - 字符串解析失败抛 RangeError；epoch 越 Instant 界抛 RangeError。
/// - offset_mode 为 prefer/use/ignore/reject；disambiguation 本批仅校验不参与算法。
fn zoned_date_time_like_epoch_ns<H: VmHost>(
    vm: &mut H, value: JsValue, offset_mode: &str, _disambiguation: &str,
) -> Result<(i128, String, String), JsValue> {
    if value.is_object() {
        let ptr = value.as_js_object_ptr();
        if !ptr.is_null() {
            let obj = unsafe { &*ptr };
            if obj.is_zoned_date_time_obj() {
                let epoch_ns = get_instant_epoch_ns(obj)
                    .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid ZonedDateTime"))?;
                let time_zone_id = to_string(obj.get_prop_at(1));
                let calendar_id = get_calendar_id(obj, 2);
                return Ok((epoch_ns, time_zone_id, calendar_id));
            }
            return zoned_date_time_bag_parts(vm, value, obj, offset_mode);
        }
    }
    if value.is_string() {
        return zoned_date_time_string_parts(vm, &to_string(value), offset_mode);
    }
    Err(oxide_runtime_api::error::create_type_error(vm, "cannot convert to ZonedDateTime"))
}

/// 字符串分支：instant 解析 + 时区注解提取，按 offset 选项决定最终 epoch。
///
/// # 步骤
/// 1. extract_time_zone_annotation 取注解 → canonical_time_zone 得时区 ID。
/// 2. 主体剥注解后按 Z / 数值偏移 / 无偏移分路：Z 定 exact time，有偏移经 parse_instant_string
///    反推墙钟，无偏移直接解析墙钟。
/// 3. 时区偏移按候选 epoch（墙钟按 UTC 解释）单次查找。
/// 4. 按 offset 选项 use/ignore/prefer/reject 决策 epoch：偏移串含秒分量走精确一致，
///    分钟精度走 zone 偏移舍入到分钟后一致；并做 Instant 范围校验。
///
/// # 边界与前提
/// - 字符串缺时区注解或注解无法规范化抛 RangeError；主体非法抛 RangeError。
/// - Z 时区标识使 offsetBehaviour 为 exact：字符串偏移被忽略，epoch 恒为墙钟时刻。
pub(crate) fn zoned_date_time_string_parts<H: VmHost>(
    vm: &mut H, input: &str, offset_mode: &str,
) -> Result<(i128, String, String), JsValue> {
    let Some((tz_annotation, _critical)) = extract_time_zone_annotation(input) else {
        return Err(oxide_runtime_api::error::create_range_error(vm, "invalid time zone"));
    };
    let time_zone_id = canonical_time_zone(&tz_annotation)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid time zone"))?;
    let Some(body) = instant_string_without_annotations(input) else {
        return Err(oxide_runtime_api::error::create_range_error(vm, "invalid ISO 8601 date-time"));
    };
    let has_utc_designator = body.ends_with(['Z', 'z']);
    let string_offset_seconds = if has_utc_designator {
        Some((0, false))
    } else {
        extract_string_offset_seconds(body)
    };

    // 有偏移/Z 时经 parse_instant_string 得 epoch 并反推墙钟；否则直接解析墙钟。
    const DAY_NS: i128 = 86_400_000_000_000;
    let (epoch_from_string, wall_parts) = if let Some((offset, _has_sub_minute)) = string_offset_seconds {
        let epoch_ns = parse_instant_string(input)
            .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid ISO 8601 date-time"))?;
        let wall_ns = epoch_ns + i128::from(offset) * 1_000_000_000;
        let days = wall_ns.div_euclid(DAY_NS);
        let (year, month, day) = civil_from_days(days);
        (Some(epoch_ns), (year as i32, month as u32, day as u32, wall_ns.rem_euclid(DAY_NS) as f64))
    } else {
        let (year, month, day, total_ns) = parse_temporal_string_impl(body, true)
            .map_err(|_| oxide_runtime_api::error::create_range_error(vm, "invalid ISO 8601 date-time"))?;
        (None, (year, month, day, total_ns))
    };
    // 墙钟日范围校验（CheckISODaysRange）：本地日期超出 ±10^8 天直接拒绝，
    // 即使换算回 epoch 仍在 Instant 界内（offset 能把越界墙钟拉回界内）。
    if days_from_civil(i128::from(wall_parts.0), i128::from(wall_parts.1), i128::from(wall_parts.2)).abs() > MAX_ISO_DAY
    {
        return Err(oxide_runtime_api::error::create_range_error(vm, "date-time out of range"));
    }
    let wall_epoch =
        |offset_seconds: i64| local_to_epoch_ns(wall_parts.0, wall_parts.1, wall_parts.2, wall_parts.3, offset_seconds);

    // 时区偏移是 epoch 的函数：候选 epoch 取墙钟按 UTC 解释的单次查找近似。
    let candidate_ns =
        wall_epoch(0).ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid date-time"))?;
    let time_zone_offset = zone_offset_seconds(&time_zone_id, candidate_ns.div_euclid(1_000_000_000) as i64)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid time zone"))?;

    // 按 offsetBehaviour 决策：Z → 字符串偏移的 epoch；无偏移 → 墙钟 + 时区偏移；
    // 有偏移 → use 取字符串偏移的 epoch；ignore 与 prefer 恒取候选点（墙钟 + 时区偏移，
    // 偏移匹配与否结果一致）；reject 要求偏移与时区偏移匹配（偏移串含秒分量走精确口径，
    // 分钟精度走舍入到分钟口径），不匹配抛 RangeError。
    let epoch_ns = if has_utc_designator {
        epoch_from_string
    } else {
        match string_offset_seconds {
            None => wall_epoch(time_zone_offset),
            Some((offset, has_sub_minute)) => match offset_mode {
                "use" => epoch_from_string,
                "ignore" | "prefer" => wall_epoch(time_zone_offset),
                "reject" => {
                    if offset_matches(time_zone_offset, offset, has_sub_minute) {
                        wall_epoch(time_zone_offset)
                    } else {
                        return Err(oxide_runtime_api::error::create_range_error(vm, "offset and time zone disagree"));
                    }
                }
                _ => unreachable!(),
            },
        }
    }
    .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid date-time"))?;
    if epoch_ns.unsigned_abs() > MAX_INSTANT_NS as u128 {
        return Err(oxide_runtime_api::error::create_range_error(vm, "ZonedDateTime outside supported range"));
    }
    Ok((epoch_ns, time_zone_id, "iso8601".to_string()))
}

/// property bag 分支：读 timeZone/offset 与年月日字段，按 timeZone 偏移换算 epoch。
///
/// # 步骤
/// 1. timeZone 必填：缺失 TypeError，经 canonical_time_zone 规范化。
/// 2. offset 可选：先做语法校验（RangeError），再按 offset 选项与 timeZone 偏移比对。
/// 3. plain_date_time_object_parts 读年月日与日历，local_to_epoch_ns 换算并校验 Instant 范围。
///
/// # 边界与前提
/// - timeZone、offset 的读取与规范化先于年/月/日字段，读取顺序固定不可交换。
/// - offset 字段语法校验先于 year 等数值字段类型校验；匹配校验在其后。
fn zoned_date_time_bag_parts<H: VmHost>(
    vm: &mut H, value: JsValue, obj: &JsObject, offset_mode: &str,
) -> Result<(i128, String, String), JsValue> {
    let time_zone_raw = temporal_option_value(vm, obj, value, "timeZone")?;
    if time_zone_raw.is_undefined() {
        return Err(oxide_runtime_api::error::create_type_error(vm, "timeZone is required"));
    }
    let time_zone_input = temporal_option_string(vm, time_zone_raw)?;
    let time_zone_id = canonical_time_zone(&time_zone_input)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid time zone"))?;

    // offset 可选：语法校验（ToOffsetString 语义）先于数值字段转换。
    let offset_raw = temporal_option_value(vm, obj, value, "offset")?;
    let bag_offset_seconds = if offset_raw.is_undefined() {
        None
    } else {
        let offset_input = temporal_option_string(vm, offset_raw)?;
        Some(
            fixed_offset_seconds(&offset_input)
                .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid offset"))?,
        )
    };

    // 年月日字段与 calendar：内部先读 calendar 再按字母序读字段并做类型转换校验。
    let (year, month, day, total_ns, calendar) = plain_date_time_object_parts(vm, value, obj, false, false)?;

    // 时区偏移是 epoch 的函数：候选 epoch 取墙钟按 UTC 解释的单次查找近似。
    let candidate_ns = local_to_epoch_ns(year, month, day, total_ns, 0)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid date-time"))?;
    let time_zone_offset = zone_offset_seconds(&time_zone_id, candidate_ns.div_euclid(1_000_000_000) as i64)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid time zone"))?;

    // 按 offset 选项决定 epoch（InterpretISODateTimeOffset 固定偏移简化：候选恒唯一）。
    let epoch_ns = match (bag_offset_seconds, offset_mode) {
        (None, _) | (Some(_), "ignore") => local_to_epoch_ns(year, month, day, total_ns, time_zone_offset),
        (Some(offset), "use") => local_to_epoch_ns(year, month, day, total_ns, offset),
        (Some(offset), "prefer") => {
            if offset == time_zone_offset {
                local_to_epoch_ns(year, month, day, total_ns, offset)
            } else {
                local_to_epoch_ns(year, month, day, total_ns, time_zone_offset)
            }
        }
        (Some(offset), "reject") => {
            if offset == time_zone_offset {
                local_to_epoch_ns(year, month, day, total_ns, offset)
            } else {
                return Err(oxide_runtime_api::error::create_range_error(vm, "offset and time zone disagree"));
            }
        }
        _ => unreachable!(),
    }
    .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid date-time"))?;
    if epoch_ns.unsigned_abs() > MAX_INSTANT_NS as u128 {
        return Err(oxide_runtime_api::error::create_range_error(vm, "ZonedDateTime outside supported range"));
    }
    Ok((epoch_ns, time_zone_id, calendar.unwrap_or_else(|| "iso8601".to_string())))
}

/// `Temporal.ZonedDateTime.from(item, options)`：从 ZDT 对象、ISO 字符串或 property bag 创建副本。
///
/// # 步骤
/// 1. 读 options（disambiguation → offset 顺序），先 Get 后统一白名单校验。
/// 2. ZDT 对象直拷三槽；字符串走 instant 解析 + 时区注解；其他对象走字段 bag。
/// 3. make_zoned_date_time 组装新对象。
///
/// # 边界与前提
/// - offset 默认 reject：字符串内偏移与注解时区不一致抛 RangeError；bag 内 offset 冲突同理。
/// - 字符串缺时区注解、bag 缺 timeZone 字段均抛错；number 等原始值抛 TypeError。
/// - disambiguation 本批仅做选项值校验，固定偏移时区下四个取值算法等价。
pub fn zoned_date_time_from<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let value = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let (offset_mode, disambiguation) = native_try!(zoned_date_time_options(vm, args, "reject"));
    let (epoch_ns, time_zone_id, calendar_id) =
        native_try!(zoned_date_time_like_epoch_ns(vm, value, &offset_mode, &disambiguation));
    make_zoned_date_time(vm, epoch_ns, &time_zone_id, &calendar_id)
}

/// `Temporal.ZonedDateTime.compare(one, two)`：按纪元纳秒比较两 ZDT，忽略时区 ID 与日历。
///
/// # 步骤
/// 1. 两参数各经 zoned_date_time_like_epoch_ns 解析（默认 offset=reject + disambiguation=compatible）。
/// 2. 仅比较 epoch 纳秒，返回 -1/0/1。
///
/// # 边界与前提
/// - 参数可为 ZDT 对象 / ISO 字符串 / property bag；解析失败抛错。
/// - 同 epoch 不同时区或日历恒相等（比较不读时区/日历槽）。
pub fn zoned_date_time_compare<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let one = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let two = if args.len() > 2 { vm.reg(args[2]) } else { JsValue::undefined() };
    let one = native_try!(zoned_date_time_like_epoch_ns(vm, one, "reject", "compatible"));
    let two = native_try!(zoned_date_time_like_epoch_ns(vm, two, "reject", "compatible"));
    let ordering = one.0.cmp(&two.0);
    NativeResult::Ok(JsValue::int(match ordering {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }))
}

/// 时区注解文本：命名区原样返回，偏移区规范化为 `±HH:MM` 带冒号（秒非零时 `±HH:MM:SS`）；
/// critical 时 `!` 置于括号内。
pub(crate) fn format_time_zone_annotation(time_zone_id: &str, critical: bool) -> String {
    let inner = if matches!(time_zone_id.as_bytes().first(), Some(b'+') | Some(b'-')) {
        format_offset_seconds_text(fixed_offset_seconds(time_zone_id).unwrap_or(0))
    } else {
        time_zone_id.to_string()
    };
    if critical {
        format!("[!{inner}]")
    } else {
        format!("[{inner}]")
    }
}

/// toString 注解名选项：offset / timeZoneName / calendarName 三取值。
#[derive(Clone, Copy)]
pub(crate) struct FormatNames<'a> {
    pub(crate) offset_name: &'a str,
    pub(crate) time_zone_name: &'a str,
    pub(crate) calendar_name: &'a str,
}

/// ZDT 字符串化核心：epoch 域已舍入后按偏移与注解选项拼 `{date}T{time}.fff{offset}[{tz}][{ca}]`。
///
/// # 边界与前提
/// - epoch_ns 须已按 quantum 舍入（调用方保证），此处仅做本地墙钟分解。
/// - offset_name/time_zone_name 取 auto/never/critical，calendar_name 取 auto/never/always/critical。
/// - 偏移段 `±HH:MM` 带冒号（秒非零时 `±HH:MM:SS`）；时区注解命名区原样、偏移区规范化。
pub(crate) fn format_zoned_date_time_iso(
    epoch_ns: i128, offset_seconds: i64, time_zone_id: &str, calendar_id: &str, include_seconds: bool,
    output_digits: Option<usize>, names: FormatNames,
) -> Option<String> {
    let offset_name = names.offset_name;
    let time_zone_name = names.time_zone_name;
    let calendar_name = names.calendar_name;
    const DAY_NS: i128 = 86_400_000_000_000;
    let offset_ns = i128::from(offset_seconds).checked_mul(1_000_000_000)?;
    let local_ns = epoch_ns.checked_add(offset_ns)?;
    let days = local_ns.div_euclid(DAY_NS);
    let mut time_ns = local_ns.rem_euclid(DAY_NS);
    let hour = time_ns / 3_600_000_000_000;
    time_ns %= 3_600_000_000_000;
    let minute = time_ns / 60_000_000_000;
    time_ns %= 60_000_000_000;
    let second = time_ns / 1_000_000_000;
    let subsecond = time_ns % 1_000_000_000;
    let (year, month, day) = civil_from_days(days);

    let mut output = format!("{}-{month:02}-{day:02}T{hour:02}:{minute:02}", format_iso_year(year));
    if include_seconds {
        output.push_str(&format!(":{second:02}"));
        match output_digits {
            Some(0) => {}
            Some(digits) => {
                let fraction = format!("{subsecond:09}");
                output.push('.');
                output.push_str(&fraction[..digits]);
            }
            None if subsecond != 0 => {
                let fraction = format!("{subsecond:09}").trim_end_matches('0').to_string();
                output.push('.');
                output.push_str(&fraction);
            }
            None => {}
        }
    }

    // offset 段：auto/always 显示，never 省略，critical 段前加 !。
    if offset_name != "never" {
        if offset_name == "critical" {
            output.push('!');
        }
        output.push_str(&format_offset_seconds_text(offset_seconds));
    }

    // timeZoneName 注解：auto 显示，never 省略，critical 时 `!` 置于括号内。
    if time_zone_name != "never" {
        output.push_str(&format_time_zone_annotation(time_zone_id, time_zone_name == "critical"));
    }

    // calendarName 注解：always/critical 显示，auto/never 省略，critical 时 `!` 置于括号内。
    if calendar_name == "always" || calendar_name == "critical" {
        if calendar_name == "critical" {
            output.push_str(&format!("[!u-ca={calendar_id}]"));
        } else {
            output.push_str(&format!("[u-ca={calendar_id}]"));
        }
    }
    Some(output)
}

/// `Temporal.ZonedDateTime.prototype.toString(options)`：epoch 域舍入后按六项 options 输出 ISO 8601。
pub fn zoned_date_time_to_string<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let Some(epoch_ns) = get_instant_epoch_ns(obj) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid ZonedDateTime"));
    };
    let time_zone_id = to_string(obj.get_prop_at(1));
    let offset_seconds = native_try!(zoned_date_time_offset_seconds(vm, obj));
    let calendar_id = get_calendar_id(obj, 2);
    let options_value = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };

    // 六项 options 按规范顺序先全部 Get：calendarName → timeZoneName → offset →
    // fractionalSecondDigits → roundingMode → smallestUnit。
    let (calendar_name, time_zone_name, offset_name, fractional_input, mode_value, smallest_value) = if options_value
        .is_undefined()
    {
        (
            "auto".to_string(),
            "auto".to_string(),
            "auto".to_string(),
            FractionalSecondDigitsInput::Auto,
            "trunc".to_string(),
            None,
        )
    } else {
        if !options_value.is_object() {
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "options must be an object"));
        }
        let options_ptr = options_value.as_js_object_ptr();
        if options_ptr.is_null() {
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "options must be an object"));
        }
        let options = unsafe { &*options_ptr };
        let calendar_raw = native_try!(temporal_option_value(vm, options, options_value, "calendarName"));
        let calendar = if calendar_raw.is_undefined() {
            "auto".to_string()
        } else {
            native_try!(temporal_option_string(vm, calendar_raw))
        };
        let tz_raw = native_try!(temporal_option_value(vm, options, options_value, "timeZoneName"));
        let tz_name = if tz_raw.is_undefined() {
            "auto".to_string()
        } else {
            native_try!(temporal_option_string(vm, tz_raw))
        };
        let offset_raw = native_try!(temporal_option_value(vm, options, options_value, "offset"));
        let offset_name = if offset_raw.is_undefined() {
            "auto".to_string()
        } else {
            native_try!(temporal_option_string(vm, offset_raw))
        };
        let fractional_raw = native_try!(temporal_option_value(vm, options, options_value, "fractionalSecondDigits"));
        let fractional = if fractional_raw.is_undefined() {
            FractionalSecondDigitsInput::Auto
        } else if fractional_raw.is_int() || fractional_raw.is_double() {
            FractionalSecondDigitsInput::Number(to_number(fractional_raw))
        } else {
            FractionalSecondDigitsInput::String(native_try!(temporal_option_string(vm, fractional_raw)))
        };
        let mode_raw = native_try!(temporal_option_value(vm, options, options_value, "roundingMode"));
        let mode = if mode_raw.is_undefined() {
            "trunc".to_string()
        } else {
            native_try!(temporal_option_string(vm, mode_raw))
        };
        let smallest_raw = native_try!(temporal_option_value(vm, options, options_value, "smallestUnit"));
        let smallest = if smallest_raw.is_undefined() {
            None
        } else {
            Some(native_try!(temporal_option_string(vm, smallest_raw)))
        };
        (calendar, tz_name, offset_name, fractional, mode, smallest)
    };

    // 白名单校验（全部 Get 完成后统一校验）。
    if !matches!(offset_name.as_str(), "auto" | "never" | "always" | "critical") {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid offset option"));
    }
    if !matches!(time_zone_name.as_str(), "auto" | "never" | "critical") {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid timeZoneName option"));
    }
    if !matches!(calendar_name.as_str(), "auto" | "never" | "always" | "critical") {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid calendarName option"));
    }

    let fractional_digits = native_try!(parse_fractional_second_digits(vm, fractional_input));
    let Some(mode) = instant_rounding_mode(&mode_value) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid rounding mode"));
    };
    let (quantum_ns, include_seconds, output_digits) = match smallest_value.as_deref() {
        Some("minute" | "minutes") => (60_000_000_000, false, Some(0)),
        Some("second" | "seconds") => (1_000_000_000, true, Some(0)),
        Some("millisecond" | "milliseconds") => (1_000_000, true, Some(3)),
        Some("microsecond" | "microseconds") => (1_000, true, Some(6)),
        Some("nanosecond" | "nanoseconds") => (1, true, Some(9)),
        Some(_) => return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid smallest unit")),
        None => match fractional_digits {
            Some(digits) => (10_i128.pow((9 - digits) as u32), true, Some(digits)),
            None => (1, true, None),
        },
    };
    let Some(rounded_ns) = round_instant_ns(epoch_ns, quantum_ns, mode) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(
            vm,
            "ZonedDateTime outside supported range",
        ));
    };
    if rounded_ns.unsigned_abs() > MAX_INSTANT_NS as u128 {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(
            vm,
            "ZonedDateTime outside supported range",
        ));
    }
    match format_zoned_date_time_iso(
        rounded_ns,
        offset_seconds,
        &time_zone_id,
        &calendar_id,
        include_seconds,
        output_digits,
        FormatNames {
            offset_name: &offset_name,
            time_zone_name: &time_zone_name,
            calendar_name: &calendar_name,
        },
    ) {
        Some(output) => NativeResult::Ok(vm.new_string_owned(output)),
        None => NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid ZonedDateTime")),
    }
}

/// `Temporal.ZonedDateTime.prototype.toJSON()`：输出默认 toString 字符串，忽略参数。
pub fn zoned_date_time_to_json<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let receiver = args.first().copied().unwrap_or(0);
    zoned_date_time_to_string(vm, &[receiver])
}

/// `Temporal.ZonedDateTime.prototype.toLocaleString()`：当前使用稳定的默认 ISO 表示。
pub fn zoned_date_time_to_locale_string<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let receiver = args.first().copied().unwrap_or(0);
    zoned_date_time_to_string(vm, &[receiver])
}

/// `Temporal.ZonedDateTime.prototype.valueOf()`：Temporal 对象禁止转原始值。
pub fn zoned_date_time_value_of<H: VmHost>(vm: &mut H, _args: &[u8]) -> NativeResult {
    NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "Temporal.ZonedDateTime has no valueOf"))
}

/// `Temporal.ZonedDateTime.prototype.withTimeZone(timeZone)`：返回同一 instant 换时区槽的新 ZDT。
///
/// # 步骤
/// 1. branding 校验 receiver 为 ZDT。
/// 2. 读槽 0 epoch 与槽 2 calendar（保不变），参数经 canonical_time_zone 解析新时区。
/// 3. make_zoned_date_time 重建对象，仅替换时区槽。
///
/// # 边界与前提
/// - 参数须为字符串；非字符串抛 TypeError。无法解析的时区串抛 RangeError。
/// - epoch 与 calendar 槽原样保留，仅时区 ID 变化。
pub fn zoned_date_time_with_time_zone<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let Some(epoch_ns) = get_instant_epoch_ns(obj) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid ZonedDateTime"));
    };
    let calendar_id = get_calendar_id(obj, 2);
    if args.len() < 2 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "timeZone is required"));
    }
    let raw = vm.reg(args[1]);
    if !raw.is_string() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "invalid time zone"));
    }
    let input = to_string(raw);
    let Some(time_zone_id) = canonical_time_zone(&input) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid time zone"));
    };
    make_zoned_date_time(vm, epoch_ns, &time_zone_id, &calendar_id)
}

/// `Temporal.ZonedDateTime.prototype.equals(other)`：与另一 ZDT 按 epoch/时区/日历三槽比较。
///
/// # 边界与前提
/// - receiver 须为 ZDT，否则 TypeError。
/// - 参数仅支持 ZDT 对象：三槽（epoch/时区/日历）全等才返回 true。
/// - 非 ZDT 对象或非对象参数：S3 基础范围外，返回 false（完整比较语义待后续）。
pub fn zoned_date_time_equals<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));

    let other = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    if !other.is_object() {
        return NativeResult::Ok(JsValue::bool(false));
    }
    let other_ptr = other.as_js_object_ptr();
    if other_ptr.is_null() {
        return NativeResult::Ok(JsValue::bool(false));
    }
    let other_obj = unsafe { &*other_ptr };
    if !other_obj.is_zoned_date_time_obj() {
        return NativeResult::Ok(JsValue::bool(false));
    }
    let epoch_equal = get_instant_epoch_ns(obj) == get_instant_epoch_ns(other_obj);
    let zone_equal = to_string(obj.get_prop_at(1)) == to_string(other_obj.get_prop_at(1));
    let calendar_equal = get_calendar_id(obj, 2) == get_calendar_id(other_obj, 2);
    NativeResult::Ok(JsValue::bool(epoch_equal && zone_equal && calendar_equal))
}

/// with 字段合并的中间结果：未钳制的合并分量 + partial month/monthCode + bag offset。
struct ZdtMergedFields {
    year: i32,
    month: Option<f64>,
    day: f64,
    hour: f64,
    minute: f64,
    second: f64,
    millisecond: f64,
    microsecond: f64,
    nanosecond: f64,
    month_code: Option<(f64, bool)>,
    bag_offset: Option<i64>,
}

/// with 的部分字段读取与合并：按字典序读 bag 字段，与 receiver 默认分量合并。
///
/// # 步骤
/// 1. 数值字段 ToNumber→trunc（NaN/±Inf RangeError，day 额外拒绝 <1）；monthCode/offset 走 ToString。
/// 2. undefined 不覆盖；至少一个字段有定义否则 TypeError。
/// 3. 返回合并后的原始分量（未钳制）+ monthCode 解析 + bag offset 秒。
///
/// # 边界与前提
/// - 调用方须先完成 RejectObjectWithCalendarOrTimeZone（calendar/timeZone 已拒绝）。
/// - monthCode 的闰月、超界与同 month 冲突的校验推迟到 options 解析完成之后：
///   选项本身的取值错误优先于这些算法性校验抛出。
/// - offset 经 ToOffsetString：非字符串 TypeError、坏格式 RangeError。
fn zoned_date_time_with_fields<H: VmHost>(
    vm: &mut H, value: JsValue, defaults: (i32, u32, u32, f64),
) -> Result<ZdtMergedFields, JsValue> {
    let ptr = value.as_js_object_ptr();
    if ptr.is_null() {
        return Err(oxide_runtime_api::error::create_type_error(vm, "invalid argument"));
    }
    let obj = unsafe { &*ptr };

    // 读序（字典序）：day → hour → microsecond → millisecond → minute → month →
    // monthCode → nanosecond → offset → second → year。
    let day_raw = temporal_option_value(vm, obj, value, "day")?;
    let hour_raw = temporal_option_value(vm, obj, value, "hour")?;
    let microsecond_raw = temporal_option_value(vm, obj, value, "microsecond")?;
    let millisecond_raw = temporal_option_value(vm, obj, value, "millisecond")?;
    let minute_raw = temporal_option_value(vm, obj, value, "minute")?;
    let month_raw = temporal_option_value(vm, obj, value, "month")?;
    let month_code_raw = temporal_option_value(vm, obj, value, "monthCode")?;
    let nanosecond_raw = temporal_option_value(vm, obj, value, "nanosecond")?;
    let offset_raw = temporal_option_value(vm, obj, value, "offset")?;
    let second_raw = temporal_option_value(vm, obj, value, "second")?;
    let year_raw = temporal_option_value(vm, obj, value, "year")?;

    // 至少一个字段有定义，否则 TypeError（object-must-contain-at-least-one-property）。
    if [
        day_raw,
        hour_raw,
        microsecond_raw,
        millisecond_raw,
        minute_raw,
        month_raw,
        month_code_raw,
        nanosecond_raw,
        offset_raw,
        second_raw,
        year_raw,
    ]
    .iter()
    .all(|raw| raw.is_undefined())
    {
        return Err(oxide_runtime_api::error::create_type_error(vm, "no properties present"));
    }

    // 数值字段的转换：先 ToNumber 再向零截断；结果为 NaN 或 ±Infinity 时抛
    // RangeError，day 还要求截断后的值不小于 1。
    let convert_integer = |vm: &mut H, raw: JsValue| -> Result<Option<f64>, JsValue> {
        if raw.is_undefined() {
            Ok(None)
        } else {
            let number = temporal_option_number(vm, raw)?;
            if !number.is_finite() {
                return Err(oxide_runtime_api::error::create_range_error(vm, "invalid date-time component"));
            }
            Ok(Some(number.trunc()))
        }
    };
    let day = convert_integer(vm, day_raw)?;
    let hour = convert_integer(vm, hour_raw)?;
    let microsecond = convert_integer(vm, microsecond_raw)?;
    let millisecond = convert_integer(vm, millisecond_raw)?;
    let minute = convert_integer(vm, minute_raw)?;
    let month = convert_integer(vm, month_raw)?;
    let nanosecond = convert_integer(vm, nanosecond_raw)?;
    let second = convert_integer(vm, second_raw)?;
    let year = convert_integer(vm, year_raw)?;
    if let Some(day) = day {
        if day < 1.0 {
            return Err(oxide_runtime_api::error::create_range_error(vm, "invalid date-time component"));
        }
    }

    // monthCode 先经 ToString，再做格式校验：必须形如 M 加两位数字，可再带一个
    // L 后缀；闰月与月份越界的判定推迟到随后按日历解析字段时进行。
    let month_code = if month_code_raw.is_undefined() {
        None
    } else {
        let code = temporal_string_strict(vm, month_code_raw)?;
        let digits_ok =
            code.len() >= 3 && code.starts_with('M') && code.as_bytes()[1..3].iter().all(u8::is_ascii_digit);
        let well_formed = digits_ok && (code.len() == 3 || (code.len() == 4 && code.ends_with('L')));
        if !well_formed {
            return Err(oxide_runtime_api::error::create_range_error(vm, "invalid monthCode"));
        }
        let number = code[1..3]
            .parse::<f64>()
            .map_err(|_| oxide_runtime_api::error::create_range_error(vm, "invalid monthCode"))?;
        Some((number, code.ends_with('L')))
    };

    // offset 先经 ToString，再按偏移字符串语法校验（小数秒最多 9 位），解析出的
    // 秒数留给 offset 选项决策使用。
    let bag_offset = if offset_raw.is_undefined() {
        None
    } else {
        let offset_input = temporal_string_strict(vm, offset_raw)?;
        let (seconds, _has_sub_minute) = parse_any_offset_seconds(&offset_input)
            .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid offset"))?;
        if !valid_offset_fraction(&offset_input) {
            return Err(oxide_runtime_api::error::create_range_error(vm, "invalid offset"));
        }
        Some(seconds)
    };

    let (receiver_year, _receiver_month, receiver_day, receiver_time_ns) = defaults;
    let (rh, rm, rs, rms, rus, rns) = plain_time_components(receiver_time_ns);
    Ok(ZdtMergedFields {
        year: year.unwrap_or(receiver_year as f64) as i32,
        month,
        day: day.unwrap_or(receiver_day as f64),
        hour: hour.unwrap_or(rh as f64),
        minute: minute.unwrap_or(rm as f64),
        second: second.unwrap_or(rs as f64),
        millisecond: millisecond.unwrap_or(rms as f64),
        microsecond: microsecond.unwrap_or(rus as f64),
        nanosecond: nanosecond.unwrap_or(rns as f64),
        month_code,
        bag_offset,
    })
}

/// `Temporal.ZonedDateTime.prototype.with(temporalZonedDateTimeLike, options)`。
///
/// # 步骤
/// 1. 校验 receiver 类型标签，并排除 partial 参数携带的日历/时区：参数非对象、为
///    Temporal 实例或 calendar、timeZone 有定义均抛 TypeError（IsPartialTemporalObject 语义）。
/// 2. receiver 本地分量与偏移；zoned_date_time_with_fields 读字段合并。
/// 3. options：disambiguation → offset（默认 prefer）→ overflow（逐项 Get/校验）。
/// 4. monthCode 闰月/超界/冲突校验 + constrain/reject 钳制 + PlainDateTime 范围校验。
/// 5. 候选 epoch 点 zone 偏移与合并偏移按 offset 选项决策 → local_to_epoch_ns
///    → Instant 范围校验 → make_zoned_date_time。
///
/// # 边界与前提
/// - 字段读取先于 options 解析：即使 options 本身类型不合法，也先读完 partial 字段，
///   让字段的类型错误先抛出。
/// - options 解析先于 monthCode 的算法校验：选项取值错误优先于 monthCode 超界这类
///   算法性错误抛出。
/// - disambiguation 在固定偏移时区下四取值算法等价，仅做白名单校验。
pub fn zoned_date_time_with<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let value = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    native_try!(reject_partial_object_with_calendar_or_time_zone(vm, value));

    let time_zone_id = to_string(obj.get_prop_at(1));
    let offset_seconds = native_try!(zoned_date_time_offset_seconds(vm, obj));
    let (year, month, day, time_ns) = native_try!(zoned_date_time_plain_parts(vm, obj));
    let merged = native_try!(zoned_date_time_with_fields(vm, value, (year, month, day, time_ns)));

    // options：字段读取完成后解析（disambiguation → offset → overflow）。
    let (offset_mode, _disambiguation) = native_try!(zoned_date_time_options(vm, args, "prefer"));
    let constrain = native_try!(temporal_overflow(vm, args));

    // 按 ISO 日历解析合并后的月字段（CalendarResolveFields 语义）：partial 的 monthCode
    // 带闰月后缀或月值超 12 → RangeError；month 与 monthCode 的一致性校验仅在两者
    // 都来自 partial 时执行（partial 有 monthCode 时 receiver 的 month 被覆盖，
    // 不参与比较）。
    let receiver_month_f = month as f64;
    let merged_month = match (merged.month, merged.month_code) {
        (_, Some((_, true))) => {
            return NativeResult::Err(oxide_runtime_api::error::create_range_error(
                vm,
                "monthCode is not valid for ISO calendar",
            ));
        }
        (Some(month), Some((code, false))) => {
            if code > 12.0 {
                return NativeResult::Err(oxide_runtime_api::error::create_range_error(
                    vm,
                    "monthCode is not valid for ISO calendar",
                ));
            }
            if month != code {
                return NativeResult::Err(oxide_runtime_api::error::create_range_error(
                    vm,
                    "month and monthCode disagree",
                ));
            }
            code
        }
        (None, Some((code, false))) => {
            if code > 12.0 {
                return NativeResult::Err(oxide_runtime_api::error::create_range_error(
                    vm,
                    "monthCode is not valid for ISO calendar",
                ));
            }
            code
        }
        (Some(month), None) => month,
        (None, None) => receiver_month_f,
    };

    // RegulateISODate：constrain 钳制月/日，reject 直接校验。
    let (year, month, day) = if constrain {
        let month = merged_month.clamp(1.0, 12.0);
        let max_day = days_in_month(i128::from(merged.year), month as i128).unwrap_or(31) as f64;
        (merged.year, month, merged.day.clamp(1.0, max_day))
    } else {
        if !valid_iso_date(merged.year, merged_month as u32, merged.day as u32) {
            return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid date-time component"));
        }
        (merged.year, merged_month, merged.day)
    };

    // RegulateTime：constrain 钳制时/分/秒/亚秒，reject 直接校验。
    let (hour, minute, second, millisecond, microsecond, nanosecond) = if constrain {
        (
            merged.hour.clamp(0.0, 23.0),
            merged.minute.clamp(0.0, 59.0),
            merged.second.clamp(0.0, 59.0),
            merged.millisecond.clamp(0.0, 999.0),
            merged.microsecond.clamp(0.0, 999.0),
            merged.nanosecond.clamp(0.0, 999.0),
        )
    } else {
        // reject 语义须先做范围校验再截断：负分量或超上限分量立即抛错，
        // 不允许 f64→u32 饱和把负值静默归 0 而逃过范围检查。
        let limits = [23.0, 59.0, 59.0, 999.0, 999.0, 999.0];
        let values = [
            merged.hour,
            merged.minute,
            merged.second,
            merged.millisecond,
            merged.microsecond,
            merged.nanosecond,
        ];
        if values
            .iter()
            .zip(limits.iter())
            .any(|(value, limit)| *value < 0.0 || *value > *limit)
        {
            return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid time component"));
        }
        (values[0], values[1], values[2], values[3], values[4], values[5])
    };
    let (year, month, day) = (year, month as u32, day as u32);
    let total_ns = hour * 3_600_000_000_000.0
        + minute * 60_000_000_000.0
        + second * 1_000_000_000.0
        + millisecond * 1_000_000.0
        + microsecond * 1_000.0
        + nanosecond;
    if !valid_plain_date_time_range(year, month, day, total_ns) {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "date-time out of range"));
    }

    // InterpretISODateTimeOffset：时区偏移是 epoch 的函数，候选 epoch 取墙钟按 UTC 解释的
    // 单次查找近似，zone 偏移作 offset 选项判据与墙钟回退。
    let candidate_ns = native_try!(local_to_epoch_ns(year, month, day, total_ns, 0)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid date-time")));
    let zone_offset_at_candidate =
        native_try!(zone_offset_seconds(&time_zone_id, candidate_ns.div_euclid(1_000_000_000) as i64)
            .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid time zone")));
    // 输入偏移为合并偏移（partial 的 offset 优先，缺省取 receiver 偏移）；
    // offset 选项在输入偏移与候选 epoch 点 zone 偏移之间决策。
    let input_offset = merged.bag_offset.unwrap_or(offset_seconds);
    let epoch_ns = match offset_mode.as_str() {
        "use" => local_to_epoch_ns(year, month, day, total_ns, input_offset),
        "ignore" => local_to_epoch_ns(year, month, day, total_ns, zone_offset_at_candidate),
        "prefer" => {
            if input_offset == zone_offset_at_candidate {
                local_to_epoch_ns(year, month, day, total_ns, input_offset)
            } else {
                local_to_epoch_ns(year, month, day, total_ns, zone_offset_at_candidate)
            }
        }
        "reject" => {
            if input_offset == zone_offset_at_candidate {
                local_to_epoch_ns(year, month, day, total_ns, input_offset)
            } else {
                return NativeResult::Err(oxide_runtime_api::error::create_range_error(
                    vm,
                    "offset and time zone disagree",
                ));
            }
        }
        _ => unreachable!(),
    }
    .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid date-time"));
    let epoch_ns = native_try!(epoch_ns);
    if epoch_ns.unsigned_abs() > MAX_INSTANT_NS as u128 {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(
            vm,
            "ZonedDateTime outside supported range",
        ));
    }
    let calendar_id = get_calendar_id(obj, 2);
    make_zoned_date_time(vm, epoch_ns, &time_zone_id, &calendar_id)
}

/// `Temporal.ZonedDateTime.prototype.withCalendar(calendar)`：换日历槽，epoch/时区不变。
///
/// # 步骤
/// 1. branding 校验 receiver 为 ZDT。
/// 2. 参数经 temporal_calendar_id（宽松版）解析：字符串白名单/ISO 串 → ID，
///    PlainDate/PDT/ZDT 对象读日历槽（不触发 getter）。
/// 3. make_zoned_date_time 重建对象，仅替换日历槽。
///
/// # 边界与前提
/// - 缺参 / undefined → TypeError；非字符串非对象（number/null 等）→ TypeError。
/// - 非法日历串 → RangeError；日历 ID 大小写不敏感。
pub fn zoned_date_time_with_calendar<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let calendar_value = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    if calendar_value.is_undefined() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "calendar is required"));
    }
    let calendar = native_try!(temporal_calendar_id(vm, calendar_value)).unwrap_or_else(|| "iso8601".to_string());
    let Some(epoch_ns) = get_instant_epoch_ns(obj) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid ZonedDateTime"));
    };
    let time_zone_id = to_string(obj.get_prop_at(1));
    make_zoned_date_time(vm, epoch_ns, &time_zone_id, &calendar)
}

/// 校验 offset 串的小数秒位数 ≤9（parse_any_offset_seconds 不限制位数，此处补查）。
pub(crate) fn valid_offset_fraction(value: &str) -> bool {
    let Some(dot) = value.find(['.', ',']) else {
        return true;
    };
    let fraction = &value[dot + 1..];
    fraction.len() <= 9 && fraction.bytes().all(|byte| byte.is_ascii_digit())
}

/// `Temporal.ZonedDateTime.prototype.withPlainTime(plainTimeLike)`。
///
/// # 步骤
/// 1. branding + receiver 本地分量与偏移。
/// 2. plain_time_like_ns 取当日纳秒（undefined → 午夜）。
/// 3. local_to_epoch_ns 换算 + Instant 范围校验 → make_zoned_date_time（保时区/日历槽）。
///
/// # 边界与前提
/// - 本地分量越 PlainDateTime 范围 / epoch 越 Instant 界 → RangeError。
/// - ZDT 参数用其自身时区取本地时间（不用 receiver 时区）。
pub fn zoned_date_time_with_plain_time<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let (year, month, day, _) = native_try!(zoned_date_time_plain_parts(vm, obj));
    let offset_seconds = native_try!(zoned_date_time_offset_seconds(vm, obj));
    let plain_time_like = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let time_ns = native_try!(plain_time_like_ns(vm, plain_time_like));
    let epoch_ns = local_to_epoch_ns(year, month, day, time_ns, offset_seconds)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid date-time"));
    let epoch_ns = native_try!(epoch_ns);
    if epoch_ns.unsigned_abs() > MAX_INSTANT_NS as u128 {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(
            vm,
            "ZonedDateTime outside supported range",
        ));
    }
    let time_zone_id = to_string(obj.get_prop_at(1));
    let calendar_id = get_calendar_id(obj, 2);
    make_zoned_date_time(vm, epoch_ns, &time_zone_id, &calendar_id)
}

/// until/since 的 other 转换（ToTemporalZonedDateTime 语义，仅取 epoch 参与差值）。
///
/// # 步骤
/// 1. ZDT 对象直读槽 0 epoch；Instant 对象读 epoch（忽略自身时区/日历，仅 epoch 参与差值）。
/// 2. 字符串须带时区注解：注解时区 + 字符串内偏移按 reject 决策（Z→exact、无偏移→wall）。
/// 3. PlainDate/PlainDateTime/PlainTime 对象读字段，按 receiver 时区解释为墙钟。
/// 4. 其他对象按字段 bag 解析：timeZone 缺省 receiver 时区，offset 与 timeZone 冲突 RangeError。
/// 5. 其他原始值（undefined/null/boolean/number/bigint/symbol）TypeError。
///
/// # 边界与前提
/// - 字符串无注解 / epoch 越 Instant 界 / offset 冲突均抛 RangeError。
/// - bag 的 timeZone 非字符串抛 TypeError、解析失败抛 RangeError；offset 同理。
/// - PlainTime 无日期字段，以其墙钟时间落在 receiver 本地日期上。
fn zoned_date_time_other_epoch_ns<H: VmHost>(
    vm: &mut H, value: JsValue, default_tz_id: &str, default_wall: (i32, u32, u32),
) -> Result<i128, JsValue> {
    if value.is_object() {
        let ptr = value.as_js_object_ptr();
        if !ptr.is_null() {
            let obj = unsafe { &*ptr };
            if obj.is_zoned_date_time_obj() {
                return get_instant_epoch_ns(obj)
                    .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid ZonedDateTime"));
            }
            if obj.is_instant_obj() {
                return get_instant_epoch_ns(obj)
                    .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid Instant"));
            }
            if obj.is_plain_date_time_obj() {
                return zoned_date_time_other_wall_epoch_ns(
                    vm,
                    get_double_prop(obj, 0) as i32,
                    get_double_prop(obj, 1) as u32,
                    get_double_prop(obj, 2) as u32,
                    get_double_prop(obj, 3),
                    default_tz_id,
                );
            }
            if obj.is_plain_date_obj() {
                return zoned_date_time_other_wall_epoch_ns(
                    vm,
                    get_double_prop(obj, 0) as i32,
                    get_double_prop(obj, 1) as u32,
                    get_double_prop(obj, 2) as u32,
                    0.0,
                    default_tz_id,
                );
            }
            if obj.is_plain_time_obj() {
                return zoned_date_time_other_wall_epoch_ns(
                    vm,
                    default_wall.0,
                    default_wall.1,
                    default_wall.2,
                    get_double_prop(obj, 0),
                    default_tz_id,
                );
            }
            return zoned_date_time_other_bag_epoch_ns(vm, value, obj, default_tz_id);
        }
    }
    if value.is_string() {
        return zoned_date_time_string_parts(vm, &to_string(value), "reject").map(|(epoch_ns, _, _)| epoch_ns);
    }
    Err(oxide_runtime_api::error::create_type_error(vm, "cannot convert to ZonedDateTime"))
}

/// 本地墙钟分量 + receiver 时区偏移 → epoch（PlainDate/PlainTime 系对象的 other 路径）。
fn zoned_date_time_other_wall_epoch_ns<H: VmHost>(
    vm: &mut H, year: i32, month: u32, day: u32, total_ns: f64, default_tz_id: &str,
) -> Result<i128, JsValue> {
    if !valid_iso_date(year, month, day) || !total_ns.is_finite() || !(0.0..86_400_000_000_000.0).contains(&total_ns) {
        return Err(oxide_runtime_api::error::create_range_error(vm, "invalid date-time component"));
    }
    // 时区偏移是 epoch 的函数：候选 epoch 取墙钟按 UTC 解释的单次查找近似。
    let candidate_ns = local_to_epoch_ns(year, month, day, total_ns, 0)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid date-time"))?;
    let offset_seconds = zone_offset_seconds(default_tz_id, candidate_ns.div_euclid(1_000_000_000) as i64)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid time zone"))?;
    local_to_epoch_ns(year, month, day, total_ns, offset_seconds)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid date-time"))
}

/// property bag 路径：timeZone 缺省 receiver 时区，offset 与 timeZone 冲突 RangeError。
///
/// # 步骤
/// 1. timeZone 可选：缺省取 receiver 时区；显式时非字符串 TypeError、解析失败 RangeError。
/// 2. offset 可选：非字符串 TypeError、坏格式 RangeError。
/// 3. plain_date_time_object_parts 读年月日时分秒字段，offset 与 timeZone 偏移比对（冲突 RangeError）。
/// 4. local_to_epoch_ns 换算并校验 Instant 范围。
fn zoned_date_time_other_bag_epoch_ns<H: VmHost>(
    vm: &mut H, value: JsValue, obj: &JsObject, default_tz_id: &str,
) -> Result<i128, JsValue> {
    let time_zone_raw = temporal_option_value(vm, obj, value, "timeZone")?;
    let time_zone_id = if time_zone_raw.is_undefined() {
        default_tz_id.to_string()
    } else {
        if !time_zone_raw.is_string() {
            return Err(oxide_runtime_api::error::create_type_error(vm, "invalid time zone"));
        }
        canonical_time_zone(&to_string(time_zone_raw))
            .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid time zone"))?
    };

    let offset_raw = temporal_option_value(vm, obj, value, "offset")?;
    let bag_offset_seconds = if offset_raw.is_undefined() {
        None
    } else {
        if !offset_raw.is_string() {
            return Err(oxide_runtime_api::error::create_type_error(vm, "invalid offset"));
        }
        let offset_input = to_string(offset_raw);
        Some(
            fixed_offset_seconds(&offset_input)
                .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid offset"))?,
        )
    };

    let (year, month, day, total_ns, _calendar) = plain_date_time_object_parts(vm, value, obj, false, false)?;
    // 时区偏移是 epoch 的函数：候选 epoch 取墙钟按 UTC 解释的单次查找近似。
    let candidate_ns = local_to_epoch_ns(year, month, day, total_ns, 0)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid date-time"))?;
    let time_zone_offset = zone_offset_seconds(&time_zone_id, candidate_ns.div_euclid(1_000_000_000) as i64)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid time zone"))?;
    if let Some(offset) = bag_offset_seconds {
        if offset != time_zone_offset {
            return Err(oxide_runtime_api::error::create_range_error(vm, "offset and time zone disagree"));
        }
    }
    let epoch_ns = local_to_epoch_ns(year, month, day, total_ns, time_zone_offset)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid date-time"))?;
    if epoch_ns.unsigned_abs() > MAX_INSTANT_NS as u128 {
        return Err(oxide_runtime_api::error::create_range_error(vm, "ZonedDateTime outside supported range"));
    }
    Ok(epoch_ns)
}

/// ZDT 差值核心：两 ZDT 的 epoch 差 → receiver 时区下的本地墙钟分量差 → difference_core。
///
/// # 步骤
/// 1. receiver 三槽读取：epoch、偏移秒、时区 ID，本地分量经 zoned_date_time_plain_parts。
/// 2. other → epoch（zoned_date_time_other_epoch_ns，receiver 时区作 bag 默认）。
/// 3. epoch 相等快速路径：先于任何分量计算返回全零时长。
/// 4. other 本地分量：epoch + offset → div_euclid/rem_euclid 拆墙钟（receiver 时区）。
/// 5. settings = parse_difference_settings(…, default_largest = 4)（ZDT 默认 largest 为 hour）。
/// 6. difference_core(vm, receiver, other, settings, since)。
fn zoned_date_time_difference<H: VmHost>(vm: &mut H, args: &[u8], since: bool) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let Some(epoch_r) = get_instant_epoch_ns(obj) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid ZonedDateTime"));
    };
    let offset_seconds_r = native_try!(zoned_date_time_offset_seconds(vm, obj));
    let time_zone_id = to_string(obj.get_prop_at(1));
    let (y_r, m_r, d_r, time_ns_r) = native_try!(zoned_date_time_plain_parts(vm, obj));

    let other = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let epoch_o = native_try!(zoned_date_time_other_epoch_ns(vm, other, &time_zone_id, (y_r, m_r, d_r)));

    // epoch 相等 → 空时长：先于任何分量计算（同 epoch 不同 tz 本地分量不同，规范要求空结果）。
    if epoch_r == epoch_o {
        return make_duration(vm, [0.0; 10]);
    }

    // other 按 receiver 时区偏移拆本地墙钟（负 epoch 用 div_euclid/rem_euclid 保持非负余数）。
    const DAY_NS: i128 = 86_400_000_000_000;
    let local_ns_o = epoch_o + i128::from(offset_seconds_r) * 1_000_000_000;
    let days_o = local_ns_o.div_euclid(DAY_NS);
    let (y_o, m_o, d_o) = civil_from_days(days_o);
    let time_ns_o = local_ns_o.rem_euclid(DAY_NS);

    let options_value = if args.len() > 2 { vm.reg(args[2]) } else { JsValue::undefined() };
    let settings = native_try!(parse_difference_settings(vm, options_value, false, 4));
    difference_core(
        vm,
        IsoDateTime {
            date: (i128::from(y_r), i128::from(m_r), i128::from(d_r)),
            time_ns: time_ns_r as i128,
        },
        IsoDateTime {
            date: (y_o, m_o, d_o),
            time_ns: time_ns_o,
        },
        settings,
        since,
        DiffKind::DateTime,
    )
}

/// `Temporal.ZonedDateTime.prototype.until(other, options)`：other 减 receiver 的差值时长。
pub fn zoned_date_time_until<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    zoned_date_time_difference(vm, args, false)
}

/// `Temporal.ZonedDateTime.prototype.since(other, options)`：receiver 减 other 的差值时长。
pub fn zoned_date_time_since<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    zoned_date_time_difference(vm, args, true)
}

/// ZDT round 的最小单位表：day + 6 个时间单位（不含 year/month/week）。
/// 返回 (单位纳秒, 每更高一级单位的数量)；day 的"更高一级数量"= 1（增量仅 1 合法）。
pub(crate) fn zoned_date_time_round_unit(value: &str) -> Option<(i128, i128)> {
    match value {
        "day" | "days" => Some((86_400_000_000_000, 1)),
        "hour" | "hours" => Some((3_600_000_000_000, 24)),
        "minute" | "minutes" => Some((60_000_000_000, 60)),
        "second" | "seconds" => Some((1_000_000_000, 60)),
        "millisecond" | "milliseconds" => Some((1_000_000, 1_000)),
        "microsecond" | "microseconds" => Some((1_000, 1_000)),
        "nanosecond" | "nanoseconds" => Some((1, 1_000)),
        _ => None,
    }
}

/// `Temporal.ZonedDateTime.prototype.round(roundTo)`：按 smallestUnit 在"本地日"域内舍入。
///
/// # 步骤
/// 1. roundTo 解析：undefined → TypeError；字符串 → {smallestUnit: 串}；对象 → 依次 Get
///    roundingIncrement → roundingMode → smallestUnit，全部读完再统一校验。
/// 2. receiver：ensure_zoned_date_time → epoch_r；zone_offset_seconds(tz, epoch_r) 得 offset_seconds；
///    zoned_date_time_plain_parts 得 (y, m, d, time_ns)。
/// 3. 单位表查 smallestUnit（None → RangeError "invalid smallest unit"）。
/// 4. roundingIncrement 校验：1..=1e9 且真因子（increment < units_per_day 且
///    units_per_day % increment == 0，否则 RangeError）。day 仅 increment=1 合法。
/// 5. mode = instant_rounding_mode（None → RangeError）；缺省 "halfExpand"。
/// 6. day 路径（smallestUnit = day）：startNs/endNs 双算（越界 → RangeError），
///    dayProgress = epoch_r − startNs，rounded = round_instant_ns(dayProgress, DAY*increment)，
///    result = startNs + rounded。
/// 7. else 路径（时间单位）：rounded_time = round_instant_ns(time_ns, unit_ns*increment)
///    （可进位到 DAY → 本地墙钟自动跨日），result = local_to_epoch_ns(y, m, d, rounded_time)。
/// 8. 范围校验：|result| > MAX_INSTANT_NS → RangeError。
/// 9. make_zoned_date_time(vm, result, tz_id, cal_id)（保时区/日历槽）。
pub fn zoned_date_time_round<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let Some(epoch_r) = get_instant_epoch_ns(obj) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid ZonedDateTime"));
    };
    let time_zone_id = to_string(obj.get_prop_at(1));
    let Some(offset_seconds) = zone_offset_seconds(&time_zone_id, epoch_r.div_euclid(1_000_000_000) as i64) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid time zone"));
    };
    let calendar_id = get_calendar_id(obj, 2);
    let (y, m, d, time_ns) = native_try!(zoned_date_time_plain_parts(vm, obj));

    // roundTo 解析：字符串简写直接取用，对象选项按 roundingIncrement、roundingMode、
    // smallestUnit 的固定读取顺序取值。
    let round_to = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    let (increment, mode, unit_value) = native_try!(parse_round_options(vm, round_to));

    let Some(unit_value) = unit_value else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "smallestUnit is required"));
    };
    let Some((unit_ns, units_per_day)) = zoned_date_time_round_unit(&unit_value) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid smallest unit"));
    };
    // 真因子校验：时间单位增量须小于更高一级单位数量且整除（hour/24、minute/60、second/60 拒绝）；
    // day 特殊：更高一级数量=1，仅 increment==1 合法。
    let increment_valid = if unit_ns == DAY_NS {
        increment == 1
    } else {
        increment < units_per_day && units_per_day % increment == 0
    };
    if !increment_valid {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(
            vm,
            "rounding increment must divide a day",
        ));
    }

    const DAY_NS: i128 = 86_400_000_000_000;
    let result_ns = if unit_ns == DAY_NS {
        // day 路径：startNs/endNs 双算（越界 → RangeError），dayProgress 固定偏移下 ∈ [0, DAY)。
        let start_ns = native_try!(start_of_day_epoch_ns(y, m, d, offset_seconds)
            .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid start of day")));
        native_try!(start_of_day_epoch_ns_by_days(
            days_from_civil(i128::from(y), i128::from(m), i128::from(d)) + 1,
            offset_seconds,
        )
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid start of day")));
        let day_progress = epoch_r - start_ns;
        let Some(quantum_ns) = DAY_NS.checked_mul(increment) else {
            return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid rounding increment"));
        };
        let Some(rounded) = round_instant_ns(day_progress, quantum_ns, mode) else {
            return NativeResult::Err(oxide_runtime_api::error::create_range_error(
                vm,
                "ZonedDateTime outside supported range",
            ));
        };
        start_ns + rounded
    } else {
        // else 路径：本地墙钟时间舍入（可进位到 DAY → 自动跨日），再换算回 epoch。
        let Some(quantum_ns) = unit_ns.checked_mul(increment) else {
            return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid rounding increment"));
        };
        let Some(rounded_time) = round_instant_ns(time_ns as i128, quantum_ns, mode) else {
            return NativeResult::Err(oxide_runtime_api::error::create_range_error(
                vm,
                "ZonedDateTime outside supported range",
            ));
        };
        let Some(result) = local_to_epoch_ns(y, m, d, rounded_time as f64, offset_seconds) else {
            return NativeResult::Err(oxide_runtime_api::error::create_range_error(
                vm,
                "ZonedDateTime outside supported range",
            ));
        };
        result
    };

    if result_ns.unsigned_abs() > MAX_INSTANT_NS as u128 {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(
            vm,
            "ZonedDateTime outside supported range",
        ));
    }
    make_zoned_date_time(vm, result_ns, &time_zone_id, &calendar_id)
}

/// ZDT 字段 getter 宏：branding 后读本地分量，按选择函数取字段。
macro_rules! zoned_date_time_parts_getter {
    ($name:ident, $select:expr) => {
        pub fn $name<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
            let ptr = native_try!(receiver_obj(vm, args));
            let obj = unsafe { &*ptr };
            native_try!(ensure_zoned_date_time(vm, obj));
            let (year, month, day, time_ns) = native_try!(zoned_date_time_plain_parts(vm, obj));
            NativeResult::Ok(JsValue::float($select(year, month, day, time_ns) as f64))
        }
    };
}

/// ZDT epoch 除法 getter 宏：槽 0 按除数向下取整（负值 floor，仿 instant_epoch_*）。
macro_rules! zoned_date_time_epoch_getter {
    ($name:ident, $divisor:expr) => {
        pub fn $name<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
            let ptr = native_try!(receiver_obj(vm, args));
            let obj = unsafe { &*ptr };
            native_try!(ensure_zoned_date_time(vm, obj));
            let Some(epoch_ns) = get_instant_epoch_ns(obj) else {
                return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid ZonedDateTime"));
            };
            NativeResult::Ok(JsValue::float(epoch_ns.div_euclid($divisor) as f64))
        }
    };
}

/// ZDT 日期派生 getter 宏：本地日期转 chrono NaiveDate 后按闭包取值。
macro_rules! zoned_date_time_naive_getter {
    ($name:ident, $body:expr) => {
        pub fn $name<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
            let ptr = native_try!(receiver_obj(vm, args));
            let obj = unsafe { &*ptr };
            native_try!(ensure_zoned_date_time(vm, obj));
            let (year, month, day, _) = native_try!(zoned_date_time_plain_parts(vm, obj));
            let Some(date) = NaiveDate::from_ymd_opt(year, month, day) else {
                return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid date"));
            };
            NativeResult::Ok($body(&date))
        }
    };
}

/// ZDT 常量 getter 宏：仅做 branding，返回固定值。
macro_rules! zoned_date_time_brand_only_getter {
    ($name:ident, $value:expr) => {
        pub fn $name<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
            let ptr = native_try!(receiver_obj(vm, args));
            let obj = unsafe { &*ptr };
            native_try!(ensure_zoned_date_time(vm, obj));
            NativeResult::Ok($value)
        }
    };
}

// 墙钟字段 getter：本地日期分量直读。
zoned_date_time_parts_getter!(zoned_date_time_year, |y, _, _, _| y as f64);
zoned_date_time_parts_getter!(zoned_date_time_month, |_, m, _, _| m as f64);
zoned_date_time_parts_getter!(zoned_date_time_day, |_, _, d, _| d as f64);
zoned_date_time_parts_getter!(zoned_date_time_hour, |_, _, _, t| plain_time_components(t).0 as f64);
zoned_date_time_parts_getter!(zoned_date_time_minute, |_, _, _, t| plain_time_components(t).1 as f64);
zoned_date_time_parts_getter!(zoned_date_time_second, |_, _, _, t| plain_time_components(t).2 as f64);
zoned_date_time_parts_getter!(zoned_date_time_millisecond, |_, _, _, t| plain_time_components(t).3 as f64);
zoned_date_time_parts_getter!(zoned_date_time_microsecond, |_, _, _, t| plain_time_components(t).4 as f64);
zoned_date_time_parts_getter!(zoned_date_time_nanosecond, |_, _, _, t| plain_time_components(t).5 as f64);

// epoch 除法 getter：BigInt 除以秒/毫秒/微秒，负值向下取整。
zoned_date_time_epoch_getter!(zoned_date_time_epoch_seconds, 1_000_000_000);
zoned_date_time_epoch_getter!(zoned_date_time_epoch_milliseconds, 1_000_000);
zoned_date_time_epoch_getter!(zoned_date_time_epoch_microseconds, 1_000);

// 日期派生 getter：本地日期经 chrono NaiveDate 取周/年/月属性。
zoned_date_time_naive_getter!(zoned_date_time_day_of_week, |d: &NaiveDate| {
    JsValue::float((d.weekday().num_days_from_monday() + 1) as f64)
});
zoned_date_time_naive_getter!(zoned_date_time_day_of_year, |d: &NaiveDate| { JsValue::float(d.ordinal() as f64) });
zoned_date_time_naive_getter!(zoned_date_time_week_of_year, |d: &NaiveDate| {
    JsValue::float(d.iso_week().week() as f64)
});
zoned_date_time_naive_getter!(zoned_date_time_year_of_week, |d: &NaiveDate| {
    JsValue::float(d.iso_week().year() as f64)
});
zoned_date_time_naive_getter!(zoned_date_time_days_in_month, |d: &NaiveDate| {
    JsValue::float(days_in_month_iso(d.year(), d.month()) as f64)
});
zoned_date_time_naive_getter!(zoned_date_time_days_in_year, |d: &NaiveDate| {
    JsValue::float(if is_leap_year_iso(d.year()) { 366.0 } else { 365.0 })
});
zoned_date_time_naive_getter!(zoned_date_time_in_leap_year, |d: &NaiveDate| {
    JsValue::bool(is_leap_year_iso(d.year()))
});

// 常量 getter：ISO 日历下固定值，仅做 branding。
zoned_date_time_brand_only_getter!(zoned_date_time_days_in_week, JsValue::float(7.0));
zoned_date_time_brand_only_getter!(zoned_date_time_months_in_year, JsValue::float(12.0));
zoned_date_time_brand_only_getter!(zoned_date_time_era, JsValue::undefined());
zoned_date_time_brand_only_getter!(zoned_date_time_era_year, JsValue::undefined());

/// 读 ZDT 时区偏移（秒）：epoch 依赖查找（槽 0 epoch 秒 + 槽 1 时区名 → zone_offset_seconds）。
/// 调用方须先 ensure_zoned_date_time。
fn zoned_date_time_offset_seconds<H: VmHost>(vm: &mut H, obj: &JsObject) -> Result<i64, JsValue> {
    let Some(epoch_ns) = get_instant_epoch_ns(obj) else {
        return Err(oxide_runtime_api::error::create_range_error(vm, "invalid ZonedDateTime"));
    };
    let time_zone_id = to_string(obj.get_prop_at(1));
    zone_offset_seconds(&time_zone_id, epoch_ns.div_euclid(1_000_000_000) as i64)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid time zone"))
}

/// `Temporal.ZonedDateTime.prototype.offset`：由偏移秒数规范化为 `±HH:MM` 字符串（秒非零时 `±HH:MM:SS`）。
pub fn zoned_date_time_offset<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let offset_seconds = native_try!(zoned_date_time_offset_seconds(vm, obj));
    NativeResult::Ok(vm.new_string(&format_offset_seconds_text(offset_seconds)))
}

/// `Temporal.ZonedDateTime.prototype.offsetNanoseconds`：偏移秒数换算纳秒（f64 精确域内）。
pub fn zoned_date_time_offset_nanoseconds<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let offset_seconds = native_try!(zoned_date_time_offset_seconds(vm, obj));
    NativeResult::Ok(JsValue::float(offset_seconds as f64 * 1_000_000_000.0))
}

/// `Temporal.ZonedDateTime.prototype.getTimeZoneTransition(directionParam)`：
/// 查 next/previous 时间区 transition，返回 transition 纪元处的新 ZDT；
/// 固定偏移区与无 transition 返回 null。
///
/// # 步骤
/// 1. receiver branding；读槽 0（纪元）/1（时区）/2（日历）。
/// 2. directionParam：undefined → TypeError；字符串直接取值；对象读
///    direction 属性；其余原始值 → TypeError。
/// 3. GetDirectionOption：缺省/undefined → RangeError；ToString（Symbol →
///    TypeError）；非 next/previous → RangeError。
/// 4. 固定偏移区 → null。
/// 5. next 取严格大于当前纪元的 transition，previous 取严格小于的；
///    next 超上界（t > nsMaxInstant）或 previous 超下界（t < nsMinInstant）
///    或无 transition → null。
/// 6. make_zoned_date_time 收尾。
///
/// # 边界与前提
/// - 读序先于固定偏移判定（direction 读取在 IsOffsetTimeZoneIdentifier 之前）。
pub fn zoned_date_time_get_time_zone_transition<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let time_zone_id = to_string(obj.get_prop_at(1));
    let calendar = get_calendar_id(obj, 2);
    let Some(epoch_ns) = get_instant_epoch_ns(obj) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid ZonedDateTime"));
    };
    let direction_param = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    if direction_param.is_undefined() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "direction is required"));
    }
    // 读序：direction 先于固定偏移判定。字符串包装 bag 后取值即原串；
    // 对象走 Get（getter 可观察）。
    let direction_raw = if direction_param.is_string() {
        direction_param
    } else if direction_param.is_object() {
        let ptr = direction_param.as_js_object_ptr();
        if ptr.is_null() {
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(
                vm,
                "direction must be a string or an object",
            ));
        }
        let options = unsafe { &*ptr };
        native_try!(temporal_option_value(vm, options, direction_param, "direction"))
    } else {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "direction must be a string or an object",
        ));
    };
    let direction = if direction_raw.is_undefined() {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "direction is required"));
    } else {
        let value = native_try!(temporal_option_string(vm, direction_raw));
        if !matches!(value.as_str(), "next" | "previous") {
            return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid direction"));
        }
        value
    };
    // 固定偏移区：无 transition。
    if fixed_offset_seconds(&time_zone_id).is_some() {
        return NativeResult::Ok(JsValue::null());
    }
    let epoch_s = epoch_ns.div_euclid(1_000_000_000) as i64;
    let transition_s = if direction == "next" {
        tz_next_transition(&time_zone_id, epoch_s)
    } else {
        tz_prev_transition(&time_zone_id, epoch_s)
    };
    let Some(transition_s) = transition_s else {
        return NativeResult::Ok(JsValue::null());
    };
    let transition_ns = i128::from(transition_s) * 1_000_000_000;
    // 规范 11.1.3/11.1.4：next 要求 t ≤ nsMaxInstant，previous 要求 t ≥ nsMinInstant。
    if (direction == "next" && transition_ns > MAX_INSTANT_NS)
        || (direction == "previous" && transition_ns < -MAX_INSTANT_NS)
    {
        return NativeResult::Ok(JsValue::null());
    }
    make_zoned_date_time(vm, transition_ns, &time_zone_id, &calendar)
}

/// `Temporal.ZonedDateTime.prototype.monthCode`：ISO 日历下恒为 `M{month:02}` 补零格式。
pub fn zoned_date_time_month_code<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let (_, month, _, _) = native_try!(zoned_date_time_plain_parts(vm, obj));
    NativeResult::Ok(vm.new_string(&format!("M{month:02}")))
}

/// `Temporal.ZonedDateTime.prototype.hoursInDay`：当日与次日当地午夜差 / 小时，含 Instant 范围校验。
pub fn zoned_date_time_hours_in_day<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let (year, month, day, _) = native_try!(zoned_date_time_plain_parts(vm, obj));
    let offset_seconds = native_try!(zoned_date_time_offset_seconds(vm, obj));
    let today = native_try!(start_of_day_epoch_ns(year, month, day, offset_seconds)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid date")));
    let days = days_from_civil(i128::from(year), i128::from(month), i128::from(day));
    let tomorrow = native_try!(start_of_day_epoch_ns_by_days(days + 1, offset_seconds)
        .ok_or_else(|| oxide_runtime_api::error::create_range_error(vm, "invalid date")));
    NativeResult::Ok(JsValue::float((tomorrow - today) as f64 / 3_600_000_000_000.0))
}

/// 求本地日期在给定时区偏移下的当地午夜纪元纳秒（GetStartOfDay 语义），
/// 结果超出 Instant 范围时返回 None。
pub(crate) fn start_of_day_epoch_ns(year: i32, month: u32, day: u32, offset_seconds: i64) -> Option<i128> {
    start_of_day_epoch_ns_by_days(days_from_civil(i128::from(year), i128::from(month), i128::from(day)), offset_seconds)
}

/// 按日数直接算当地午夜（hoursInDay 的明日边界复用：days+1 不经 civil 回填）。
pub(crate) fn start_of_day_epoch_ns_by_days(days: i128, offset_seconds: i64) -> Option<i128> {
    let start = days
        .checked_mul(86_400_000_000_000)?
        .checked_sub(i128::from(offset_seconds) * 1_000_000_000)?;
    (start.unsigned_abs() <= MAX_INSTANT_NS as u128).then_some(start)
}

/// GetStartOfDay（规范 11.1.14）：当地日期首个有效墙历时刻的纪元纳秒。
///
/// # 步骤
/// 1. 枚举午夜候选集（GetPossibleEpochNanoseconds）：非空取首（固定偏移区候选唯一）。
/// 2. 候选集为空（午夜落 DST 间隙）：取间隙 transition 纪元 t——间隙
///    [t + oBefore, t + oAfter) 中首个有效墙历 t + oAfter 恰对应纪元 t。
///
/// # 边界与前提
/// - 不复用 start_of_day_epoch_ns（naive `days*DAY_NS - offset`，午夜落间隙时
///   返回 transition 前墙历，合规范错误）。
/// - 候选超 Instant 范围抛 OutOfInstantRange；transition 纪元超范围同理。
pub(crate) fn get_start_of_day_epoch_ns(
    time_zone: &str, year: i32, month: u32, day: u32,
) -> Result<i128, AddZonedError> {
    let candidates = get_possible_epoch_nanoseconds(time_zone, year, month, day, 0)?;
    if let Some(&first) = candidates.first() {
        return Ok(first);
    }
    let wall_ns = days_from_civil(i128::from(year), i128::from(month), i128::from(day)) * DAY_NS;
    let transition = tz_gap_transition_epoch(time_zone, wall_ns).ok_or(AddZonedError::OutOfDateTimeRange)?;
    let epoch = i128::from(transition) * 1_000_000_000;
    if epoch.unsigned_abs() > MAX_INSTANT_NS as u128 {
        return Err(AddZonedError::OutOfInstantRange);
    }
    Ok(epoch)
}

/// AddZonedDateTime 核心的错误分类（包装层统一转 RangeError）。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AddZonedError {
    /// 时区标识符未命中区表（fixed_offset_seconds 与区表均未命中）。
    InvalidTimeZone,
    /// 墙历日期时间越出 PlainDateTime 范围（±(10^8+1) 天，边界互斥）。
    OutOfDateTimeRange,
    /// 候选或最终纪元越出 Instant 范围（±MAX instant）。
    OutOfInstantRange,
    /// 日分量越界且 overflow = reject。
    DayOutOfRange,
    /// 年/月组合无效（历法无此月）。
    InvalidDate,
    /// 时间分量纳秒合计越界。
    OutOfTimeRange,
}

/// AddInstant（规范 8.5.5）：epoch 级加时间纳秒，做 Instant 范围检查。
pub(crate) fn add_instant(epoch_ns: i128, time_ns: i128) -> Result<i128, AddZonedError> {
    let result = epoch_ns.checked_add(time_ns).ok_or(AddZonedError::OutOfInstantRange)?;
    if result.unsigned_abs() > MAX_INSTANT_NS as u128 {
        return Err(AddZonedError::OutOfInstantRange);
    }
    Ok(result)
}

/// CalendarDateAdd（ISO 8601 日历）：日期叠加年/月/周/日（values 依次年/月/周/日）。
///
/// # 步骤
/// 1. 年/月推进（月末截断：constrain 钳到目标月末，reject 抛 DayOutOfRange）。
/// 2. 周*7 + 日推进。
pub(crate) fn calendar_date_add_iso(
    date: (i128, i128, i128), values: [i128; 4], constrain: bool,
) -> Result<(i128, i128, i128), AddZonedError> {
    let (years, months, weeks, days) = (values[0], values[1], values[2], values[3]);
    let total = date.0 * 12 + (date.1 - 1) + years * 12 + months;
    let ny = total.div_euclid(12);
    let nm = total.rem_euclid(12) + 1;
    let max_day = days_in_month(ny, nm).ok_or(AddZonedError::InvalidDate)?;
    let new_day = if date.2 > max_day {
        if constrain {
            max_day
        } else {
            return Err(AddZonedError::DayOutOfRange);
        }
    } else {
        date.2
    };
    Ok(add_days_iso((ny, nm, new_day), weeks * 7 + days))
}

/// GetPossibleEpochNanoseconds（规范 11.1.13）：墙历日期时间的全部候选纪元。
///
/// # 步骤
/// 1. 固定偏移区：偏移为常量，候选唯一（墙历按 UTC 解释减偏移），
///    平衡后日期过 CheckISODaysRange。
/// 2. IANA 区：named_zone_possible_epoch_ns 枚举候选集（重叠 2、间隙 0、无歧义 1）。
/// 3. 候选超 ±MAX instant 抛范围错。
pub(crate) fn get_possible_epoch_nanoseconds(
    time_zone: &str, year: i32, month: u32, day: u32, time_ns: i128,
) -> Result<Vec<i128>, AddZonedError> {
    let wall_ns = days_from_civil(i128::from(year), i128::from(month), i128::from(day))
        .checked_mul(DAY_NS)
        .and_then(|value| value.checked_add(time_ns))
        .ok_or(AddZonedError::OutOfDateTimeRange)?;
    if let Some(offset) = fixed_offset_seconds(time_zone) {
        // 固定偏移区：偏移恒定，候选唯一（BalanceISODateTime 语义）。
        let epoch = wall_ns
            .checked_sub(i128::from(offset) * 1_000_000_000)
            .ok_or(AddZonedError::OutOfDateTimeRange)?;
        if wall_ns.div_euclid(DAY_NS).unsigned_abs() > MAX_ISO_DAY as u128 {
            return Err(AddZonedError::OutOfDateTimeRange);
        }
        if epoch.unsigned_abs() > MAX_INSTANT_NS as u128 {
            return Err(AddZonedError::OutOfInstantRange);
        }
        return Ok(vec![epoch]);
    }
    let candidates = named_zone_possible_epoch_ns(time_zone, wall_ns).ok_or(AddZonedError::InvalidTimeZone)?;
    for &epoch in &candidates {
        if epoch.unsigned_abs() > MAX_INSTANT_NS as u128 {
            return Err(AddZonedError::OutOfInstantRange);
        }
    }
    Ok(candidates)
}

/// DisambiguatePossibleEpochNanoseconds（规范 11.1.12）：从候选集选唯一纪元。
///
/// # 步骤
/// 1. 1 候选 → 直接返回（含 reject，规范 2a 在 reject 判定之前）。
/// 2. 2 候选（重叠）→ compatible/earlier 取较早纪元，later 取较晚，reject 抛 RangeError。
/// 3. 0 候选（间隙）→ 按间隙前后偏移差平移墙历（earlier 反向、compatible/later 正向），
///    重枚举候选集后取首（earlier）/末（compatible、later）；reject 抛 RangeError。
pub(crate) fn disambiguate_possible_epoch_nanoseconds(
    time_zone: &str, iso_date: (i128, i128, i128), time_ns: i128, disambiguation: &str, candidates: &[i128],
) -> Result<i128, AddZonedError> {
    if !candidates.is_empty() {
        // 单候选（固定偏移区 / 无歧义墙历）：直接返回，含 reject 也不抛。
        if candidates.len() == 1 {
            return Ok(candidates[0]);
        }
        if disambiguation == "reject" {
            return Err(AddZonedError::OutOfDateTimeRange);
        }
        return Ok(if disambiguation == "later" {
            *candidates.last().unwrap()
        } else {
            candidates[0]
        });
    }
    // 0 候选（间隙）：按间隙前后偏移差平移墙历。
    if disambiguation == "reject" {
        return Err(AddZonedError::OutOfDateTimeRange);
    }
    let wall_ns = days_from_civil(iso_date.0, iso_date.1, iso_date.2) * DAY_NS + time_ns;
    let (offset_before, offset_after) = tz_gap_offsets(time_zone, wall_ns).ok_or(AddZonedError::OutOfDateTimeRange)?;
    let shift = i128::from(offset_after - offset_before) * 1_000_000_000;
    let shifted = wall_ns + if disambiguation == "earlier" { -shift } else { shift };
    let days = shifted.div_euclid(DAY_NS);
    let (year, month, day) = civil_from_days(days);
    let shifted_time = shifted.rem_euclid(DAY_NS);
    let shifted_candidates =
        get_possible_epoch_nanoseconds(time_zone, year as i32, month as u32, day as u32, shifted_time)?;
    if shifted_candidates.is_empty() {
        return Err(AddZonedError::OutOfDateTimeRange);
    }
    Ok(if disambiguation == "earlier" {
        shifted_candidates[0]
    } else {
        *shifted_candidates.last().unwrap()
    })
}

/// AddZonedDateTime（规范 6.5.5）核心：epoch 级叠加 duration。
///
/// # 步骤
/// 1. DateDurationSign = 0 快速路径：AddInstant 直接加时间部分。
/// 2. GetISODateTimeFor：墙历分量 = epoch + 区偏移（epoch 依赖查找）后拆日与时间，
///    墙历须过 PlainDateTime 范围。
/// 3. CalendarDateAdd：日期分量（y/m/w/d）按 constrain 语义叠加。
/// 4. 中间日期检查：(addedDate, 原 time) 过 PlainDateTime 范围。
/// 5. GetEpochNanosecondsFor(compatible)：固定偏移区单候选；IANA 区经
///    GetPossibleEpochNanoseconds + DisambiguatePossibleEpochNanoseconds。
/// 6. AddInstant：时间部分 epoch 级加，范围检查。
///
/// # 边界与前提
/// - 全程 i128 纳秒，不经 f64。
/// - calendar 参数透传（引擎仅 iso8601 日历）。
pub(crate) fn add_zoned_datetime_pure(
    epoch_ns: i128, time_zone: &str, _calendar: &str, values: &[f64; 10], constrain: bool,
) -> Result<i128, AddZonedError> {
    // 快速路径：无日期分量，时间部分 epoch 级加。
    if date_duration_sign(values) == 0 {
        let time_ns = duration_time_only_nanoseconds(values).ok_or(AddZonedError::OutOfTimeRange)?;
        return add_instant(epoch_ns, time_ns);
    }
    // GetISODateTimeFor：墙历分量。
    let iso = get_iso_date_time_for(time_zone, epoch_ns)?;
    let (year, month, day) = iso.date;
    let time_ns = iso.time_ns;
    if !valid_plain_date_time_range(year as i32, month as u32, day as u32, time_ns as f64) {
        return Err(AddZonedError::OutOfDateTimeRange);
    }
    // CalendarDateAdd：日期分量（constrain 钳月末，reject 抛错）。
    let added = calendar_date_add_iso(
        (year, month, day),
        [values[0] as i128, values[1] as i128, values[2] as i128, values[3] as i128],
        constrain,
    )?;
    // 中间日期检查（ISODateTimeWithinLimits）。
    if !valid_plain_date_time_range(added.0 as i32, added.1 as u32, added.2 as u32, time_ns as f64) {
        return Err(AddZonedError::OutOfDateTimeRange);
    }
    // GetEpochNanosecondsFor(compatible)。
    let candidates =
        get_possible_epoch_nanoseconds(time_zone, added.0 as i32, added.1 as u32, added.2 as u32, time_ns)?;
    let intermediate_ns =
        disambiguate_possible_epoch_nanoseconds(time_zone, added, time_ns, "compatible", &candidates)?;
    // AddInstant：时间部分（不含日分量，日分量已按日历叠加）epoch 级加。
    let time_ns = duration_time_only_nanoseconds(values).ok_or(AddZonedError::OutOfTimeRange)?;
    add_instant(intermediate_ns, time_ns)
}

/// AddZonedDateTime 的 VM 包装：核心错误统一转 RangeError。
pub(crate) fn add_zoned_datetime<H: VmHost>(
    vm: &mut H, epoch_ns: i128, time_zone: &str, calendar: &str, values: &[f64; 10], constrain: bool,
) -> Result<i128, JsValue> {
    add_zoned_datetime_pure(epoch_ns, time_zone, calendar, values, constrain)
        .map_err(|error| map_add_zoned_error(vm, error))
}

/// AddZonedError 到 JS RangeError 的映射（各 zoned 面 VM 包装共用）。
pub(crate) fn map_add_zoned_error<H: VmHost>(vm: &mut H, error: AddZonedError) -> JsValue {
    match error {
        AddZonedError::InvalidTimeZone => oxide_runtime_api::error::create_range_error(vm, "invalid time zone"),
        AddZonedError::OutOfDateTimeRange => oxide_runtime_api::error::create_range_error(vm, "invalid date-time"),
        AddZonedError::OutOfInstantRange => {
            oxide_runtime_api::error::create_range_error(vm, "ZonedDateTime outside supported range")
        }
        AddZonedError::DayOutOfRange => oxide_runtime_api::error::create_range_error(vm, "day out of range"),
        AddZonedError::InvalidDate => oxide_runtime_api::error::create_range_error(vm, "invalid date"),
        AddZonedError::OutOfTimeRange => oxide_runtime_api::error::create_range_error(vm, "duration is out of range"),
    }
}

/// DifferenceZonedDateTimeWithRounding 的 VM 包装：错误映射为 RangeError。
pub(crate) fn difference_zoned_datetime_with_rounding_vm<H: VmHost>(
    vm: &mut H, pair: ZonedPair, settings: DifferenceSettings,
) -> Result<InternalDuration, JsValue> {
    difference_zoned_datetime_with_rounding(pair, settings).map_err(|error| map_add_zoned_error(vm, error))
}

/// DifferenceZonedDateTimeWithTotal 的 VM 包装：错误映射为 RangeError。
pub(crate) fn difference_zoned_datetime_with_total_vm<H: VmHost>(
    vm: &mut H, pair: ZonedPair, unit: usize,
) -> Result<f64, JsValue> {
    difference_zoned_datetime_with_total(pair, unit).map_err(|error| map_add_zoned_error(vm, error))
}

/// GetISODateTimeFor（规范 11.1.10）：epoch 对应的墙历日期时间。
///
/// # 步骤
/// 1. 区偏移（epoch 依赖查找）加到 epoch 得墙历纳秒。
/// 2. 拆日与时间（欧几里得除，负 epoch 同样正确）。
///
/// # 边界与前提
/// - 时区名非法（不在区表且非固定偏移串）返回 InvalidTimeZone。
pub(crate) fn get_iso_date_time_for(time_zone: &str, epoch_ns: i128) -> Result<IsoDateTime, AddZonedError> {
    let offset_seconds = zone_offset_seconds(time_zone, epoch_ns.div_euclid(1_000_000_000) as i64)
        .ok_or(AddZonedError::InvalidTimeZone)?;
    let local_ns = epoch_ns + i128::from(offset_seconds) * 1_000_000_000;
    let days = local_ns.div_euclid(DAY_NS);
    let time_ns = local_ns.rem_euclid(DAY_NS);
    let (year, month, day) = civil_from_days(days);
    Ok(IsoDateTime {
        date: (year, month, day),
        time_ns,
    })
}

/// GetEpochNanosecondsFor（规范 11.1.11，compatible 消歧）：墙历日期时间的纪元。
///
/// # 步骤
/// 1. 候选集（固定偏移区单候选；IANA 区 0/1/2 候选）。
/// 2. compatible 消歧（重叠取早、间隙平移后取后侧）。
///
/// # 边界与前提
/// - 日期年份越出 i32 表示范围视为越界（候选换算无意义）。
/// - 候选超 Instant 范围或区表未命中返回对应错误。
pub(crate) fn get_epoch_nanos_for(
    time_zone: &str, date: (i128, i128, i128), time_ns: i128,
) -> Result<i128, AddZonedError> {
    if date.0 < i32::MIN as i128 || date.0 > i32::MAX as i128 {
        return Err(AddZonedError::OutOfDateTimeRange);
    }
    let candidates = get_possible_epoch_nanoseconds(time_zone, date.0 as i32, date.1 as u32, date.2 as u32, time_ns)?;
    disambiguate_possible_epoch_nanoseconds(time_zone, date, time_ns, "compatible", &candidates)
}

/// zoned 面纪元换算闭包工厂：候选日期 → (日期, time1) 的 GetEpochNanosecondsFor(compatible) 纪元。
fn zoned_epoch_of_date<'a>(time_zone: &'a str, time1_ns: i128) -> impl Fn((i128, i128, i128)) -> Result<i128, ()> + 'a {
    move |date| get_epoch_nanos_for(time_zone, date, time1_ns).map_err(|_| ())
}

/// 时间差纳秒的符号（-1/0/+1）。
fn time_duration_sign(ns: i128) -> i128 {
    if ns < 0 {
        -1
    } else if ns > 0 {
        1
    } else {
        0
    }
}

/// zoned 差值端点对：两个 epoch 加时区与日历（日历透传，引擎仅 iso8601）。
#[derive(Clone, Copy)]
pub(crate) struct ZonedPair<'a> {
    pub(crate) ns1: i128,
    pub(crate) ns2: i128,
    pub(crate) time_zone: &'a str,
    // 透传字段：引擎仅 iso8601 日历，差值计算不消费，保留以对齐规范签名。
    #[allow(dead_code)]
    pub(crate) calendar: &'a str,
}

/// DifferenceZonedDateTime（规范 6.5.6）：两个 epoch 的差，平衡后结果中无大于
/// largestUnit 的非零单位，计入日历 reckoning 与时区偏移变化。
///
/// # 步骤
/// 1. 同墙历日 → 纯时间差（ZeroDateDuration + 纳秒差）。
/// 2. dayCorrection 循环：按 sign 平移终点日期，经 GetEpochNanosecondsFor(compatible)
///    取候选点，直到时间差符号与总差符号相反。
/// 3. 日期部分按 CalendarDateUntil（largestUnit 与 day 取大者）分解。
///
/// # 边界与前提
/// - 全程 i128 纳秒；中间点时间取起点墙历时间（规范 (intermediateDate, startDT.Time)）。
/// - calendar 参数透传（引擎仅 iso8601 日历）。
pub(crate) fn difference_zoned_datetime(
    pair: ZonedPair, largest_unit: usize,
) -> Result<InternalDuration, AddZonedError> {
    let ns1 = pair.ns1;
    let ns2 = pair.ns2;
    let time_zone = pair.time_zone;
    if ns1 == ns2 {
        return Ok(InternalDuration { date: [0.0; 4], time_ns: 0 });
    }
    let start = get_iso_date_time_for(time_zone, ns1)?;
    let end = get_iso_date_time_for(time_zone, ns2)?;
    let start_date = start.date;
    let start_time = start.time_ns;
    let end_date = end.date;
    let end_time = end.time_ns;
    if compare_iso_date(start_date, end_date) == 0 {
        return Ok(InternalDuration {
            date: [0.0; 4],
            time_ns: ns2 - ns1,
        });
    }
    let sign = if ns2 - ns1 < 0 { 1 } else { -1 };
    let max_day_correction = if sign == -1 { 2 } else { 1 };
    let mut day_correction = 0_i128;
    let mut time_duration = end_time - start_time;
    if time_duration_sign(time_duration) == sign {
        day_correction += 1;
    }
    let mut success = false;
    let mut intermediate_date = end_date;
    while day_correction <= max_day_correction && !success {
        intermediate_date = add_days_iso(end_date, day_correction * sign);
        let intermediate_ns = get_epoch_nanos_for(time_zone, intermediate_date, start_time)?;
        time_duration = ns2 - intermediate_ns;
        if sign != time_duration_sign(time_duration) {
            success = true;
        }
        day_correction += 1;
    }
    if !success {
        return Err(AddZonedError::OutOfDateTimeRange);
    }
    let date_largest = largest_unit.min(3);
    let date_values = date_until_iso(start_date, intermediate_date, date_largest);
    Ok(InternalDuration {
        date: [date_values[0], date_values[1], date_values[2], date_values[3]],
        time_ns: time_duration,
    })
}

/// DifferenceZonedDateTimeWithRounding（规范 6.5.7）：两个 epoch 的差按设置取整。
///
/// # 步骤
/// 1. largestUnit 为时间单位 → DifferenceInstant（8.5.6：纳秒差按单位取整）。
/// 2. 否则 DifferenceZonedDateTime；smallestUnit 为 nanosecond 且 increment 为 1 时直接返回。
/// 3. 否则 RoundRelativeDuration（zoned 路由）。
///
/// # 边界与前提
/// - smallestUnit 不大于 largestUnit（调用方已校验）。
pub(crate) fn difference_zoned_datetime_with_rounding(
    pair: ZonedPair, settings: DifferenceSettings,
) -> Result<InternalDuration, AddZonedError> {
    let ns1 = pair.ns1;
    let ns2 = pair.ns2;
    let time_zone = pair.time_zone;
    let largest_unit = settings.largest_index;
    let increment = settings.increment;
    let smallest_unit = settings.smallest_index;
    let mode = settings.mode;
    if largest_unit >= 4 {
        let quantum = TIME_UNIT_NS[smallest_unit - 4]
            .checked_mul(increment)
            .ok_or(AddZonedError::OutOfTimeRange)?;
        let rounded = round_instant_difference(ns2 - ns1, quantum, mode).ok_or(AddZonedError::OutOfTimeRange)?;
        return Ok(InternalDuration {
            date: [0.0; 4],
            time_ns: rounded,
        });
    }
    let difference = difference_zoned_datetime(pair, largest_unit)?;
    if smallest_unit == 9 && increment == 1 {
        return Ok(difference);
    }
    let iso = get_iso_date_time_for(time_zone, ns1)?;
    round_relative_duration_zoned(difference, ns1, ns2, iso, time_zone, settings)
}

/// RoundRelativeDuration（规范 7.5.38）的 zoned 路由：日历单位（或 day）走日历
/// 窗口取整，时间单位走 NudgeToZonedTime；扩窗后进位到 largestUnit。
///
/// # 步骤
/// 1. 路由：smallestUnit 为日历单位或 day → NudgeToCalendarUnit（zoned 闭包）；
///    否则 NudgeToZonedTime。
/// 2. 扩窗且 smallestUnit 非 week → BubbleRelativeDuration（startUnit 取 smallestUnit 与 day 的较大者）。
fn round_relative_duration_zoned(
    difference: InternalDuration, origin_ns: i128, dest_ns: i128, iso: IsoDateTime, time_zone: &str,
    settings: DifferenceSettings,
) -> Result<InternalDuration, AddZonedError> {
    let largest_unit = settings.largest_index;
    let increment = settings.increment;
    let smallest_unit = settings.smallest_index;
    let mode = settings.mode;
    let values = difference.to_values();
    let sign = if internal_duration_sign(&values) < 0 { -1 } else { 1 };
    let iso_date = iso.date;
    let iso_time = iso.time_ns;
    let epoch_of_date = zoned_epoch_of_date(time_zone, iso_time);
    // zoned 面时区恒在场：irregular = smallestUnit 为日历单位或 day。
    let irregular = smallest_unit <= 3;
    let spec = RoundingSpec {
        increment,
        unit: smallest_unit,
        mode,
    };
    let (mut result, nudged_epoch, did_expand) = if irregular {
        let outcome = nudge_to_calendar_unit(sign, &values, origin_ns, dest_ns, iso_date, spec, &epoch_of_date)
            .map_err(|_| AddZonedError::OutOfDateTimeRange)?;
        (outcome.duration, outcome.nudged_epoch, outcome.did_expand)
    } else {
        nudge_to_zoned_time(sign, &values, iso, time_zone, spec)?
    };
    if did_expand && smallest_unit != 2 {
        let start_unit = smallest_unit.min(3);
        result =
            bubble_relative_duration(sign, result, nudged_epoch, iso_date, largest_unit, start_unit, &epoch_of_date)
                .map_err(|_| AddZonedError::OutOfDateTimeRange)?;
    }
    Ok(InternalDuration {
        date: [result[0], result[1], result[2], result[3]],
        time_ns: duration_time_only_nanoseconds(&result).ok_or(AddZonedError::OutOfTimeRange)?,
    })
}

/// NudgeToZonedTime（规范 7.5.35）：相对 zoned 起点按时间单位取整，计入日长
/// 可能非 24 小时（DST 日）的情形。
///
/// # 步骤
/// 1. start = CalendarDateAdd(constrain)；end = start 加 sign 天；两端点经
///    GetEpochNanosecondsFor(compatible) 换算，daySpan 天然含 DST 日长。
/// 2. 时间部分按 increment × 单位长度取整；越过日边界时记一天进位并重新取整余量。
///
/// # 边界与前提
/// - unit 为时间单位（时到纳秒）；day 单位走日历窗口路径，不进本函数。
fn nudge_to_zoned_time(
    sign: i128, values: &[f64; 10], iso: IsoDateTime, time_zone: &str, spec: RoundingSpec,
) -> Result<([f64; 10], i128, bool), AddZonedError> {
    let increment = spec.increment;
    let unit = spec.unit;
    let mode = spec.mode;
    let iso_date = iso.date;
    let iso_time = iso.time_ns;
    let time_ns = duration_time_only_nanoseconds(values).ok_or(AddZonedError::OutOfTimeRange)?;
    let start = calendar_date_add_iso(
        iso_date,
        [values[0] as i128, values[1] as i128, values[2] as i128, values[3] as i128],
        true,
    )?;
    let start_epoch = get_epoch_nanos_for(time_zone, start, iso_time)?;
    let end_epoch = get_epoch_nanos_for(time_zone, add_days_iso(start, sign), iso_time)?;
    let day_span = end_epoch - start_epoch;
    let quantum = TIME_UNIT_NS[unit - 4]
        .checked_mul(increment)
        .ok_or(AddZonedError::OutOfTimeRange)?;
    let mut rounded = round_instant_difference(time_ns, quantum, mode).ok_or(AddZonedError::OutOfTimeRange)?;
    let beyond = rounded - day_span;
    let (day_delta, nudged_epoch, did_round_beyond_day) = if time_duration_sign(beyond) != -sign {
        rounded = round_instant_difference(beyond, quantum, mode).ok_or(AddZonedError::OutOfTimeRange)?;
        (sign, end_epoch + rounded, true)
    } else {
        (0, start_epoch + rounded, false)
    };
    let mut result = *values;
    result[3] = (values[3] as i128 + day_delta) as f64;
    let time_values = plain_time_components_signed(rounded);
    for index in 0..6 {
        result[4 + index] = time_values[index] as f64;
    }
    Ok((result, nudged_epoch, did_round_beyond_day))
}

/// DifferenceZonedDateTimeWithTotal（规范 6.5.8）：两个 epoch 的差以 unit 计的总量。
///
/// # 步骤
/// 1. unit 为时间单位 → TotalTimeDuration 快路径（纳秒差直接除单位长度）。
/// 2. 否则 DifferenceZonedDateTime + TotalRelativeDuration。
pub(crate) fn difference_zoned_datetime_with_total(pair: ZonedPair, unit: usize) -> Result<f64, AddZonedError> {
    let ns1 = pair.ns1;
    let ns2 = pair.ns2;
    let time_zone = pair.time_zone;
    if unit >= 4 {
        let difference = ns2 - ns1;
        return Ok(difference as f64 / TIME_UNIT_NS[unit - 4] as f64);
    }
    let difference = difference_zoned_datetime(pair, unit)?;
    let iso = get_iso_date_time_for(time_zone, ns1)?;
    total_relative_duration(&difference, ns1, ns2, iso, time_zone, unit)
}

/// TotalRelativeDuration（规范 7.5.39）：时长以 unit 计的总量，相对起点折算。
///
/// # 步骤
/// 1. unit 为日历单位或（时区在场且 unit 为 day）→ NudgeToCalendarUnit
///    （increment = 1、trunc）取 [[Total]]。
/// 2. 否则 TotalTimeDuration（24h 日折算，zoned 面不可达）。
fn total_relative_duration(
    difference: &InternalDuration, origin_ns: i128, dest_ns: i128, iso: IsoDateTime, time_zone: &str, unit: usize,
) -> Result<f64, AddZonedError> {
    let values = difference.to_values();
    // zoned 面时区恒在场：unit ≤ day 恒走日历窗口路径。
    if unit <= 3 {
        let sign = if internal_duration_sign(&values) < 0 { -1 } else { 1 };
        let iso_date = iso.date;
        let iso_time = iso.time_ns;
        let epoch_of_date = zoned_epoch_of_date(time_zone, iso_time);
        let spec = RoundingSpec {
            increment: 1,
            unit,
            mode: InstantRoundingMode::Trunc,
        };
        let outcome = nudge_to_calendar_unit(sign, &values, origin_ns, dest_ns, iso_date, spec, &epoch_of_date)
            .map_err(|_| AddZonedError::OutOfDateTimeRange)?;
        return Ok(outcome.total);
    }
    let time_ns = duration_time_only_nanoseconds(&values).ok_or(AddZonedError::OutOfTimeRange)?;
    let with_days = time_ns
        .checked_add((values[3] as i128) * DAY_NS)
        .ok_or(AddZonedError::OutOfTimeRange)?;
    Ok(with_days as f64 / TIME_UNIT_NS[unit - 4] as f64)
}

/// ZDT add/subtract 核心：读 receiver 槽后经 add_zoned_datetime 核心叠加 duration。
///
/// # 步骤
/// 1. branding + 槽 0 epoch / 槽 1 时区 / 槽 2 日历。
/// 2. duration_like_values 归一 + temporal_overflow 解析（读序：duration → options）。
/// 3. 按 sign 取反分量后调核心，make_zoned_date_time 保时区/日历槽。
///
/// # 边界与前提
/// - duration 全 0 → 值不变的新对象（blank-duration 语义，由核心快速路径保持）。
fn zoned_date_time_apply_duration<H: VmHost>(vm: &mut H, args: &[u8], sign: i64) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let Some(epoch_ns) = get_instant_epoch_ns(obj) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid ZonedDateTime"));
    };
    let time_zone_id = to_string(obj.get_prop_at(1));
    let val = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let raw_values = match duration_like_values(vm, val) {
        Ok(values) => values,
        Err(error) => return NativeResult::Err(error),
    };
    let constrain = match temporal_overflow(vm, args) {
        Ok(constrain) => constrain,
        Err(error) => return NativeResult::Err(error),
    };
    // add/subtract：按 sign 取反分量（零分量保持零）。
    let values =
        std::array::from_fn(|index| if raw_values[index] == 0.0 { 0.0 } else { raw_values[index] * sign as f64 });
    let calendar_id = get_calendar_id(obj, 2);
    let epoch = native_try!(add_zoned_datetime(vm, epoch_ns, &time_zone_id, &calendar_id, &values, constrain));
    make_zoned_date_time(vm, epoch, &time_zone_id, &calendar_id)
}

/// `Temporal.ZonedDateTime.prototype.add(durationLike, options)`。
pub fn zoned_date_time_add<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    zoned_date_time_apply_duration(vm, args, 1)
}

/// `Temporal.ZonedDateTime.prototype.subtract(durationLike, options)`。
pub fn zoned_date_time_subtract<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    zoned_date_time_apply_duration(vm, args, -1)
}

/// `Temporal.ZonedDateTime.prototype.toInstant()`：直读纪元槽构造 Instant，零时区换算。
///
/// # 边界与前提
/// - 纪元槽非 BigInt 值（品牌对象被篡改）→ RangeError。
pub fn zoned_date_time_to_instant<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let Some(epoch_ns) = get_instant_epoch_ns(obj) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid ZonedDateTime"));
    };
    make_instant(vm, epoch_ns)
}

/// `Temporal.ZonedDateTime.prototype.toPlainDate()`：本地日期分量 + 日历槽传播。
///
/// # 边界与前提
/// - 本地分量经 zoned_date_time_plain_parts 换算：时区槽解析失败或日期时间越界 → RangeError。
pub fn zoned_date_time_to_plain_date<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let (year, month, day, _) = native_try!(zoned_date_time_plain_parts(vm, obj));
    make_plain_date(vm, year, month, day, &get_calendar_id(obj, 2))
}

/// `Temporal.ZonedDateTime.prototype.toPlainDateTime()`：本地全分量 + 日历槽传播。
///
/// # 边界与前提
/// - 本地分量经 zoned_date_time_plain_parts 换算：时区槽解析失败或日期时间越界 → RangeError。
pub fn zoned_date_time_to_plain_date_time<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let (year, month, day, time_ns) = native_try!(zoned_date_time_plain_parts(vm, obj));
    make_plain_date_time(vm, year, month, day, time_ns, &get_calendar_id(obj, 2))
}

/// `Temporal.ZonedDateTime.prototype.toPlainTime()`：本地时间分量（PlainTime 无日历槽）。
///
/// # 边界与前提
/// - 本地分量经 zoned_date_time_plain_parts 换算：时区槽解析失败或日期时间越界 → RangeError。
pub fn zoned_date_time_to_plain_time<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let (_, _, _, time_ns) = native_try!(zoned_date_time_plain_parts(vm, obj));
    make_plain_time(vm, time_ns)
}

/// `Temporal.ZonedDateTime.prototype.startOfDay()`：当地午夜 ZDT，时区/日历槽保留。
///
/// # 边界与前提
/// - 当地午夜换算委托 start_of_day_epoch_ns（含 Instant 范围校验），越界 → RangeError。
pub fn zoned_date_time_start_of_day<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let ptr = native_try!(receiver_obj(vm, args));
    let obj = unsafe { &*ptr };
    native_try!(ensure_zoned_date_time(vm, obj));
    let (year, month, day, _) = native_try!(zoned_date_time_plain_parts(vm, obj));
    let offset_seconds = native_try!(zoned_date_time_offset_seconds(vm, obj));
    let Some(epoch_ns) = start_of_day_epoch_ns(year, month, day, offset_seconds) else {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(vm, "invalid date"));
    };
    make_zoned_date_time(vm, epoch_ns, &to_string(obj.get_prop_at(1)), &get_calendar_id(obj, 2))
}
