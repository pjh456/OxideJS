//! 时区数据源：timezone_provider 内嵌 tzdb（jiff-tzdb 快照，含完整链接表）。
//! 规范名经 CompiledNormalizer，偏移、候选集与 transition 经 CompiledTzdbProvider。
//! ±HH:MM 固定偏移串由 JS 薄层（common::fixed_offset_seconds）处理。
//!
//! 关键约定：
//! - 数据版本为 jiff-tzdb 内嵌快照（tzdata 2026f），链接名（US/Pacific、Asia/Calcutta
//!   等）由 normalizer 的链接表解析，与数据同源。
//! - 偏移一律以秒存（i64），保亚分钟精度（LMT、Lord Howe 半小时 DST 等）。
//! - 闰秒不建模：Temporal 时间线为连续纳秒轴。

use std::sync::LazyLock;

use temporal::provider::{
    CandidateEpochNanoseconds, GapEntryOffsets, TimeZoneId, TimeZoneProvider, TransitionDirection,
};
use timezone_provider::{
    provider::IsoDateTime, provider::TimeZoneNormalizer, tzif::CompiledTzdbProvider, CompiledNormalizer,
};

use super::common::{civil_from_days, fixed_offset_seconds};

const DAY_NS: i128 = 86_400_000_000_000;

static TZ_PROVIDER: LazyLock<CompiledTzdbProvider> = LazyLock::new(CompiledTzdbProvider::default);

/// 全局编译 tzdb provider（duration/instant 的 round 等无墙历路径共用）。
pub(crate) fn tz_provider() -> &'static CompiledTzdbProvider {
    &TZ_PROVIDER
}

/// IANA 区名（含链接）解析为 provider 的 TimeZoneId；快照缺名走兜底表。
fn zone_id(name: &str) -> Option<TimeZoneId> {
    if let Ok(id) = TZ_PROVIDER.get(name.as_bytes()) {
        return Some(id);
    }
    TZ_PROVIDER.get(fallback_canonical(name)?.as_bytes()).ok()
}

/// 墙历纳秒（按 UTC 解释）拆 provider IsoDateTime。
fn wall_iso_date_time(wall_ns: i128) -> IsoDateTime {
    let days = wall_ns.div_euclid(DAY_NS);
    let (year, month, day) = civil_from_days(days);
    let time_ns = wall_ns.rem_euclid(DAY_NS);
    IsoDateTime {
        year: year as i32,
        month: month as u8,
        day: day as u8,
        hour: (time_ns / 3_600_000_000_000) as u8,
        minute: (time_ns % 3_600_000_000_000 / 60_000_000_000) as u8,
        second: (time_ns % 60_000_000_000 / 1_000_000_000) as u8,
        millisecond: (time_ns % 1_000_000_000 / 1_000_000) as u16,
        microsecond: (time_ns % 1_000_000 / 1_000) as u16,
        nanosecond: (time_ns % 1_000) as u16,
    }
}

/// 快照缺名或未折的链接，兜底到全量 tzdata 的规范名。Etc/Ignored 快照未收录；
/// Europe/Bratislava 快照收录但链接表不折，Temporal 折 Prague，Intl 主标识保留原名。
const SNAPSHOT_MISSING_LINKS: &[(&str, &str)] = &[("Etc/Ignored", "Etc/UTC"), ("Europe/Bratislava", "Europe/Prague")];

/// 快照缺失链接的兜底规范名（ASCII 大小写不敏感）。
fn fallback_canonical(name: &str) -> Option<&'static str> {
    SNAPSHOT_MISSING_LINKS
        .iter()
        .find(|(alias, _)| alias.eq_ignore_ascii_case(name))
        .map(|(_, canonical)| *canonical)
}

/// 按 IANA 区名（含链接，ASCII 大小写不敏感）查规范区名。
///
/// # 步骤
/// 1. 兜底表优先（快照缺名或未折的链接）。
/// 2. CompiledNormalizer 大小写不敏感索引取 normalized id。
/// 3. 链接表折规范名（只折一层）。
/// 4. 取规范名（&'static str，来自内嵌只读表）。
pub fn tz_canonical_name(name: &str) -> Option<&'static str> {
    if let Some(canonical) = fallback_canonical(name) {
        return Some(canonical);
    }
    if let Ok(id) = CompiledNormalizer.normalized(name.as_bytes()) {
        if let Ok(canonical) = CompiledNormalizer.canonicalized(id) {
            if let Ok(ident) = CompiledNormalizer.identifier(canonical) {
                return Some(ident);
            }
        }
    }
    None
}

/// ASCII 大小写不敏感的 Intl timeZone 选项主标识（ECMA-402 AvailableNamedTimeZoneIdentifiers）：
/// 保留链接名，大小写修正后返回标识本身，不折到链接目标。Europe/Bratislava 快照收录但
/// 链接表不折，硬编码返原名。Temporal 面另走 tz_canonical_name 折 Prague。
pub fn tz_canonical_name_ci(name: &str) -> Option<&'static str> {
    if name.eq_ignore_ascii_case("Europe/Bratislava") {
        return Some("Europe/Bratislava");
    }
    if let Ok(id) = CompiledNormalizer.normalized(name.as_bytes()) {
        if let Ok(ident) = CompiledNormalizer.identifier(id) {
            return Some(ident);
        }
    }
    fallback_canonical(name)
}

/// 查某区在 `epoch_s`（纪元秒）生效的 UTC 偏移（秒）。
///
/// # 边界与前提
/// - 早于首个 transition 取 LMT（provider 的 first-offset 语义）。
/// - 晚于末个 transition 取 POSIX TZ 串偏移。
pub(crate) fn tz_offset_seconds(zone: &str, epoch_s: i64) -> Option<i64> {
    let id = zone_id(zone)?;
    let offset = TZ_PROVIDER
        .transition_nanoseconds_for_utc_epoch_nanoseconds(id, i128::from(epoch_s) * 1_000_000_000)
        .ok()?;
    Some(offset.0)
}

/// 统一时区偏移查找（epoch 依赖）：固定偏移区（数值偏移串）走快速路径恒返常量，
/// IANA 区走 provider。
pub fn zone_offset_seconds(zone: &str, epoch_s: i64) -> Option<i64> {
    if let Some(offset) = fixed_offset_seconds(zone) {
        return Some(offset);
    }
    tz_offset_seconds(zone, epoch_s)
}

/// GetNamedTimeZoneEpochNanoseconds（规范 14.6.3，宿主定义）：墙历时刻的全部候选纪元。
///
/// # 边界与前提
/// - 区名未命中返回 `None`（调用方决定错误）。
/// - 重叠 = 2 个、间隙 = 0 个、无歧义 = 1 个，升序。
pub(crate) fn named_zone_possible_epoch_ns(zone: &str, wall_ns: i128) -> Option<Vec<i128>> {
    let id = zone_id(zone)?;
    let candidates = TZ_PROVIDER
        .candidate_nanoseconds_for_local_epoch_nanoseconds(id, wall_iso_date_time(wall_ns))
        .ok()?;
    Some(candidates.as_slice().iter().map(|candidate| candidate.ns.0).collect())
}

/// 墙历 0 候选（落 DST 间隙）时的间隙信息；非间隙返回 `None`。
fn tz_gap(zone: &str, wall_ns: i128) -> Option<GapEntryOffsets> {
    let id = zone_id(zone)?;
    let candidates = TZ_PROVIDER
        .candidate_nanoseconds_for_local_epoch_nanoseconds(id, wall_iso_date_time(wall_ns))
        .ok()?;
    match candidates {
        CandidateEpochNanoseconds::Zero(gap) => Some(gap),
        _ => None,
    }
}

/// 找 0 候选墙历所落间隙的前后偏移（秒）。
pub(crate) fn tz_gap_offsets(zone: &str, wall_ns: i128) -> Option<(i64, i64)> {
    let gap = tz_gap(zone, wall_ns)?;
    Some((gap.offset_before.0, gap.offset_after.0))
}

/// 找 0 候选墙历所落间隙的 transition 纪元秒。
pub(crate) fn tz_gap_transition_epoch(zone: &str, wall_ns: i128) -> Option<i64> {
    let gap = tz_gap(zone, wall_ns)?;
    Some(gap.transition_epoch.0.div_euclid(1_000_000_000) as i64)
}

/// 判断 `name` 是否为可接受的 IANA 区名（含链接，快照缺名走兜底表）。
#[allow(dead_code)]
pub(crate) fn tz_is_iana_zone(name: &str) -> bool {
    CompiledNormalizer.normalized(name.as_bytes()).is_ok() || fallback_canonical(name).is_some()
}

/// 查 `epoch_s` 之后（严格大于）的下一个 transition 纪元秒。
#[allow(dead_code)]
pub(crate) fn tz_next_transition(zone: &str, epoch_s: i64) -> Option<i64> {
    tz_transition(zone, epoch_s, TransitionDirection::Next)
}

/// 查 `epoch_s` 之前（严格小于）的上一个 transition 纪元秒。
#[allow(dead_code)]
pub(crate) fn tz_prev_transition(zone: &str, epoch_s: i64) -> Option<i64> {
    tz_transition(zone, epoch_s, TransitionDirection::Previous)
}

fn tz_transition(zone: &str, epoch_s: i64, direction: TransitionDirection) -> Option<i64> {
    let id = zone_id(zone)?;
    let transition = TZ_PROVIDER
        .get_time_zone_transition(id, i128::from(epoch_s) * 1_000_000_000, direction)
        .ok()??;
    Some(transition.0.div_euclid(1_000_000_000) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_york_1883_lmt_transition() {
        // 1883 LMT transition（最早 transition，1970 年前，亚分钟 LMT -04:56:02）。
        assert_eq!(tz_offset_seconds("America/New_York", -2717650800 - 1), Some(-17762));
        assert_eq!(tz_offset_seconds("America/New_York", -2717650800), Some(-18000));
    }

    #[test]
    fn monrovia_sub_minute_offset() {
        // 亚分钟偏移 -00:44:30；1970-01-01T12:00-00:44:30 对应纪元 45870 秒。
        assert_eq!(tz_offset_seconds("Africa/Monrovia", 45870), Some(-2670));
        assert_eq!(tz_offset_seconds("Africa/Monrovia", 0), Some(-2670));
    }

    #[test]
    fn niue_sub_minute_lmt_transition() {
        // 1952-10-15T23:59:59-11:19:40（亚分钟 LMT -11:19:40 → -11:20:00）。
        assert_eq!(tz_offset_seconds("Pacific/Niue", -543069620 - 1), Some(-40780));
        assert_eq!(tz_offset_seconds("Pacific/Niue", -543069620), Some(-40800));
    }

    #[test]
    fn apia_2011_skip_day() {
        // 2011-12-30 跳变（24 小时日）：-10:00 → +14:00。
        assert_eq!(tz_offset_seconds("Pacific/Apia", 1325239200 - 1), Some(-36000));
        assert_eq!(tz_offset_seconds("Pacific/Apia", 1325239200), Some(50400));
    }

    #[test]
    fn vancouver_2000_dst_start() {
        // 2000-04-02 DST 开始（23 小时日）：-08:00 → -07:00。
        assert_eq!(tz_offset_seconds("America/Vancouver", 954669600 - 1), Some(-28800));
        assert_eq!(tz_offset_seconds("America/Vancouver", 954669600), Some(-25200));
    }

    #[test]
    fn lord_howe_half_hour_dst() {
        // 半小时 DST：+10:30 → +11:00。
        assert_eq!(tz_offset_seconds("Australia/Lord_Howe", 941297400 - 1), Some(37800));
        assert_eq!(tz_offset_seconds("Australia/Lord_Howe", 941297400), Some(39600));
    }

    #[test]
    fn casey_2010_revert_to_utc8() {
        // 2010-03-05 02:00（+11:00 当地）一次性回到 +08:00，源表为一次性日期而非循环规则。
        assert_eq!(tz_offset_seconds("Antarctica/Casey", 1267714800 - 1), Some(39600));
        assert_eq!(tz_offset_seconds("Antarctica/Casey", 1267714800), Some(28800));
    }

    #[test]
    fn riyadh_and_paris_lmt() {
        // 1850 年 Riyadh LMT +03:06:52；1800 年 Paris LMT +00:09:21。
        assert_eq!(tz_offset_seconds("Asia/Riyadh", -3786825600), Some(11212));
        assert_eq!(tz_offset_seconds("Europe/Paris", -5364662400), Some(561));
    }

    #[test]
    fn legacy_alias_hits() {
        // 链接名命中 normalizer 链接表或兜底表，偏移与规范名目标一致。
        assert_eq!(tz_offset_seconds("Asia/Calcutta", 0), tz_offset_seconds("Asia/Kolkata", 0));
        assert_eq!(tz_offset_seconds("Asia/Katmandu", 0), tz_offset_seconds("Asia/Kathmandu", 0));
        assert_eq!(tz_offset_seconds("Etc/Ignored", 0), tz_offset_seconds("Etc/UTC", 0));
        assert_eq!(tz_offset_seconds("Europe/Bratislava", 0), tz_offset_seconds("Europe/Prague", 0));
        assert_eq!(tz_canonical_name("Asia/Calcutta"), Some("Asia/Kolkata"));
        assert_eq!(tz_canonical_name("Europe/Bratislava"), Some("Europe/Prague"));
        assert!(tz_is_iana_zone("Asia/Calcutta"));
        assert!(tz_is_iana_zone("Etc/Ignored"));
        assert!(tz_is_iana_zone("Europe/Bratislava"));
    }

    #[test]
    fn invalid_zone_returns_none() {
        // 非法区名返回 None。
        assert_eq!(tz_offset_seconds("Not/AZone", 0), None);
        assert!(!tz_is_iana_zone("Not/AZone"));
        assert_eq!(tz_next_transition("Not/AZone", 0), None);
        assert_eq!(tz_prev_transition("Not/AZone", 0), None);
    }

    #[test]
    fn next_and_prev_transition() {
        // transition 前后边界。
        assert_eq!(tz_next_transition("Pacific/Apia", 1325239200 - 1), Some(1325239200));
        assert_eq!(tz_prev_transition("Pacific/Apia", 1325239200), Some(1316872800));
        assert_eq!(tz_prev_transition("Pacific/Apia", -2445424384), None);
        assert_eq!(tz_next_transition("Etc/UTC", 0), None);
    }

    #[test]
    fn canonical_name_case_insensitive() {
        // 大小写不敏感：Temporal 折规范名，Intl 保留链接主标识。
        assert_eq!(tz_canonical_name_ci("euROpe/DUBLIn"), Some("Europe/Dublin"));
        assert_eq!(tz_canonical_name("AMERICA/New_York"), Some("America/New_York"));
        // Intl 主标识保留链接名，不折目标。
        assert_eq!(tz_canonical_name_ci("Europe/Bratislava"), Some("Europe/Bratislava"));
        assert_eq!(tz_canonical_name_ci("euROpe/BRATISLAVA"), Some("Europe/Bratislava"));
        assert_eq!(tz_canonical_name_ci("australia/canberra"), Some("Australia/Canberra"));
        assert_eq!(tz_canonical_name_ci("Etc/UCT"), Some("Etc/UCT"));
        assert_eq!(tz_canonical_name_ci("Etc/GMT0"), Some("Etc/GMT0"));
        // 同一输入 Temporal 面折 Prague。
        assert_eq!(tz_canonical_name("Europe/Bratislava"), Some("Europe/Prague"));
    }
}
