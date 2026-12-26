//! temporal crate 与 Temporal 对象属性槽的互转层。
//!
//! 槽位约定：Instant 槽 0 存纪元纳秒 BigInt；Duration 槽 0-9 依次存
//! years/months/weeks/days/hours/minutes/seconds/milliseconds/microseconds/
//! nanoseconds 十个 f64；Plain* 以 f64 存日期时间分量，字符串槽存日历 id。
//! 解析、选项归一、receiver 校验与错误文案留在各类型模块，这里只做数值换算。

use oxide_runtime_api::VmHost;
use oxide_types::value::JsValue;
use temporal::options::{
    DifferenceSettings as TemporalDifferenceSettings, RoundingIncrement, RoundingMode, RoundingOptions, Unit,
};
use temporal::{Calendar, Duration, Instant, PlainDate, PlainDateTime, PlainTime, PlainYearMonth, TemporalResult};

use super::difference::DifferenceSettings;
use super::instant::InstantRoundingMode;

/// 单位索引层级：0=year 1=month 2=week 3=day 4=hour 5=minute 6=second
/// 7=millisecond 8=microsecond 9=nanosecond。
pub(crate) fn unit_from_index(index: usize) -> Option<Unit> {
    match index {
        0 => Some(Unit::Year),
        1 => Some(Unit::Month),
        2 => Some(Unit::Week),
        3 => Some(Unit::Day),
        4 => Some(Unit::Hour),
        5 => Some(Unit::Minute),
        6 => Some(Unit::Second),
        7 => Some(Unit::Millisecond),
        8 => Some(Unit::Microsecond),
        9 => Some(Unit::Nanosecond),
        _ => None,
    }
}

/// 单位名转 temporal Unit，复数与单数同映射。
pub(crate) fn unit_from_value(value: &str) -> Option<Unit> {
    match value {
        "year" | "years" => Some(Unit::Year),
        "month" | "months" => Some(Unit::Month),
        "week" | "weeks" => Some(Unit::Week),
        "day" | "days" => Some(Unit::Day),
        "hour" | "hours" => Some(Unit::Hour),
        "minute" | "minutes" => Some(Unit::Minute),
        "second" | "seconds" => Some(Unit::Second),
        "millisecond" | "milliseconds" => Some(Unit::Millisecond),
        "microsecond" | "microseconds" => Some(Unit::Microsecond),
        "nanosecond" | "nanoseconds" => Some(Unit::Nanosecond),
        _ => None,
    }
}

/// Instant 差值与舍入的私有索引层级：0=hour … 5=nanosecond。
pub(crate) fn instant_unit_from_index(index: usize) -> Option<Unit> {
    unit_from_index(index + 4)
}

pub(crate) fn rounding_mode_from(mode: InstantRoundingMode) -> RoundingMode {
    match mode {
        InstantRoundingMode::Ceil => RoundingMode::Ceil,
        InstantRoundingMode::Expand => RoundingMode::Expand,
        InstantRoundingMode::Floor => RoundingMode::Floor,
        InstantRoundingMode::HalfCeil => RoundingMode::HalfCeil,
        InstantRoundingMode::HalfEven => RoundingMode::HalfEven,
        InstantRoundingMode::HalfExpand => RoundingMode::HalfExpand,
        InstantRoundingMode::HalfFloor => RoundingMode::HalfFloor,
        InstantRoundingMode::HalfTrunc => RoundingMode::HalfTrunc,
        InstantRoundingMode::Trunc => RoundingMode::Trunc,
    }
}

/// 差值设置转 temporal：单位、增量与模式都已由调用方校验归一。
pub(crate) fn difference_settings(
    settings: &DifferenceSettings, unit_map: fn(usize) -> Option<Unit>,
) -> TemporalDifferenceSettings {
    let mut out = TemporalDifferenceSettings::default();
    out.largest_unit = unit_map(settings.largest_index);
    out.smallest_unit = unit_map(settings.smallest_index);
    out.increment = RoundingIncrement::try_new(settings.increment as u32).ok();
    out.rounding_mode = Some(rounding_mode_from(settings.mode));
    out
}

/// 舍入设置转 temporal：smallestUnit 必填，largestUnit 由调用方决定缺省。
pub(crate) fn rounding_options(
    largest: Option<Unit>, smallest: Unit, increment: i128, mode: InstantRoundingMode,
) -> RoundingOptions {
    let mut options = RoundingOptions::default();
    options.largest_unit = largest;
    options.smallest_unit = Some(smallest);
    options.rounding_mode = Some(rounding_mode_from(mode));
    options.increment = RoundingIncrement::try_new(increment as u32).ok();
    options
}

/// 日历 id 转 temporal Calendar。
pub(crate) fn calendar(id: &str) -> TemporalResult<Calendar> {
    id.parse::<Calendar>()
}

/// temporal 错误统一映射为调用方给定的 RangeError 文案。
pub(crate) fn map_temporal<H: VmHost, T>(vm: &mut H, result: TemporalResult<T>, message: &str) -> Result<T, JsValue> {
    result.map_err(|_| oxide_runtime_api::error::create_range_error(vm, message))
}

/// 十个 f64 槽转 temporal Duration。分量须已是整数且在可表示范围内。
pub(crate) fn duration_from_slots(values: &[f64; 10]) -> TemporalResult<Duration> {
    Duration::new(
        values[0] as i64,
        values[1] as i64,
        values[2] as i64,
        values[3] as i64,
        values[4] as i64,
        values[5] as i64,
        values[6] as i64,
        values[7] as i64,
        values[8] as i128,
        values[9] as i128,
    )
}

/// temporal Duration 转回十个 f64 槽。
pub(crate) fn duration_to_slots(duration: &Duration) -> [f64; 10] {
    [
        duration.years() as f64,
        duration.months() as f64,
        duration.weeks() as f64,
        duration.days() as f64,
        duration.hours() as f64,
        duration.minutes() as f64,
        duration.seconds() as f64,
        duration.milliseconds() as f64,
        duration.microseconds() as f64,
        duration.nanoseconds() as f64,
    ]
}

/// 纪元纳秒转 Instant。
pub(crate) fn instant(epoch_ns: i128) -> TemporalResult<Instant> {
    Instant::try_new(epoch_ns)
}

/// (year, month, day) 三元转 PlainDate。
pub(crate) fn plain_date(date: (i128, i128, i128), calendar_id: &str) -> TemporalResult<PlainDate> {
    PlainDate::new(date.0 as i32, date.1 as u8, date.2 as u8, calendar(calendar_id)?)
}

/// 一天内纳秒拆 (hour, minute, second, ms, us, ns)。
pub(crate) fn time_components(total_ns: i128) -> (u8, u8, u8, u16, u16, u16) {
    let hour_ns: i128 = 3_600_000_000_000;
    let minute_ns: i128 = 60_000_000_000;
    let hour = (total_ns / hour_ns) as u8;
    let minute = (total_ns % hour_ns / minute_ns) as u8;
    let second = (total_ns % minute_ns / 1_000_000_000) as u8;
    let rem = total_ns % 1_000_000_000;
    let ms = (rem / 1_000_000) as u16;
    let us = (rem % 1_000_000 / 1_000) as u16;
    let ns = (rem % 1_000) as u16;
    (hour, minute, second, ms, us, ns)
}

/// (year, month, day, time_ns) 转 PlainDateTime。
pub(crate) fn plain_date_time(
    date: (i128, i128, i128), time_ns: i128, calendar_id: &str,
) -> TemporalResult<PlainDateTime> {
    let (hour, minute, second, ms, us, ns) = time_components(time_ns);
    PlainDateTime::new(
        date.0 as i32,
        date.1 as u8,
        date.2 as u8,
        hour,
        minute,
        second,
        ms,
        us,
        ns,
        calendar(calendar_id)?,
    )
}

/// (year, month, reference_day) 转 PlainYearMonth。
pub(crate) fn plain_year_month(
    year: i32, month: u8, reference_day: u8, calendar_id: &str,
) -> TemporalResult<PlainYearMonth> {
    PlainYearMonth::new(year, month, Some(reference_day), calendar(calendar_id)?)
}

/// 一天内纳秒转 PlainTime。
pub(crate) fn plain_time(total_ns: i128) -> TemporalResult<PlainTime> {
    let (hour, minute, second, ms, us, ns) = time_components(total_ns);
    PlainTime::new(hour, minute, second, ms, us, ns)
}
