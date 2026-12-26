//! 日历层：temporal::Calendar（icu_calendar 全套）薄封装。
//!
//! 只做历法字段与 ISO 日期的双向换算和字段查询。对象存储约定不变：
//! PlainDate 等对象槽位恒存 ISO 年/月/日，日历 ID 决定 getter 如何解释该 ISO
//! 日期；from 路径把历法字段换算成 ISO 后入槽。
//!
//! 月编号约定：数值月即序月（hebrew 闰年 Adar I 为 6、Adar II 为 7、Elul 为 13；
//! chinese 闰月为 M05L、序月 6）。monthCode 与序月的换算见 leap_month_shape。

use temporal::fields::CalendarFields;
use temporal::options::Overflow;
use temporal::Calendar;
use temporal::PlainDate;

use super::common::civil_from_days;

const DAY_NS: i128 = 86_400_000_000_000;

/// 日历 ID 转 temporal::Calendar；未知 ID 回落 ISO（白名单已在上游过滤）。
fn calendar(id: &str) -> Calendar {
    id.parse().unwrap_or(Calendar::ISO)
}

/// 历法日期（年, 序月, 日）→ ISO 年/月/日。
///
/// # 步骤
/// 1. temporal::Calendar::date_from_fields 按序月解析（month 字段即序月）。
/// 2. 取 ISO 纪元日（epoch_ns_for_utc 为当日午夜 UTC），换算回 ISO 年月日。
pub(crate) fn cal_to_iso(cal_id: &str, year: i128, month: u32, day: u32) -> Option<(i32, u32, u32)> {
    let cal = calendar(cal_id);
    let fields = CalendarFields {
        year: Some(year as i32),
        month: Some(month as u8),
        day: Some(day as u8),
        ..CalendarFields::new()
    };
    let date = cal.date_from_fields(fields, Overflow::Reject).ok()?;
    let days = date.epoch_ns_for_utc().0.div_euclid(DAY_NS);
    let (y, m, d) = civil_from_days(days);
    Some((y as i32, m as u32, d as u32))
}

/// ISO 年/月/日 → (历法年, 数值月, 日)。
pub(crate) fn iso_to_cal(cal_id: &str, year: i32, month: u32, day: u32) -> Option<(i128, u32, u32)> {
    let date = PlainDate::new(year, month as u8, day as u8, calendar(cal_id)).ok()?;
    Some((date.year() as i128, date.month() as u32, date.day() as u32))
}

/// 历法年首日（序月 1 月 1 日）的 ISO 年月日。
fn cal_year_start(cal_id: &str, year: i128) -> Option<(i32, u32, u32)> {
    cal_to_iso(cal_id, year, 1, 1)
}

/// 历法年是否闰年（hebrew 19 年周期 3、6、8、11、14、17、19 闰）。
pub(crate) fn cal_is_leap(cal_id: &str, year: i128) -> bool {
    let Some((iso_year, iso_month, iso_day)) = cal_year_start(cal_id, year) else {
        return false;
    };
    PlainDate::new(iso_year, iso_month as u8, iso_day as u8, calendar(cal_id))
        .map(|date| date.in_leap_year())
        .unwrap_or(false)
}

/// 历法年长（天）。
pub(crate) fn cal_year_length(cal_id: &str, year: i128) -> i128 {
    let Some((iso_year, iso_month, iso_day)) = cal_year_start(cal_id, year) else {
        return 365;
    };
    PlainDate::new(iso_year, iso_month as u8, iso_day as u8, calendar(cal_id))
        .map(|date| date.days_in_year() as i128)
        .unwrap_or(365)
}

/// 历法某序月的月长（天）。
pub(crate) fn cal_days_in_month(cal_id: &str, year: i128, month: u32) -> i128 {
    let Some((iso_year, iso_month, iso_day)) = cal_to_iso(cal_id, year, month, 1) else {
        return 30;
    };
    PlainDate::new(iso_year, iso_month as u8, iso_day as u8, calendar(cal_id))
        .map(|date| date.days_in_month() as i128)
        .unwrap_or(30)
}

/// 历法年内的月数（hebrew 平年 12、闰年 13）。
pub(crate) fn cal_months_in_year(cal_id: &str, year: i128) -> i128 {
    let Some((iso_year, iso_month, iso_day)) = cal_year_start(cal_id, year) else {
        return 12;
    };
    PlainDate::new(iso_year, iso_month as u8, iso_day as u8, calendar(cal_id))
        .map(|date| date.months_in_year() as i128)
        .unwrap_or(12)
}

/// 历法绝对月索引（年 1 月 1 为 0），含闰月。
pub(crate) fn cal_absolute_month(cal_id: &str, year: i128, month: u32) -> i128 {
    let mut total = 0i128;
    for y in 1..year {
        total += cal_months_in_year(cal_id, y);
    }
    total + month as i128 - 1
}

/// 序月 → 数值月：数值月即序月，恒等映射。越界返回 None。
pub(crate) fn cal_number_from_ordinal(cal_id: &str, year: i128, number: u32) -> Option<u32> {
    let max = cal_months_in_year(cal_id, year);
    (1..=max as u32).contains(&number).then_some(number)
}

/// 闰月形制：(闰月 monthCode, 被闰月顶高的数值月起点)。无闰月的历法返回 None。
fn leap_month_shape(cal_id: &str) -> Option<(&'static str, u32)> {
    match cal_id {
        "hebrew" | "chinese" => Some(("M05L", 6)),
        "dangi" => Some(("M04L", 5)),
        _ => None,
    }
}

/// monthCode → 序月：M01-M12 按闰月形制顶高；闰月码（hebrew/chinese M05L、
/// dangi M04L）仅闰年合法。非法返回 None。
pub(crate) fn cal_ordinal_from_month_code(cal_id: &str, year: i128, code: &str) -> Option<u32> {
    let number: u32 = code.get(1..3)?.parse().ok()?;
    if code.ends_with('L') {
        let (leap_code, _) = leap_month_shape(cal_id)?;
        return (code == leap_code && cal_is_leap(cal_id, year)).then_some(number + 1);
    }
    if !(1..=12).contains(&number) {
        return None;
    }
    let bump = leap_month_shape(cal_id).is_some_and(|(_, base)| cal_is_leap(cal_id, year) && number >= base);
    Some(number + bump as u32)
}

/// 序月 → monthCode：闰月序月为闰月码，其余为 M{数值月:02}。
pub(crate) fn cal_month_code(cal_id: &str, year: i128, month: u32) -> String {
    let is_leap = cal_is_leap(cal_id, year);
    if let Some((leap_code, base)) = leap_month_shape(cal_id) {
        if is_leap && month == base {
            return leap_code.to_string();
        }
    }
    let bump = leap_month_shape(cal_id).is_some_and(|(_, base)| is_leap && month >= base);
    format!("M{:02}", month - bump as u32)
}

/// 历法纪元（hebrew 恒 "am"）；无纪元历法返回 None。
pub(crate) fn cal_era(cal_id: &str, year: i32, month: u32, day: u32) -> Option<String> {
    let date = PlainDate::new(year, month as u8, day as u8, calendar(cal_id)).ok()?;
    date.era().map(|era| era.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iso(cal_id: &str, year: i128, month: u32, day: u32) -> (i32, u32, u32) {
        cal_to_iso(cal_id, year, month, day).unwrap()
    }

    // 锚点：Tishrei 1 年 3760 应为周六（ICU4X 同款测试向量）。
    #[test]
    fn test_epoch_3760_saturday() {
        assert_eq!(iso("hebrew", 3760, 1, 1), (-1, 8, 28));
    }

    // 锚点：Rosh Hashanah 5785 = 2024-10-03（周四），5784 = 2023-09-16（周六），
    // 5786 = 2025-09-23（周二）。
    #[test]
    fn test_rosh_hashanah_anchors() {
        assert_eq!(iso("hebrew", 5784, 1, 1), (2023, 9, 16));
        assert_eq!(iso("hebrew", 5785, 1, 1), (2024, 10, 3));
        assert_eq!(iso("hebrew", 5786, 1, 1), (2025, 9, 23));
    }

    // 双向换算自洽（语料年份区间）。
    #[test]
    fn test_roundtrip() {
        for h_year in [0, 1, 5, 10, 3700, 5781, 5782, 5783, 5784, 5785, 5800] {
            let months = cal_months_in_year("hebrew", h_year);
            for month in 1..=months {
                let dim = cal_days_in_month("hebrew", h_year, month as u32) as u32;
                let (y, m, d) = iso("hebrew", h_year, month as u32, dim);
                let (hy, hm, hd) = iso_to_cal("hebrew", y, m, d).unwrap();
                assert_eq!((hy, hm, hd), (h_year, month as u32, dim), "year {h_year} month {month}");
            }
        }
    }

    // 年长取值合法（语料 validKeviahSymbols 的 6 种年长）。
    #[test]
    fn test_year_lengths_valid() {
        for year in 3700..=5800 {
            let len = cal_year_length("hebrew", year);
            assert!(matches!(len, 353 | 354 | 355 | 383 | 384 | 385), "year {year} -> {len}");
        }
    }

    // 语料 basic-hebrew 5783（平年）逐月长度。
    #[test]
    fn test_month_lengths_5783() {
        let expected = [30, 30, 30, 29, 30, 29, 30, 29, 30, 29, 30, 29];
        for (index, &len) in expected.iter().enumerate() {
            let month = (index + 1) as u32;
            assert_eq!(cal_days_in_month("hebrew", 5783, month), len as i128, "month {month}");
        }
        assert_eq!(cal_months_in_year("hebrew", 5783), 12);
        assert!(!cal_is_leap("hebrew", 5783));
    }

    // 语料 leap-year-hebrew 5784（闰年）逐月长度。
    #[test]
    fn test_month_lengths_5784() {
        let expected = [30, 29, 29, 29, 30, 30, 29, 30, 29, 30, 29, 30, 29];
        for (index, &len) in expected.iter().enumerate() {
            let month = (index + 1) as u32;
            assert_eq!(cal_days_in_month("hebrew", 5784, month), len as i128, "month {month}");
        }
        assert_eq!(cal_months_in_year("hebrew", 5784), 13);
        assert!(cal_is_leap("hebrew", 5784));
    }

    // 语料 calc-epoch-year-hebrew：年 0..10 的 Cheshvan / Kislev 月长。
    #[test]
    fn test_epoch_years_cheshvan_kislev() {
        let cheshvan = [29, 30, 30, 29, 29, 30, 30, 29, 29, 30, 29];
        let kislev = [30, 30, 30, 29, 30, 30, 30, 30, 29, 30, 30];
        for (year, (c, k)) in cheshvan.iter().zip(kislev.iter()).enumerate() {
            assert_eq!(cal_days_in_month("hebrew", year as i128, 2), *c as i128, "year {year}");
            assert_eq!(cal_days_in_month("hebrew", year as i128, 3), *k as i128, "year {year}");
        }
    }

    // 月码映射（闰年 5784 / 平年 5783）。
    #[test]
    fn test_month_code_mapping() {
        assert_eq!(cal_month_code("hebrew", 5784, 6), "M05L");
        assert_eq!(cal_month_code("hebrew", 5784, 7), "M06");
        assert_eq!(cal_month_code("hebrew", 5784, 13), "M12");
        assert_eq!(cal_ordinal_from_month_code("hebrew", 5784, "M05L"), Some(6));
        assert_eq!(cal_ordinal_from_month_code("hebrew", 5784, "M06"), Some(7));
        assert_eq!(cal_ordinal_from_month_code("hebrew", 5784, "M12"), Some(13));
        assert_eq!(cal_ordinal_from_month_code("hebrew", 5784, "M13"), None);
        assert_eq!(cal_month_code("hebrew", 5783, 6), "M06");
        assert_eq!(cal_month_code("hebrew", 5783, 12), "M12");
        assert_eq!(cal_ordinal_from_month_code("hebrew", 5783, "M06"), Some(6));
        assert_eq!(cal_ordinal_from_month_code("hebrew", 5783, "M05L"), None);
        assert_eq!(cal_ordinal_from_month_code("hebrew", 5783, "M12"), Some(12));
    }

    // ICU4X 测试向量：ISO ↔ hebrew 双向换算。
    #[test]
    fn test_icu4x_vectors() {
        type Vector = ((i32, u32, u32), (i128, u32, u32));
        let cases: [Vector; 6] = [
            ((2021, 1, 10), (5781, 4, 26)),
            ((2021, 9, 10), (5782, 1, 4)),
            ((2022, 2, 10), (5782, 6, 9)),
            ((2022, 3, 10), (5782, 7, 7)),
            ((2022, 10, 10), (5783, 1, 15)),
            ((2022, 12, 25), (5783, 4, 1)),
        ];
        for ((iy, im, id), (hy, hm, hd)) in cases {
            assert_eq!(iso("hebrew", hy, hm, hd), (iy, im, id), "hebrew {hy}-{hm}-{hd}");
            assert_eq!(iso_to_cal("hebrew", iy, im, id), Some((hy, hm, hd)), "iso {iy}-{im}-{id}");
        }
    }

    // 闰月形制：chinese 闰月 M05L 顶高数值月 6 起；dangi 闰月 M04L 顶高 5 起。
    #[test]
    fn test_leap_month_shapes() {
        assert_eq!(cal_month_code("chinese", 2023, 6), "M05L");
        assert_eq!(cal_ordinal_from_month_code("chinese", 2023, "M06"), Some(7));
        assert_eq!(cal_month_code("dangi", 2023, 5), "M04L");
        assert_eq!(cal_ordinal_from_month_code("dangi", 2023, "M05"), Some(6));
        // 无闰月历法：M 码恒等。
        assert_eq!(cal_month_code("persian", 1402, 6), "M06");
        assert_eq!(cal_ordinal_from_month_code("persian", 1402, "M06"), Some(6));
    }

    // 纪元：hebrew 恒 "am"；ISO 无纪元。
    #[test]
    fn test_era() {
        assert_eq!(cal_era("hebrew", 2024, 9, 16), Some("am".to_string()));
        assert_eq!(cal_era("iso8601", 2024, 9, 16), None);
    }
}
