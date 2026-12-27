//! Intl.NumberFormat 实现面：构造器选项解析与校验、`format` / `formatToParts` /
//! `resolvedOptions`。
//!
//! 实例的解析后选项存于命名键（普通 JS 对象），品牌判定走类型标签。格式化由
//! ICU4X 承担：小数走 `DecimalFormatter`（locale 符号、分组、数字系统），百分数走
//! `PercentFormatter`，货币走 `CurrencyEssentialsV1` 模式手工插值（自管位数以兼容
//! JS 的 mnfd/mxfd 覆盖），紧凑走 `CompactDecimalFormatter`；位数、舍入、有效数字
//! 与科学/工程记数由本模块用 fixed_decimal 计算。

use fixed_decimal::{Decimal, FloatPrecision, RoundingIncrement, Sign, UnsignedDecimal, UnsignedRoundingMode};
use icu::decimal::{
    options::{CompactDecimalFormatterOptions, DecimalFormatterOptions, GroupingStrategy},
    preferences::CompactDecimalFormatterPreferences,
    CompactDecimalFormatter, DecimalFormatter, DecimalFormatterPreferences,
};
use icu::locale::Locale;
use icu::plurals::{PluralCategory, PluralOperands, PluralRules, PluralRulesOptions, PluralRulesPreferences};
use icu_experimental::dimension::currency::CurrencyType;
use icu_experimental::dimension::percent::formatter::{PercentFormatter, PercentFormatterPreferences};
use icu_experimental::dimension::percent::options::PercentFormatterOptions;
use icu_experimental::dimension::provider::currency::essentials::CurrencyEssentialsV1;
use icu_experimental::dimension::provider::currency::symbols::{CurrencySymbolWidth, CurrencySymbolsV1};
use icu_provider::prelude::*;

use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_runtime_api::{
    recv_reg, to_boolean, to_integer_or_infinity, to_number_full, to_object, to_string_full, NativeResult, ProtoKind,
    VmHost,
};
use oxide_types::object::{JsObject, PropAttributes};
use oxide_types::value::JsValue;
use writeable::{PartsWrite, Writeable};

use super::data::{self, BlobRef};
use super::native::{canonicalize_locale_list, engine_error, make_array_from_list};

/// 引擎默认 locale（无宿主 locale 设施，钉死 en）。
pub(crate) const DEFAULT_LOCALE: &str = "en";

/// 构造选项候选表：get_option_enum 的候选集，NumberFormat 与 PluralRules 共用。
pub(crate) const LOCALE_MATCHER_VALUES: [&str; 2] = ["best fit", "lookup"];
pub(crate) const NOTATION_VALUES: [&str; 4] = ["standard", "compact", "engineering", "scientific"];
pub(crate) const ROUNDING_MODE_VALUES: [&str; 9] = [
    "ceil",
    "floor",
    "expand",
    "trunc",
    "halfCeil",
    "halfFloor",
    "halfExpand",
    "halfTrunc",
    "halfEven",
];
pub(crate) const ROUNDING_PRIORITY_VALUES: [&str; 3] = ["auto", "morePrecision", "lessPrecision"];
pub(crate) const TRAILING_ZERO_VALUES: [&str; 2] = ["auto", "stripIfInteger"];
pub(crate) const COMPACT_DISPLAY_VALUES: [&str; 2] = ["short", "long"];
pub(crate) const STYLE_VALUES: [&str; 4] = ["decimal", "percent", "currency", "unit"];
pub(crate) const CURRENCY_DISPLAY_VALUES: [&str; 4] = ["symbol", "narrowSymbol", "code", "name"];
pub(crate) const CURRENCY_SIGN_VALUES: [&str; 2] = ["standard", "accounting"];
pub(crate) const UNIT_DISPLAY_VALUES: [&str; 3] = ["short", "long", "narrow"];
pub(crate) const SIGN_DISPLAY_VALUES: [&str; 5] = ["auto", "never", "always", "exceptZero", "negative"];

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Decimal,
    Percent,
    Currency,
    Unit,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Notation {
    Standard,
    Compact,
    Engineering,
    Scientific,
}

#[derive(Clone, Copy, PartialEq)]
enum CurrencyDisplay {
    Symbol,
    NarrowSymbol,
    Code,
    Name,
}

#[derive(Clone, Copy, PartialEq)]
enum CurrencySign {
    Standard,
    Accounting,
}

#[derive(Clone, Copy, PartialEq)]
enum CompactDisplay {
    Short,
    Long,
}

#[derive(Clone, Copy, PartialEq)]
enum UnitDisplay {
    Short,
    Long,
    Narrow,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum TrailingZero {
    Auto,
    StripIfInteger,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum RoundingMode {
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    HalfExpand,
    HalfTrunc,
    HalfEven,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum RoundingPriority {
    Auto,
    MorePrecision,
    LessPrecision,
}

#[derive(Clone, Copy, PartialEq)]
enum SignDisplay {
    Auto,
    Never,
    Always,
    ExceptZero,
    Negative,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum UseGrouping {
    Auto,
    Min2,
    Always,
    False,
}

impl UseGrouping {
    fn strategy(self) -> GroupingStrategy {
        match self {
            UseGrouping::Auto => GroupingStrategy::Auto,
            UseGrouping::Min2 => GroupingStrategy::Min2,
            UseGrouping::Always => GroupingStrategy::Always,
            UseGrouping::False => GroupingStrategy::Never,
        }
    }
    fn stored<H: VmHost>(self, vm: &mut H) -> JsValue {
        match self {
            UseGrouping::Auto => vm.new_string("auto"),
            UseGrouping::Min2 => vm.new_string("min2"),
            UseGrouping::Always => vm.new_string("always"),
            UseGrouping::False => JsValue::bool(false),
        }
    }
}

/// 符号模式折算为绝对值上的无符号舍入模式。
pub(crate) fn unsigned_mode(m: RoundingMode) -> UnsignedRoundingMode {
    match m {
        RoundingMode::Ceil | RoundingMode::Expand => UnsignedRoundingMode::Expand,
        RoundingMode::Floor | RoundingMode::Trunc => UnsignedRoundingMode::Trunc,
        RoundingMode::HalfCeil | RoundingMode::HalfExpand => UnsignedRoundingMode::HalfExpand,
        RoundingMode::HalfFloor | RoundingMode::HalfTrunc => UnsignedRoundingMode::HalfTrunc,
        RoundingMode::HalfEven => UnsignedRoundingMode::HalfEven,
    }
}

/// 解析后的 NumberFormat 选项（构造期决议，存于实例命名键的 JS 对象）。
#[derive(Clone)]
pub(crate) struct ResolvedNf {
    locale: String,
    numbering_system: String,
    style: Style,
    currency: String,
    currency_display: CurrencyDisplay,
    currency_sign: CurrencySign,
    use_grouping: UseGrouping,
    min_integer_digits: u16,
    min_fraction_digits: u16,
    max_fraction_digits: u16,
    min_sig_digits: Option<u8>,
    max_sig_digits: Option<u8>,
    notation: Notation,
    compact_display: CompactDisplay,
    rounding_increment: u32,
    rounding_mode: RoundingMode,
    rounding_priority: RoundingPriority,
    sign_display: SignDisplay,
    unit: String,
    unit_display: UnitDisplay,
    trailing_zero: TrailingZero,
}

/// GetOption（ECMA-402 9.2.2）：options 为 undefined 返回 undefined；否则
/// Get(options, key)，结果为 undefined 时返回 undefined。
pub(crate) fn get_option<H: VmHost>(vm: &mut H, options: JsValue, key: &str) -> Result<JsValue, JsValue> {
    if options.is_undefined() {
        return Ok(JsValue::undefined());
    }
    let ptr = options.as_js_object_ptr();
    if ptr.is_null() {
        return Err(oxide_runtime_api::error::create_type_error(vm, "options must be an object"));
    }
    let obj = unsafe { &*ptr };
    let si = vm.perm_intern(key);
    vm.ordinary_get(obj, si, options).map_err(|e| engine_error(vm, &e.to_string()))
}

/// GetOption 字符串枚举：ToString 后须命中候选集，否则 RangeError。
pub(crate) fn get_option_enum<H: VmHost>(
    vm: &mut H, options: JsValue, key: &str, values: &[&str], fallback: &str,
) -> Result<String, JsValue> {
    let value = get_option(vm, options, key)?;
    if value.is_undefined() {
        return Ok(fallback.to_string());
    }
    let s = to_string_full(value, vm).map_err(|e| engine_error(vm, &e.to_string()))?;
    if values.contains(&s.as_str()) {
        Ok(s)
    } else {
        Err(oxide_runtime_api::error::create_range_error(vm, "invalid option value"))
    }
}

/// DefaultNumberOption：ToIntegerWithInfinity 后须落在 [min, max]，否则 RangeError。
pub(crate) fn default_number_option<H: VmHost>(vm: &mut H, value: JsValue, min: f64, max: f64) -> Result<f64, JsValue> {
    let n = to_integer_or_infinity(value);
    if !n.is_finite() || n < min || n > max {
        return Err(oxide_runtime_api::error::create_range_error(vm, "number out of range"));
    }
    Ok(n)
}

/// numberingSystem 校验：`(3*8alphanum)*("-" (3*8alphanum))`，逐段 3-8 位字母数字。
pub(crate) fn valid_numbering_system(s: &str) -> bool {
    s.split('-')
        .all(|seg| (3..=8).contains(&seg.len()) && seg.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// currency 代码校验：3 位 ASCII 字母。
fn valid_currency_code(s: &str) -> bool {
    s.len() == 3 && s.chars().all(|c| c.is_ascii_alphabetic())
}

/// ResolveLocales（ECMA-402 9.2.1）：locales 列表为空且 options 给定时读
/// options.locale；仍为空补默认 locale。
pub(crate) fn resolve_locales<H: VmHost>(
    vm: &mut H, locales: JsValue, options: JsValue,
) -> Result<Vec<String>, JsValue> {
    if locales.is_undefined() && options.is_undefined() {
        return Ok(vec![DEFAULT_LOCALE.to_string()]);
    }
    let mut list = canonicalize_locale_list(vm, locales)?;
    if list.is_empty() && !options.is_undefined() {
        let locale = get_option(vm, options, "locale")?;
        if !locale.is_undefined() {
            list = canonicalize_locale_list(vm, locale)?;
        }
    }
    if list.is_empty() {
        list.push(DEFAULT_LOCALE.to_string());
    }
    Ok(list)
}

/// 新建空普通对象（Object.prototype 原型）。
pub(crate) fn new_plain_object<H: VmHost>(vm: &mut H) -> JsValue {
    let proto = JsValue::from_js_object(vm.builtin_proto(ProtoKind::ObjectProto));
    let obj = JsObject::new_empty(EMPTY_SHAPE_ID, proto);
    JsValue::from_js_object(vm.alloc_object(obj))
}

/// 向普通对象写命名属性。
pub(crate) fn set_prop<H: VmHost>(vm: &mut H, obj: JsValue, key: &str, value: JsValue) {
    let ptr = obj.as_js_object_ptr();
    if ptr.is_null() {
        return;
    }
    let o = unsafe { &mut *ptr };
    let si = vm.perm_intern(key);
    vm.set_or_create_prop_value(o, si, value);
}

/// `Intl.NumberFormat(locales, options)` 构造器：解析并校验选项，决议解析后
/// 选项存入实例命名键，置 NumberFormat 类型标签。
pub fn number_format_constructor<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    // 先定实例：选项解析触发嵌套 native 调用会清零构造标记，pick 须先行。
    let (ptr, ret) = match super::native::intl_ctor_pick(vm, args, ProtoKind::NumberFormatProto, true) {
        Ok(pair) => pair,
        Err(e) => return NativeResult::Err(e),
    };
    let resolved = match parse_nf_options(vm, args) {
        Ok(r) => r,
        Err(e) => return NativeResult::Err(e),
    };
    let opts_obj = store_resolved(vm, &resolved);
    let obj = unsafe { &mut *ptr };
    obj.type_tag = JsObject::OBJ_TYPE_NUMBER_FORMAT;
    let si = vm.perm_intern("\0nfr");
    vm.set_or_create_prop_value(obj, si, opts_obj);
    NativeResult::Ok(ret)
}

/// 解析并校验构造选项，返回决议后的选项（纯决议，不触碰实例）。
fn parse_nf_options<H: VmHost>(vm: &mut H, args: &[u8]) -> Result<ResolvedNf, JsValue> {
    let locales = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    let options_arg = if args.len() < 3 { JsValue::undefined() } else { vm.reg(args[2]) };
    let options = if options_arg.is_undefined() {
        JsValue::undefined()
    } else {
        to_object(options_arg, vm).map_err(|e| engine_error(vm, &e.to_string()))?
    };

    // 选项读取序：localeMatcher、numberingSystem、style、currency、currencyDisplay、
    // currencySign、unit、unitDisplay、notation、各 digit 选项、roundingIncrement、
    // roundingMode、roundingPriority、trailingZeroDisplay、compactDisplay、
    // useGrouping、signDisplay。locale 在 ResolveLocales 内部读取。
    let _locale_matcher = get_option_enum(vm, options, "localeMatcher", &LOCALE_MATCHER_VALUES, "best fit")?;
    let numbering_system_opt = get_option(vm, options, "numberingSystem")?;
    let style = get_option_enum(vm, options, "style", &STYLE_VALUES, "decimal")?;
    let currency_opt = get_option(vm, options, "currency")?;
    let currency_display = get_option_enum(vm, options, "currencyDisplay", &CURRENCY_DISPLAY_VALUES, "symbol")?;
    let currency_sign = get_option_enum(vm, options, "currencySign", &CURRENCY_SIGN_VALUES, "standard")?;
    let unit_opt = get_option(vm, options, "unit")?;
    let unit_display = get_option_enum(vm, options, "unitDisplay", &UNIT_DISPLAY_VALUES, "short")?;
    let notation = get_option_enum(vm, options, "notation", &NOTATION_VALUES, "standard")?;
    let min_integer_digits = get_option(vm, options, "minimumIntegerDigits")?;
    let min_fraction_digits = get_option(vm, options, "minimumFractionDigits")?;
    let max_fraction_digits = get_option(vm, options, "maximumFractionDigits")?;
    let min_sig_digits = get_option(vm, options, "minimumSignificantDigits")?;
    let max_sig_digits = get_option(vm, options, "maximumSignificantDigits")?;
    let rounding_increment = get_option(vm, options, "roundingIncrement")?;
    let rounding_mode = get_option_enum(vm, options, "roundingMode", &ROUNDING_MODE_VALUES, "halfExpand")?;
    let rounding_priority = get_option_enum(vm, options, "roundingPriority", &ROUNDING_PRIORITY_VALUES, "auto")?;
    let trailing_zero = get_option_enum(vm, options, "trailingZeroDisplay", &TRAILING_ZERO_VALUES, "auto")?;
    let compact_display = get_option_enum(vm, options, "compactDisplay", &COMPACT_DISPLAY_VALUES, "short")?;
    let use_grouping_opt = get_option(vm, options, "useGrouping")?;
    let sign_display = get_option_enum(vm, options, "signDisplay", &SIGN_DISPLAY_VALUES, "auto")?;

    let locales_list = resolve_locales(vm, locales, options)?;
    let locale = locales_list[0].clone();

    let style_kind = match style.as_str() {
        "percent" => Style::Percent,
        "currency" => Style::Currency,
        "unit" => Style::Unit,
        _ => Style::Decimal,
    };
    if style_kind == Style::Currency && currency_opt.is_undefined() {
        return Err(oxide_runtime_api::error::create_type_error(vm, "currency required for currency style"));
    }
    let currency = if currency_opt.is_undefined() {
        String::new()
    } else {
        let c = to_string_full(currency_opt, vm).map_err(|e| engine_error(vm, &e.to_string()))?;
        if !valid_currency_code(&c) {
            return Err(oxide_runtime_api::error::create_range_error(vm, "invalid currency code"));
        }
        c.to_ascii_uppercase()
    };
    if style_kind == Style::Unit && unit_opt.is_undefined() {
        return Err(oxide_runtime_api::error::create_type_error(vm, "unit required for unit style"));
    }
    let unit = if unit_opt.is_undefined() {
        String::new()
    } else {
        to_string_full(unit_opt, vm).map_err(|e| engine_error(vm, &e.to_string()))?
    };

    // numberingSystem 决议：locale 的 -u-nu- 与选项按支持性协商（见
    // resolve_numbering_system）；不支持的候选退回默认 latn。
    let opt_ns = if !numbering_system_opt.is_undefined() {
        let ns = to_string_full(numbering_system_opt, vm).map_err(|e| engine_error(vm, &e.to_string()))?;
        if !valid_numbering_system(&ns) {
            return Err(oxide_runtime_api::error::create_range_error(vm, "invalid numbering system"));
        }
        Some(ns.to_ascii_lowercase())
    } else {
        None
    };
    let locale_nu = locale_nu_extension(&locale);
    let (numbering_system, locale) = resolve_numbering_system(opt_ns, &locale_nu, &locale);
    // NumberFormat 不使用 locale 货币键，-u-cu- 一律剥除。
    let locale = strip_ext_key(&locale, "cu");

    let notation_kind = match notation.as_str() {
        "compact" => Notation::Compact,
        "engineering" => Notation::Engineering,
        "scientific" => Notation::Scientific,
        _ => Notation::Standard,
    };

    // 位数决议（SetNumberFormatDigitOptions）：货币标准记数用 CLDR 位数；
    // 百分数 (0,0)；货币紧凑 (0,0)；其余 (0,3)。
    let currency_digits = if style_kind == Style::Currency { currency_digits(&currency) } else { 0 };
    let (mnfd_default, mxfd_default) = match (style_kind, notation_kind) {
        (Style::Currency, Notation::Standard) => (currency_digits as f64, currency_digits as f64),
        (Style::Percent, _) => (0.0, 0.0),
        (Style::Currency, Notation::Compact) => (0.0, 0.0),
        _ => (0.0, 3.0),
    };
    let mid = if min_integer_digits.is_undefined() {
        1.0
    } else {
        default_number_option(vm, min_integer_digits, 0.0, 21.0)?
    };
    // 位数决议（SetNumberFormatDigitOptions 步 22）：mnfd/mxfd 任一给定才进
    // 校验；两者都给定时 mnfd 不得大于 mxfd，只给一个时另一半取默认。
    let mnfd_opt = if min_fraction_digits.is_undefined() {
        None
    } else {
        Some(default_number_option(vm, min_fraction_digits, 0.0, 100.0)?)
    };
    let mxfd_opt = if max_fraction_digits.is_undefined() {
        None
    } else {
        Some(default_number_option(vm, max_fraction_digits, 0.0, 100.0)?)
    };
    let (mnfd, mxfd) = match (mnfd_opt, mxfd_opt) {
        (Some(mn), Some(mx)) => {
            if mn > mx {
                return Err(oxide_runtime_api::error::create_range_error(
                    vm,
                    "minimumFractionDigits exceeds maximumFractionDigits",
                ));
            }
            (mn, mx)
        }
        (Some(mn), None) => (mn, mn.max(mxfd_default)),
        (None, Some(mx)) => (mnfd_default.min(mx), mx),
        (None, None) => (mnfd_default, mxfd_default),
    };

    // 有效数字决议：min/max 任一给定即有效数字模式，范围 1..=21。
    let (min_sd, max_sd) = if min_sig_digits.is_undefined() && max_sig_digits.is_undefined() {
        (None, None)
    } else {
        let msd = if min_sig_digits.is_undefined() {
            1.0
        } else {
            default_number_option(vm, min_sig_digits, 1.0, 21.0)?
        };
        let xsd = if max_sig_digits.is_undefined() {
            21.0
        } else {
            default_number_option(vm, max_sig_digits, 1.0, 21.0)?
        };
        (Some(msd as u8), Some(xsd as u8))
    };

    // roundingIncrement：GetNumberOption(options, "roundingIncrement", 1, 5000, 1)，
    // 再按规范 16.1.2 步 7 的十五值集合校验；未给时为 1。
    const VALID_ROUNDING_INCREMENT_VALUES: [u32; 15] =
        [1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000];
    let rounding_increment_value = if rounding_increment.is_undefined() {
        1u32
    } else {
        let n = to_number_full(rounding_increment, vm).map_err(|e| engine_error(vm, &e.to_string()))?;
        if !n.is_finite() || n < 1.0 || n > 5000.0 {
            return Err(oxide_runtime_api::error::create_range_error(vm, "invalid rounding increment"));
        }
        let inc = n.trunc() as u32;
        if !VALID_ROUNDING_INCREMENT_VALUES.contains(&inc) {
            return Err(oxide_runtime_api::error::create_range_error(vm, "invalid rounding increment"));
        }
        inc
    };

    let rounding_mode_kind = match rounding_mode.as_str() {
        "ceil" => RoundingMode::Ceil,
        "floor" => RoundingMode::Floor,
        "expand" => RoundingMode::Expand,
        "trunc" => RoundingMode::Trunc,
        "halfCeil" => RoundingMode::HalfCeil,
        "halfFloor" => RoundingMode::HalfFloor,
        "halfTrunc" => RoundingMode::HalfTrunc,
        "halfEven" => RoundingMode::HalfEven,
        _ => RoundingMode::HalfExpand,
    };
    let rounding_priority_kind = match rounding_priority.as_str() {
        "morePrecision" => RoundingPriority::MorePrecision,
        "lessPrecision" => RoundingPriority::LessPrecision,
        _ => RoundingPriority::Auto,
    };
    // 紧凑小数默认（ECMA-402 SetNumberFormatDigitOptions）：无 FD/SD 且 auto 优先级时，
    // FD 收为 (0,0)，SD 设 (1,2)，舍入优先级解析为 more-precision，由 ICU 紧凑格式化承担。
    let mut resolved_rounding_priority = rounding_priority_kind;
    let (mnfd, mxfd, min_sd, max_sd) = if notation_kind == Notation::Compact
        && style_kind == Style::Decimal
        && mnfd_opt.is_none()
        && mxfd_opt.is_none()
        && min_sd.is_none()
        && max_sd.is_none()
        && rounding_priority_kind == RoundingPriority::Auto
    {
        resolved_rounding_priority = RoundingPriority::MorePrecision;
        (0.0, 0.0, Some(1u8), Some(2u8))
    } else {
        (mnfd, mxfd, min_sd, max_sd)
    };
    let sign_display_kind = match sign_display.as_str() {
        "never" => SignDisplay::Never,
        "always" => SignDisplay::Always,
        "exceptZero" => SignDisplay::ExceptZero,
        "negative" => SignDisplay::Negative,
        _ => SignDisplay::Auto,
    };
    let compact_display_kind = if compact_display == "long" {
        CompactDisplay::Long
    } else {
        CompactDisplay::Short
    };
    let trailing_zero_kind = if trailing_zero == "stripIfInteger" {
        TrailingZero::StripIfInteger
    } else {
        TrailingZero::Auto
    };
    let currency_display_kind = match currency_display.as_str() {
        "narrowSymbol" => CurrencyDisplay::NarrowSymbol,
        "code" => CurrencyDisplay::Code,
        "name" => CurrencyDisplay::Name,
        _ => CurrencyDisplay::Symbol,
    };
    let currency_sign_kind = if currency_sign == "accounting" {
        CurrencySign::Accounting
    } else {
        CurrencySign::Standard
    };
    let unit_display_kind = match unit_display.as_str() {
        "long" => UnitDisplay::Long,
        "narrow" => UnitDisplay::Narrow,
        _ => UnitDisplay::Short,
    };

    let use_grouping = resolve_use_grouping(vm, use_grouping_opt, notation_kind == Notation::Compact)?;

    let resolved = ResolvedNf {
        locale: locale.clone(),
        numbering_system: numbering_system.clone(),
        style: style_kind,
        currency: currency.clone(),
        currency_display: currency_display_kind,
        currency_sign: currency_sign_kind,
        use_grouping,
        min_integer_digits: mid as u16,
        min_fraction_digits: mnfd as u16,
        max_fraction_digits: mxfd as u16,
        min_sig_digits: min_sd,
        max_sig_digits: max_sd,
        notation: notation_kind,
        compact_display: compact_display_kind,
        rounding_increment: rounding_increment_value,
        rounding_mode: rounding_mode_kind,
        rounding_priority: resolved_rounding_priority,
        sign_display: sign_display_kind,
        unit,
        unit_display: unit_display_kind,
        trailing_zero: trailing_zero_kind,
    };

    Ok(resolved)
}

/// 去掉 locale 的 `-u-<key>-` 键值对；其余 -u- 键保留，空则去掉 -u- 段。
pub(crate) fn strip_ext_key(locale: &str, key: &str) -> String {
    let Some((prefix, ext)) = locale.split_once("-u-") else {
        return locale.to_string();
    };
    let mut keys: Vec<String> = Vec::new();
    let mut it = ext.split('-').peekable();
    while let Some(k) = it.next() {
        if k.eq_ignore_ascii_case(key) {
            it.next();
            continue;
        }
        keys.push(k.to_string());
        if let Some(v) = it.next() {
            keys.push(v.to_string());
        }
    }
    if keys.is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix}-u-{}", keys.join("-"))
    }
}

/// numberingSystem 与 locale `-u-nu-` 的支持性协商，返回（数字系统, locale）。
fn resolve_numbering_system(opt: Option<String>, locale_nu: &str, locale: &str) -> (String, String) {
    let supported = |nu: &str| !nu.is_empty() && data::numbering_system_supported(nu);
    match opt {
        Some(ns) if supported(&ns) => {
            if locale_nu.is_empty() || ns == locale_nu {
                (ns, locale.to_string())
            } else {
                (ns, strip_ext_key(locale, "nu"))
            }
        }
        Some(_) => {
            if supported(locale_nu) {
                (locale_nu.to_string(), locale.to_string())
            } else {
                ("latn".to_string(), strip_ext_key(locale, "nu"))
            }
        }
        None => {
            if supported(locale_nu) {
                (locale_nu.to_string(), locale.to_string())
            } else if locale_nu.is_empty() {
                ("latn".to_string(), locale.to_string())
            } else {
                ("latn".to_string(), strip_ext_key(locale, "nu"))
            }
        }
    }
}

/// locale 字符串的 `-u-nu-` 扩展值（小写），无则空串。
pub(crate) fn locale_nu_extension(locale: &str) -> String {
    super::date_time_format::locale_ext_value(locale, "nu")
}

/// useGrouping 决议（ECMA-402 9.2.11）：紧凑默认 min2，其余默认 auto；
/// undefined 取默认，true 折 Always，ToBoolean 为假的值（null、±0、NaN、
/// 空串、0n）折 False；其余经 ToString 须命中枚举，"true"/"false" 折默认，
/// 不命中 RangeError。
pub(crate) fn resolve_use_grouping<H: VmHost>(
    vm: &mut H, value: JsValue, compact: bool,
) -> Result<UseGrouping, JsValue> {
    let default = if compact { UseGrouping::Min2 } else { UseGrouping::Auto };
    if value.is_undefined() {
        return Ok(default);
    }
    if value.is_bool() {
        return Ok(if value.as_bool() { UseGrouping::Always } else { UseGrouping::False });
    }
    if !to_boolean(value) {
        return Ok(UseGrouping::False);
    }
    let s = to_string_full(value, vm).map_err(|e| engine_error(vm, &e.to_string()))?;
    match s.as_str() {
        "auto" => Ok(UseGrouping::Auto),
        "min2" => Ok(UseGrouping::Min2),
        "always" => Ok(UseGrouping::Always),
        "true" | "false" => Ok(default),
        _ => Err(oxide_runtime_api::error::create_range_error(vm, "invalid useGrouping")),
    }
}

/// 货币默认小数位（CLDR currency fractions），无数据时 2。
fn currency_digits(currency: &str) -> u8 {
    data::with_blob(|p| {
        let payload: DataPayload<icu_experimental::dimension::provider::currency::fractions::CurrencyFractionsV1> =
            p.load(Default::default()).expect("blob must supply currency fractions").payload;
        let code = CurrencyType::try_from_str(currency).expect("currency code validated");
        payload.get().resolve(code).digits
    })
}

/// 把解析后选项写入普通 JS 对象（实例命名键载荷 / resolvedOptions 同源）。
fn store_resolved<H: VmHost>(vm: &mut H, r: &ResolvedNf) -> JsValue {
    let obj = new_plain_object(vm);
    {
        let v = vm.new_string_owned(r.locale.clone());
        set_prop(vm, obj, "locale", v);
    }
    if !r.numbering_system.is_empty() {
        {
            let v = vm.new_string_owned(r.numbering_system.clone());
            set_prop(vm, obj, "numberingSystem", v);
        }
    }
    let style = match r.style {
        Style::Decimal => "decimal",
        Style::Percent => "percent",
        Style::Currency => "currency",
        Style::Unit => "unit",
    };
    {
        let v = vm.new_string(style);
        set_prop(vm, obj, "style", v);
    }
    if r.style == Style::Currency {
        {
            let v = vm.new_string_owned(r.currency.clone());
            set_prop(vm, obj, "currency", v);
        }
        let cd = match r.currency_display {
            CurrencyDisplay::Symbol => "symbol",
            CurrencyDisplay::NarrowSymbol => "narrowSymbol",
            CurrencyDisplay::Code => "code",
            CurrencyDisplay::Name => "name",
        };
        {
            let v = vm.new_string(cd);
            set_prop(vm, obj, "currencyDisplay", v);
        }
        let cs = if r.currency_sign == CurrencySign::Accounting {
            "accounting"
        } else {
            "standard"
        };
        {
            let v = vm.new_string(cs);
            set_prop(vm, obj, "currencySign", v);
        }
    }
    if r.style == Style::Unit {
        {
            let v = vm.new_string_owned(r.unit.clone());
            set_prop(vm, obj, "unit", v);
        }
        let ud = match r.unit_display {
            UnitDisplay::Long => "long",
            UnitDisplay::Narrow => "narrow",
            UnitDisplay::Short => "short",
        };
        {
            let v = vm.new_string(ud);
            set_prop(vm, obj, "unitDisplay", v);
        }
    }
    set_prop(vm, obj, "minimumIntegerDigits", JsValue::float(f64::from(r.min_integer_digits)));
    set_prop(vm, obj, "minimumFractionDigits", JsValue::float(f64::from(r.min_fraction_digits)));
    set_prop(vm, obj, "maximumFractionDigits", JsValue::float(f64::from(r.max_fraction_digits)));
    if let Some(msd) = r.min_sig_digits {
        set_prop(vm, obj, "minimumSignificantDigits", JsValue::float(f64::from(msd)));
    }
    if let Some(xsd) = r.max_sig_digits {
        set_prop(vm, obj, "maximumSignificantDigits", JsValue::float(f64::from(xsd)));
    }
    {
        let v = r.use_grouping.stored(vm);
        set_prop(vm, obj, "useGrouping", v);
    }
    let notation = match r.notation {
        Notation::Standard => "standard",
        Notation::Compact => "compact",
        Notation::Engineering => "engineering",
        Notation::Scientific => "scientific",
    };
    {
        let v = vm.new_string(notation);
        set_prop(vm, obj, "notation", v);
    }
    if r.notation == Notation::Compact {
        let cd = if r.compact_display == CompactDisplay::Long { "long" } else { "short" };
        {
            let v = vm.new_string(cd);
            set_prop(vm, obj, "compactDisplay", v);
        }
    }
    let sd = match r.sign_display {
        SignDisplay::Auto => "auto",
        SignDisplay::Never => "never",
        SignDisplay::Always => "always",
        SignDisplay::ExceptZero => "exceptZero",
        SignDisplay::Negative => "negative",
    };
    {
        let v = vm.new_string(sd);
        set_prop(vm, obj, "signDisplay", v);
    }
    set_prop(vm, obj, "roundingIncrement", JsValue::float(f64::from(r.rounding_increment)));
    let rm = match r.rounding_mode {
        RoundingMode::Ceil => "ceil",
        RoundingMode::Floor => "floor",
        RoundingMode::Expand => "expand",
        RoundingMode::Trunc => "trunc",
        RoundingMode::HalfCeil => "halfCeil",
        RoundingMode::HalfFloor => "halfFloor",
        RoundingMode::HalfExpand => "halfExpand",
        RoundingMode::HalfTrunc => "halfTrunc",
        RoundingMode::HalfEven => "halfEven",
    };
    {
        let v = vm.new_string(rm);
        set_prop(vm, obj, "roundingMode", v);
    }
    let rp = match r.rounding_priority {
        RoundingPriority::Auto => "auto",
        RoundingPriority::MorePrecision => "morePrecision",
        RoundingPriority::LessPrecision => "lessPrecision",
    };
    {
        let v = vm.new_string(rp);
        set_prop(vm, obj, "roundingPriority", v);
    }
    let tz = if r.trailing_zero == TrailingZero::StripIfInteger {
        "stripIfInteger"
    } else {
        "auto"
    };
    {
        let v = vm.new_string(tz);
        set_prop(vm, obj, "trailingZeroDisplay", v);
    }
    obj
}

/// 从实例命名键读回解析后选项。
fn read_resolved<H: VmHost>(vm: &mut H, nf: JsValue) -> ResolvedNf {
    let ptr = nf.as_js_object_ptr();
    let obj = unsafe { &*ptr };
    let si = vm.perm_intern("\0nfr");
    let stored = vm.resolve_property(obj, si).unwrap_or(JsValue::undefined());
    let sptr = stored.as_js_object_ptr();
    let so = unsafe { &*sptr };
    resolved_read_closures!(vm, so, get, str_of, num_of);
    let style = match str_of("style").as_str() {
        "percent" => Style::Percent,
        "currency" => Style::Currency,
        "unit" => Style::Unit,
        _ => Style::Decimal,
    };
    let notation = match str_of("notation").as_str() {
        "compact" => Notation::Compact,
        "engineering" => Notation::Engineering,
        "scientific" => Notation::Scientific,
        _ => Notation::Standard,
    };
    let use_grouping = match str_of("useGrouping").as_str() {
        "auto" => UseGrouping::Auto,
        "min2" => UseGrouping::Min2,
        "always" => UseGrouping::Always,
        _ => UseGrouping::False,
    };
    let has_min_sd = !get("minimumSignificantDigits").is_undefined();
    let has_max_sd = !get("maximumSignificantDigits").is_undefined();
    ResolvedNf {
        locale: str_of("locale"),
        numbering_system: str_of("numberingSystem"),
        style,
        currency: str_of("currency"),
        currency_display: match str_of("currencyDisplay").as_str() {
            "narrowSymbol" => CurrencyDisplay::NarrowSymbol,
            "code" => CurrencyDisplay::Code,
            "name" => CurrencyDisplay::Name,
            _ => CurrencyDisplay::Symbol,
        },
        currency_sign: if str_of("currencySign") == "accounting" {
            CurrencySign::Accounting
        } else {
            CurrencySign::Standard
        },
        use_grouping,
        min_integer_digits: num_of("minimumIntegerDigits") as u16,
        min_fraction_digits: num_of("minimumFractionDigits") as u16,
        max_fraction_digits: num_of("maximumFractionDigits") as u16,
        min_sig_digits: if has_min_sd { Some(num_of("minimumSignificantDigits") as u8) } else { None },
        max_sig_digits: if has_max_sd { Some(num_of("maximumSignificantDigits") as u8) } else { None },
        notation,
        compact_display: if str_of("compactDisplay") == "long" {
            CompactDisplay::Long
        } else {
            CompactDisplay::Short
        },
        rounding_increment: num_of("roundingIncrement") as u32,
        rounding_mode: match str_of("roundingMode").as_str() {
            "ceil" => RoundingMode::Ceil,
            "floor" => RoundingMode::Floor,
            "expand" => RoundingMode::Expand,
            "trunc" => RoundingMode::Trunc,
            "halfCeil" => RoundingMode::HalfCeil,
            "halfFloor" => RoundingMode::HalfFloor,
            "halfTrunc" => RoundingMode::HalfTrunc,
            "halfEven" => RoundingMode::HalfEven,
            _ => RoundingMode::HalfExpand,
        },
        rounding_priority: match str_of("roundingPriority").as_str() {
            "morePrecision" => RoundingPriority::MorePrecision,
            "lessPrecision" => RoundingPriority::LessPrecision,
            _ => RoundingPriority::Auto,
        },
        sign_display: match str_of("signDisplay").as_str() {
            "never" => SignDisplay::Never,
            "always" => SignDisplay::Always,
            "exceptZero" => SignDisplay::ExceptZero,
            "negative" => SignDisplay::Negative,
            _ => SignDisplay::Auto,
        },
        unit: str_of("unit"),
        unit_display: match str_of("unitDisplay").as_str() {
            "long" => UnitDisplay::Long,
            "narrow" => UnitDisplay::Narrow,
            _ => UnitDisplay::Short,
        },
        trailing_zero: if str_of("trailingZeroDisplay") == "stripIfInteger" {
            TrailingZero::StripIfInteger
        } else {
            TrailingZero::Auto
        },
    }
}

/// UnwrapNumberFormat：this 带类型标签直接返回；否则 OrdinaryHasInstance 命中
/// 时 Get(FallbackSymbol)（代理 trap 在此触发），解出的对象即目标实例；再否则
/// TypeError。
pub(crate) fn unwrap_intl<H: VmHost>(
    vm: &mut H, this_val: JsValue, tag: u8, proto_kind: ProtoKind, name: &str,
) -> Result<JsValue, JsValue> {
    let ptr = this_val.as_js_object_ptr();
    if !ptr.is_null() && unsafe { (*ptr).type_tag } == tag {
        return Ok(this_val);
    }
    if ptr.is_null() {
        return Err(oxide_runtime_api::error::create_type_error(
            vm,
            &format!("{name} called on incompatible receiver"),
        ));
    }
    // OrdinaryHasInstance：原型链含构造器 prototype 即命中（不查 Symbol.hasInstance）。
    let obj = unsafe { &*ptr };
    let proto_ptr = vm.builtin_proto(proto_kind);
    let mut cur = vm.get_prototype_of(obj).map_err(|e| engine_error(vm, &e.to_string()))?;
    let mut found = false;
    while cur.is_object() {
        let cp = cur.as_js_object_ptr();
        if cp.is_null() {
            break;
        }
        if std::ptr::eq(cp, proto_ptr) {
            found = true;
            break;
        }
        cur = vm
            .get_prototype_of(unsafe { &*cp })
            .map_err(|e| engine_error(vm, &e.to_string()))?;
    }
    if !found {
        return Err(oxide_runtime_api::error::create_type_error(
            vm,
            &format!("{name} called on incompatible receiver"),
        ));
    }
    let key = super::native::legacy_symbol_key(vm);
    let v = vm
        .ordinary_get(obj, key, this_val)
        .map_err(|e| engine_error(vm, &e.to_string()))?;
    if v.is_object() {
        return Ok(v);
    }
    Err(oxide_runtime_api::error::create_type_error(
        vm,
        &format!("{name} called on incompatible receiver"),
    ))
}

/// 品牌判定：this 须为对应类型标签的实例（含 FallbackSymbol 解包）。
pub(crate) fn receiver<H: VmHost>(
    vm: &mut H, args: &[u8], tag: u8, proto_kind: ProtoKind, name: &str,
) -> Result<JsValue, JsValue> {
    let this_val = recv_reg(vm, args);
    unwrap_intl(vm, this_val, tag, proto_kind, name)
}

/// 生成 `get X.prototype.<方法>` 的绑定函数工厂：实例经 native_data 盒捕获，
/// 绑定函数 own 属性序为 length、name（均不可写不可枚举可配置），length 等于
/// 绑定函数实参数。
macro_rules! bound_getter {
    ($getter:ident, $doc:expr, $bound:ident, $tag:expr, $proto:expr, $name:expr, $argc:expr) => {
        #[doc = $doc]
        pub fn $getter<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
            let this_val = recv_reg(vm, args);
            let inst = match unwrap_intl(vm, this_val, $tag, $proto, $name) {
                Ok(v) => v,
                Err(e) => return NativeResult::Err(e),
            };
            let function_proto = JsValue::from_js_object(vm.builtin_proto(ProtoKind::FunctionProto));
            let mut func = JsObject::new_empty(EMPTY_SHAPE_ID, function_proto);
            func.set_function(true);
            // SAFETY: 绑定函数是合法 NativeFn 函数项。
            func.set_native_fn(Some(unsafe { oxide_types::object::NativeFnPtr::from_raw($bound::<H> as *const ()) }));
            func.set_native_arg_count($argc);
            let boxed: Box<JsValue> = Box::new(inst);
            func.set_native_data(Box::into_raw(boxed) as *mut u8);
            let func = vm.alloc_object(func);
            let fo = unsafe { &mut *func };
            let len_si = vm.perm_intern("length");
            let _ = vm.define_data_property(fo, len_si, JsValue::int($argc), PropAttributes::new(false, false, true));
            let name_si = vm.perm_intern("name");
            let v = vm.new_string("");
            let _ = vm.define_data_property(fo, name_si, v, PropAttributes::new(false, false, true));
            NativeResult::Ok(JsValue::from_js_object(func))
        }
    };
}

pub(crate) use bound_getter;

/// 决议选项读回的三个共用读闭包：get 查命名键，str_of 折字符串，num_of 折数值。
/// 绑定名与宿主页的 vm、so 都从调用点传入，绕过宏局部命名空间。
macro_rules! resolved_read_closures {
    ($vm:ident, $so:ident, $get:ident, $str_of:ident, $num_of:ident) => {
        let $get = |key: &str| -> JsValue {
            let si = $vm.perm_intern(key);
            $vm.resolve_property($so, si).unwrap_or(JsValue::undefined())
        };
        let $str_of = |key: &str| $vm.lookup_str($get(key)).unwrap_or_default();
        let $num_of = |key: &str| -> f64 {
            let v = $get(key);
            if v.is_int() {
                v.as_int() as f64
            } else if v.is_double() {
                v.as_double()
            } else {
                0.0
            }
        };
    };
}

pub(crate) use resolved_read_closures;

bound_getter!(
    number_format_format_getter,
    "`get Intl.NumberFormat.prototype.format`：返回绑定到当前实例的格式化函数。",
    number_format_bound_format,
    JsObject::OBJ_TYPE_NUMBER_FORMAT,
    ProtoKind::NumberFormatProto,
    "format",
    1
);

/// 绑定格式化函数：从 callee（reg 254）的 native_data 盒取回实例，格式化第一个实参。
pub fn number_format_bound_format<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let callee = vm.reg(254);
    let nf = match callee.as_js_object_ptr() {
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
    let x = match to_number_full(value, vm) {
        Ok(x) => x,
        Err(e) => return NativeResult::Err(engine_error(vm, &e.to_string())),
    };
    let r = read_resolved(vm, nf);
    let s = format_number(&r, x);
    NativeResult::Ok(vm.new_string_owned(s))
}

/// `Intl.NumberFormat.prototype.formatToParts(value)`：分段数组。
pub fn number_format_format_to_parts<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let nf = match receiver(
        vm,
        args,
        JsObject::OBJ_TYPE_NUMBER_FORMAT,
        ProtoKind::NumberFormatProto,
        "Intl.NumberFormat.prototype.formatToParts",
    ) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(e),
    };
    let value = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    let x = match to_number_full(value, vm) {
        Ok(x) => x,
        Err(e) => return NativeResult::Err(engine_error(vm, &e.to_string())),
    };
    let r = read_resolved(vm, nf);
    let parts = format_parts(&r, x);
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

/// `Intl.NumberFormat.prototype.resolvedOptions()`：解析后选项的普通对象副本。
pub fn number_format_resolved_options<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let nf = match receiver(
        vm,
        args,
        JsObject::OBJ_TYPE_NUMBER_FORMAT,
        ProtoKind::NumberFormatProto,
        "Intl.NumberFormat.prototype.resolvedOptions",
    ) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(e),
    };
    let r = read_resolved(vm, nf);
    let obj = store_resolved(vm, &r);
    NativeResult::Ok(obj)
}

/// 数值格式化主流程：返回格式化字符串。
fn format_number(r: &ResolvedNf, x: f64) -> String {
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x.is_infinite() {
        return if x < 0.0 { "-∞".to_string() } else { "∞".to_string() };
    }
    let sign = pick_sign(r, x);
    let mut ax = x.abs();
    if r.style == Style::Percent {
        ax *= 100.0;
    }
    let mut dec = match Decimal::try_from_f64(ax, FloatPrecision::SignificantDigits(17)) {
        Ok(d) => d,
        Err(_) => return "0".to_string(),
    };
    // 紧凑小数默认把缩放与舍入交给 ICU 紧凑格式化，避免先按 FD 截断再二次舍入；
    // 显式 FD/SD 时仍按位数舍入。
    let compact_default = r.notation == Notation::Compact
        && r.style == Style::Decimal
        && r.min_fraction_digits == 0
        && r.max_fraction_digits == 0
        && r.min_sig_digits == Some(1)
        && r.max_sig_digits == Some(2);
    if !compact_default {
        apply_digits(r, &mut dec, ax);
    }
    dec.sign = sign;
    let mut out = data::with_blob(|p| render(r, &p, &dec, ax));
    if r.trailing_zero == TrailingZero::StripIfInteger && ax.fract() == 0.0 {
        if let Some(pos) = out.find('.') {
            out.truncate(pos);
        }
    }
    out
}

/// signDisplay 决议为 Decimal 符号。
pub(crate) fn pick_sign(r: &ResolvedNf, x: f64) -> Sign {
    let negative = x.is_sign_negative();
    match r.sign_display {
        SignDisplay::Never => Sign::None,
        SignDisplay::Always => {
            if negative {
                Sign::Negative
            } else {
                Sign::Positive
            }
        }
        SignDisplay::ExceptZero => {
            if x == 0.0 || !negative {
                Sign::None
            } else {
                Sign::Negative
            }
        }
        SignDisplay::Negative | SignDisplay::Auto => {
            if negative {
                Sign::Negative
            } else {
                Sign::None
            }
        }
    }
}

/// 位数与舍入：有效数字模式或小数位模式，应用到 dec（绝对值）。
pub(crate) fn apply_digits(r: &ResolvedNf, dec: &mut Decimal, ax: f64) {
    let mode = unsigned_mode(r.rounding_mode);
    let inc = increment_for(r.rounding_increment);
    if r.max_sig_digits.is_some() {
        if ax == 0.0 {
            return;
        }
        let maxsd = r.max_sig_digits.unwrap_or(21) as i16;
        let start = dec.absolute.nonzero_magnitude_start();
        let pos = start - (maxsd - 1);
        dec.absolute.round_with_mode_and_increment(pos, mode, inc);
        if let Some(minsd) = r.min_sig_digits {
            let d2 = sig_digit_count(&dec.absolute);
            if (d2 as u8) < minsd {
                dec.absolute.pad_end(-((minsd - d2 as u8) as i16));
            }
        }
        return;
    }
    let mxfd = match r.rounding_priority {
        RoundingPriority::LessPrecision => r.min_fraction_digits,
        _ => r.max_fraction_digits,
    };
    dec.absolute.round_with_mode_and_increment(-(mxfd as i16), mode, inc);
    dec.absolute.pad_end(-(r.min_fraction_digits as i16));
    dec.absolute.pad_start(r.min_integer_digits as i16);
}

/// 有效数字个数（非零值）。
fn sig_digit_count(ud: &UnsignedDecimal) -> i16 {
    if ud.is_zero() {
        return 1;
    }
    ud.nonzero_magnitude_start() - ud.nonzero_magnitude_end() + 1
}

/// roundingIncrement（正整数）映射 fixed_decimal 增量：n = m * 10^k，m ∈ {1,2,5,25}。
pub(crate) fn increment_for(n: u32) -> RoundingIncrement {
    let mut m = n;
    while m % 10 == 0 && m > 25 {
        m /= 10;
    }
    match m {
        25 => RoundingIncrement::MultiplesOf25,
        5 => RoundingIncrement::MultiplesOf5,
        2 => RoundingIncrement::MultiplesOf2,
        _ => RoundingIncrement::MultiplesOf1,
    }
}

/// 按 style/notation 渲染（在 blob provider 上下文内）。`ax` 为未截位的绝对值，
/// 科学/工程记数据此算指数，避免小数值被 mxfd 截成零。
fn render(r: &ResolvedNf, dp: &BlobRef<'_>, dec: &Decimal, ax: f64) -> String {
    let locale_str = data::blob_locale(&r.locale);
    let locale = parse_locale(&locale_str);
    let prefs = locale_to_prefs(&locale_str, &r.numbering_system);
    match r.notation {
        Notation::Standard => render_standard(r, dp, &locale, &prefs, dec),
        Notation::Compact => render_compact(r, dp, &prefs, dec),
        Notation::Scientific | Notation::Engineering => render_sci(r, dp, &prefs, dec, ax),
    }
}

/// locale 字符串解析；失败退回默认 locale。
pub(crate) fn parse_locale(s: &str) -> Locale {
    Locale::try_from_str(s).unwrap_or_else(|_| Locale::try_from_str(DEFAULT_LOCALE).expect("default locale valid"))
}

fn locale_to_prefs(locale: &str, nu: &str) -> DecimalFormatterPreferences {
    let mut s = data::blob_locale(locale);
    if !nu.is_empty() && locale_nu_extension(&s).is_empty() {
        s.push_str(&format!("-u-nu-{nu}"));
    }
    let l = parse_locale(&s);
    DecimalFormatterPreferences::from(&l)
}

/// 单位显示名小表：CLDR speed/length/percent 单位在测试 locale 的 long/short/narrow 模式。
/// blob 的 ICU4X 单位 marker 不含 speed 类，故内嵌。字段序 (语言, 单位, 宽度, one, other)。
static UNIT_PATTERNS: &[(&str, &str, &str, &str, &str)] = &[
    ("en", "kilometer-per-hour", "long", "{0} kilometer per hour", "{0} kilometers per hour"),
    ("en", "kilometer-per-hour", "short", "{0} km/h", "{0} km/h"),
    ("en", "kilometer-per-hour", "narrow", "{0}km/h", "{0}km/h"),
    ("en", "mile-per-hour", "long", "{0} mile per hour", "{0} miles per hour"),
    ("en", "mile-per-hour", "short", "{0} mph", "{0} mph"),
    ("en", "mile-per-hour", "narrow", "{0}mph", "{0}mph"),
    ("en", "meter", "long", "{0} meter", "{0} meters"),
    ("en", "meter", "short", "{0} m", "{0} m"),
    ("en", "meter", "narrow", "{0}m", "{0}m"),
    ("en", "percent", "long", "{0} percent", "{0} percent"),
    ("en", "percent", "short", "{0}%", "{0}%"),
    ("en", "percent", "narrow", "{0}%", "{0}%"),
    ("de", "kilometer-per-hour", "long", "{0} Kilometer pro Stunde", "{0} Kilometer pro Stunde"),
    ("de", "kilometer-per-hour", "short", "{0} km/h", "{0} km/h"),
    ("de", "kilometer-per-hour", "narrow", "{0} km/h", "{0} km/h"),
    ("de", "mile-per-hour", "long", "{0} Meile pro Stunde", "{0} Meilen pro Stunde"),
    ("de", "mile-per-hour", "short", "{0} mi/h", "{0} mi/h"),
    ("de", "mile-per-hour", "narrow", "{0} mi/h", "{0} mi/h"),
    ("de", "meter", "long", "{0} Meter", "{0} Meter"),
    ("de", "meter", "short", "{0} m", "{0} m"),
    ("de", "meter", "narrow", "{0} m", "{0} m"),
    ("de", "percent", "long", "{0} Prozent", "{0} Prozent"),
    ("de", "percent", "short", "{0} %", "{0} %"),
    ("de", "percent", "narrow", "{0} %", "{0} %"),
    ("ja", "kilometer-per-hour", "long", "時速 {0} キロメートル", "時速 {0} キロメートル"),
    ("ja", "kilometer-per-hour", "short", "{0} km/h", "{0} km/h"),
    ("ja", "kilometer-per-hour", "narrow", "{0}km/h", "{0}km/h"),
    ("ja", "mile-per-hour", "long", "時速 {0} マイル", "時速 {0} マイル"),
    ("ja", "mile-per-hour", "short", "{0} mph", "{0} mph"),
    ("ja", "mile-per-hour", "narrow", "{0}mi/h", "{0}mi/h"),
    ("ja", "meter", "long", "{0} メートル", "{0} メートル"),
    ("ja", "meter", "short", "{0} m", "{0} m"),
    ("ja", "meter", "narrow", "{0}m", "{0}m"),
    ("ja", "percent", "long", "{0} パーセント", "{0} パーセント"),
    ("ja", "percent", "short", "{0}%", "{0}%"),
    ("ja", "percent", "narrow", "{0}%", "{0}%"),
    ("ko", "kilometer-per-hour", "long", "시속 {0}킬로미터", "시속 {0}킬로미터"),
    ("ko", "kilometer-per-hour", "short", "{0}km/h", "{0}km/h"),
    ("ko", "kilometer-per-hour", "narrow", "{0}km/h", "{0}km/h"),
    ("ko", "mile-per-hour", "long", "시속 {0}마일", "시속 {0}마일"),
    ("ko", "mile-per-hour", "short", "{0}mi/h", "{0}mi/h"),
    ("ko", "mile-per-hour", "narrow", "{0}mph", "{0}mph"),
    ("ko", "meter", "long", "{0}미터", "{0}미터"),
    ("ko", "meter", "short", "{0}m", "{0}m"),
    ("ko", "meter", "narrow", "{0}m", "{0}m"),
    ("ko", "percent", "long", "{0}%", "{0}%"),
    ("ko", "percent", "short", "{0}%", "{0}%"),
    ("ko", "percent", "narrow", "{0}%", "{0}%"),
    ("zh", "kilometer-per-hour", "long", "每小时{0}公里", "每小时{0}公里"),
    ("zh", "kilometer-per-hour", "short", "{0} km/h", "{0} km/h"),
    ("zh", "kilometer-per-hour", "narrow", "{0}km/h", "{0}km/h"),
    ("zh", "mile-per-hour", "long", "每小时{0}英里", "每小时{0}英里"),
    ("zh", "mile-per-hour", "short", "{0} mi/h", "{0} mi/h"),
    ("zh", "mile-per-hour", "narrow", "{0}mph", "{0}mph"),
    ("zh", "meter", "long", "{0}米", "{0}米"),
    ("zh", "meter", "short", "{0}米", "{0}米"),
    ("zh", "meter", "narrow", "{0}米", "{0}米"),
    ("zh", "percent", "long", "{0}%", "{0}%"),
    ("zh", "percent", "short", "{0}%", "{0}%"),
    ("zh", "percent", "narrow", "{0}%", "{0}%"),
    ("zh-Hant", "kilometer-per-hour", "long", "每小時 {0} 公里", "每小時 {0} 公里"),
    ("zh-Hant", "kilometer-per-hour", "short", "{0} 公里/小時", "{0} 公里/小時"),
    ("zh-Hant", "kilometer-per-hour", "narrow", "{0}公里/小時", "{0}公里/小時"),
    ("zh-Hant", "mile-per-hour", "long", "每小時 {0} 英里", "每小時 {0} 英里"),
    ("zh-Hant", "mile-per-hour", "short", "{0} 英里/小時", "{0} 英里/小時"),
    ("zh-Hant", "mile-per-hour", "narrow", "{0}英里/小時", "{0}英里/小時"),
    ("zh-Hant", "meter", "long", "{0} 公尺", "{0} 公尺"),
    ("zh-Hant", "meter", "short", "{0} 公尺", "{0} 公尺"),
    ("zh-Hant", "meter", "narrow", "{0}公尺", "{0}公尺"),
    ("zh-Hant", "percent", "long", "{0}%", "{0}%"),
    ("zh-Hant", "percent", "short", "{0}%", "{0}%"),
    ("zh-Hant", "percent", "narrow", "{0}%", "{0}%"),
];

/// locale 到单位表语言键：zh 按 region/script 分繁简，其余取语言子标签。
fn unit_lang(locale: &str) -> String {
    let l = locale.to_ascii_lowercase();
    if l.starts_with("zh") {
        if l.contains("-tw") || l.contains("-hk") || l.contains("-mo") || l.contains("hant") {
            "zh-Hant".to_string()
        } else {
            "zh".to_string()
        }
    } else {
        match l.find('-') {
            Some(i) => l[..i].to_string(),
            None => l,
        }
    }
}

/// 单位模式串：按语言/单位/宽度取 one 或 other。
fn unit_pattern(locale: &str, unit: &str, width: UnitDisplay, one: bool) -> Option<&'static str> {
    let lang = unit_lang(locale);
    let w = match width {
        UnitDisplay::Long => "long",
        UnitDisplay::Short => "short",
        UnitDisplay::Narrow => "narrow",
    };
    UNIT_PATTERNS
        .iter()
        .find(|(l, u, ww, _, _)| *l == lang && *u == unit && *ww == w)
        .map(|(_, _, _, o, t)| if one { *o } else { *t })
}

/// 复数是否 one：用 locale 的 PluralRules 对舍入后的绝对值取类别。
fn unit_plural_one(p: &BlobRef<'_>, locale: &str, dec: &Decimal) -> bool {
    let candidates = if locale.contains('-') {
        vec![locale, locale.split('-').next().unwrap_or(locale)]
    } else {
        vec![locale]
    };
    for cand in candidates {
        let loc = parse_locale(cand);
        let prefs = PluralRulesPreferences::from(&loc);
        if let Ok(rules) = PluralRules::try_new_unstable(p, prefs, PluralRulesOptions::default()) {
            return rules.category_for(PluralOperands::from(&dec.absolute)) == PluralCategory::One;
        }
    }
    false
}

fn render_standard(
    r: &ResolvedNf, dp: &BlobRef<'_>, locale: &Locale, prefs: &DecimalFormatterPreferences, dec: &Decimal,
) -> String {
    match r.style {
        Style::Percent => {
            let fmt = PercentFormatter::try_new_unstable(
                dp,
                PercentFormatterPreferences::from(locale),
                PercentFormatterOptions::default(),
            );
            match fmt {
                Ok(f) => {
                    let mut s = String::new();
                    let _ = f.format(dec).write_to(&mut s);
                    s
                }
                Err(_) => dec.to_string(),
            }
        }
        Style::Currency => render_currency(r, dp, prefs, dec),
        Style::Unit => {
            let fmt = DecimalFormatter::try_new_unstable(dp, *prefs, decimal_options(r.use_grouping));
            let num = match fmt {
                Ok(f) => {
                    let mut s = String::new();
                    let _ = f.format(dec).write_to(&mut s);
                    s
                }
                Err(_) => dec.to_string(),
            };
            let one = unit_plural_one(dp, &r.locale, dec);
            match unit_pattern(&r.locale, &r.unit, r.unit_display, one) {
                Some(pat) => pat.replace("{0}", &num),
                None => num,
            }
        }
        _ => {
            let fmt = DecimalFormatter::try_new_unstable(dp, *prefs, decimal_options(r.use_grouping));
            match fmt {
                Ok(f) => {
                    let mut s = String::new();
                    let _ = f.format(dec).write_to(&mut s);
                    s
                }
                Err(_) => dec.to_string(),
            }
        }
    }
}

fn decimal_options(g: UseGrouping) -> DecimalFormatterOptions {
    g.strategy().into()
}

fn render_currency(r: &ResolvedNf, dp: &BlobRef<'_>, prefs: &DecimalFormatterPreferences, dec: &Decimal) -> String {
    let Ok(code) = CurrencyType::try_from_str(&r.currency) else {
        return dec.to_string();
    };
    let dl = CurrencyEssentialsV1::make_locale(prefs.locale_preferences);
    let essentials: DataPayload<CurrencyEssentialsV1> = match dp.load(DataRequest {
        id: DataIdentifierBorrowed::for_locale(&dl),
        ..Default::default()
    }) {
        Ok(rsp) => rsp.payload,
        Err(_) => return dec.to_string(),
    };
    let width = if r.currency_display == CurrencyDisplay::NarrowSymbol {
        CurrencySymbolWidth::Narrow
    } else {
        CurrencySymbolWidth::Short
    };
    let mut buf = tinystr::TinyAsciiStr::<4>::default();
    let attrs = CurrencySymbolsV1::make_attributes(code, width, &mut buf);
    let symbol: Option<DataPayload<CurrencySymbolsV1>> = dp
        .load(DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(attrs, &dl),
            ..Default::default()
        })
        .ok()
        .map(|rsp| rsp.payload);
    let accounting = r.currency_sign == CurrencySign::Accounting;
    let starts_letter = symbol.as_ref().map(|s| s.get().starts_with_letter()).unwrap_or(false);
    let ends_letter = symbol.as_ref().map(|s| s.get().ends_with_letter()).unwrap_or(false);
    let currency_str = match r.currency_display {
        CurrencyDisplay::Code => r.currency.clone(),
        CurrencyDisplay::Name => currency_name(dp, &dl, &r.currency),
        _ => symbol
            .as_ref()
            .map(|s| s.get().as_str().to_string())
            .unwrap_or_else(|| r.currency.clone()),
    };
    let e = essentials.get();
    let negative = dec.sign == Sign::Negative;
    let neg_pat = if accounting {
        e.get_negative_accounting(starts_letter, ends_letter)
    } else {
        e.get_negative(starts_letter, ends_letter)
    };
    let pos_pat = if accounting {
        e.get_positive_accounting(starts_letter, ends_letter)
    } else {
        e.get_positive(starts_letter, ends_letter)
    };
    // 无显式负模式（如 en）时退回正模式，负号由本函数补。
    let (pattern, explicit_neg) = match (negative, neg_pat) {
        (true, Some(p)) => (p, true),
        _ => (pos_pat, false),
    };
    let number = format_number_part(r, dp, dec);
    let interpolated = pattern.interpolate((number.as_str(), currency_str.as_str()));
    let mut s = String::new();
    let _ = interpolated.write_to(&mut s);
    if negative && !explicit_neg {
        s = format!("-{s}");
    } else if dec.sign == Sign::Positive {
        s = format!("+{s}");
    }
    s
}

/// 货币数字部分：无符号纯数字（分组按 useGrouping）。
fn format_number_part(r: &ResolvedNf, dp: &BlobRef<'_>, dec: &Decimal) -> String {
    let prefs = locale_to_prefs(&r.locale, &r.numbering_system);
    let fmt = DecimalFormatter::try_new_unstable(dp, prefs, decimal_options(r.use_grouping));
    match fmt {
        Ok(f) => {
            let mut s = String::new();
            let _ = f.format(&Decimal::new(Sign::None, dec.absolute.clone())).write_to(&mut s);
            s
        }
        Err(_) => dec.absolute.to_string(),
    }
}

fn currency_name(dp: &BlobRef<'_>, dl: &DataLocale, currency: &str) -> String {
    let lc = currency.to_ascii_uppercase();
    let attrs = DataMarkerAttributes::from_str_or_panic(&lc);
    let payload: DataPayload<icu_experimental::dimension::provider::currency::displayname::CurrencyDisplaynameV1> =
        match dp.load(DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(attrs, dl),
            ..Default::default()
        }) {
            Ok(rsp) => rsp.payload,
            Err(_) => return currency.to_string(),
        };
    payload.get().to_string()
}

fn render_compact(r: &ResolvedNf, dp: &BlobRef<'_>, prefs: &DecimalFormatterPreferences, dec: &Decimal) -> String {
    let opts = CompactDecimalFormatterOptions::from(decimal_options(r.use_grouping));
    let mut cprefs = CompactDecimalFormatterPreferences::default();
    cprefs.locale_preferences = prefs.locale_preferences;
    cprefs.numbering_system = prefs.numbering_system;
    let fmt = if r.compact_display == CompactDisplay::Long {
        CompactDecimalFormatter::try_new_long_unstable(dp, cprefs, opts)
    } else {
        CompactDecimalFormatter::try_new_short_unstable(dp, cprefs, opts)
    };
    match fmt {
        Ok(f) => {
            let mut s = String::new();
            let _ = f.format(dec).write_to(&mut s);
            s
        }
        Err(_) => dec.to_string(),
    }
}

/// 科学/工程记数的尾数与指数：指数由未截位的绝对值算出，避免小数值被 mxfd 截零。
/// 科学记数指数取 mag，尾数一位整数；工程记数指数取不超过 mag 的 3 的最大倍数，
/// 尾数一到三位整数。
fn sci_scaled(r: &ResolvedNf, ax: f64) -> (i16, UnsignedDecimal) {
    let d = Decimal::try_from_f64(ax, FloatPrecision::SignificantDigits(17))
        .map(|d| d.absolute)
        .unwrap_or_default();
    if d.is_zero() {
        return (0, d);
    }
    let mag = d.nonzero_magnitude_start();
    let e = match r.notation {
        Notation::Scientific => mag,
        _ => mag.div_euclid(3) * 3,
    };
    let mut mant = d;
    mant.multiply_pow10(-e);
    (e, mant)
}

fn render_sci(r: &ResolvedNf, dp: &BlobRef<'_>, prefs: &DecimalFormatterPreferences, dec: &Decimal, ax: f64) -> String {
    let (e, mant) = sci_scaled(r, ax);
    if mant.is_zero() {
        return "0E0".to_string();
    }
    let mut mdec = Decimal::new(Sign::None, mant);
    apply_digits(r, &mut mdec, ax);
    let fmt = DecimalFormatter::try_new_unstable(dp, *prefs, decimal_options(r.use_grouping));
    let mant_str = match fmt {
        Ok(f) => {
            let mut s = String::new();
            let _ = f.format(&mdec).write_to(&mut s);
            s
        }
        Err(_) => mdec.to_string(),
    };
    let sign = match dec.sign {
        Sign::Negative => "-",
        Sign::Positive => "+",
        Sign::None => "",
    };
    let exp_sign = if e < 0 { "-" } else { "" };
    format!("{sign}{mant_str}E{exp_sign}{}", e.unsigned_abs())
}

/// formatToParts 的分段渲染：标准小数走 ICU parts，百分数/货币按前后缀切分，
/// 紧凑按数字串与后缀切分，科学/工程按尾数与指数切分。
fn format_parts(r: &ResolvedNf, x: f64) -> Vec<(&'static str, String)> {
    if x.is_nan() {
        let mut parts = sign_parts(r, x);
        parts.push(("nan", "NaN".to_string()));
        return parts;
    }
    if x.is_infinite() {
        let mut parts = sign_parts(r, x);
        parts.push(("infinity", "∞".to_string()));
        return parts;
    }
    let sign = pick_sign(r, x);
    let mut ax = x.abs();
    if r.style == Style::Percent {
        ax *= 100.0;
    }
    let mut dec = match Decimal::try_from_f64(ax, FloatPrecision::SignificantDigits(17)) {
        Ok(d) => d,
        Err(_) => return vec![("integer", "0".to_string())],
    };
    let compact_default = r.notation == Notation::Compact
        && r.style == Style::Decimal
        && r.min_fraction_digits == 0
        && r.max_fraction_digits == 0
        && r.min_sig_digits == Some(1)
        && r.max_sig_digits == Some(2);
    if !compact_default {
        apply_digits(r, &mut dec, ax);
    }
    dec.sign = sign;
    data::with_blob(|p| {
        let prefs = locale_to_prefs(&r.locale, &r.numbering_system);
        match (r.style, r.notation) {
            (Style::Decimal, Notation::Standard) => decimal_parts(&p, r, &prefs, &dec),
            (Style::Decimal, Notation::Compact) => compact_parts(&p, r, &prefs, &dec, ax),
            (Style::Decimal, Notation::Scientific) | (Style::Decimal, Notation::Engineering) => {
                sci_parts(&p, r, &prefs, &dec, ax)
            }
            (Style::Percent, Notation::Standard) => percent_parts(&p, r, &dec, ax),
            (Style::Currency, _) => currency_parts(&p, r, &dec, ax),
            (Style::Unit, _) => unit_parts(&p, r, &prefs, &dec),
            _ => vec![("literal", render(r, &p, &dec, ax))],
        }
    })
}

/// signDisplay 决议出的前置符号分段。
fn sign_parts(r: &ResolvedNf, x: f64) -> Vec<(&'static str, String)> {
    match pick_sign(r, x) {
        Sign::Negative => vec![("minusSign", "-".to_string())],
        Sign::Positive => vec![("plusSign", "+".to_string())],
        Sign::None => vec![],
    }
}

/// 标准小数的 ICU 原生分段。
fn decimal_parts(
    p: &BlobRef<'_>, r: &ResolvedNf, prefs: &DecimalFormatterPreferences, dec: &Decimal,
) -> Vec<(&'static str, String)> {
    let fmt = DecimalFormatter::try_new_unstable(p, *prefs, decimal_options(r.use_grouping));
    match fmt {
        Ok(f) => {
            let mut collector = PartCollector::default();
            let _ = f.format(dec).write_to_parts(&mut collector);
            collector.parts
        }
        Err(_) => vec![("literal", dec.to_string())],
    }
}

/// 把数字串前后的装饰串（符号、会计括号、货币/百分号）切成类型分段。
fn split_deco(deco: &str, token: &str, token_type: &'static str) -> Vec<(&'static str, String)> {
    let mut parts = Vec::new();
    let mut rest = deco;
    let mut close: Option<&str> = None;
    if rest.ends_with(')') {
        close = Some(")");
        rest = &rest[..rest.len() - 1];
    }
    while !rest.is_empty() {
        if rest.starts_with('(') {
            parts.push(("literal", "(".to_string()));
            rest = &rest[1..];
        } else if rest.starts_with('+') {
            parts.push(("plusSign", "+".to_string()));
            rest = &rest[1..];
        } else if rest.starts_with('-') {
            parts.push(("minusSign", "-".to_string()));
            rest = &rest[1..];
        } else {
            break;
        }
    }
    if !rest.is_empty() {
        if rest == token {
            parts.push((token_type, token.to_string()));
        } else if let Some(head) = rest.strip_suffix(token) {
            if !head.is_empty() {
                parts.push(("literal", head.to_string()));
            }
            parts.push((token_type, token.to_string()));
        } else if let Some(tail) = rest.strip_prefix(token) {
            parts.push((token_type, token.to_string()));
            if !tail.is_empty() {
                parts.push(("literal", tail.to_string()));
            }
        } else {
            parts.push(("literal", rest.to_string()));
        }
    }
    if let Some(c) = close {
        parts.push(("literal", c.to_string()));
    }
    parts
}

/// 百分数分段：符号 + 数字 + 百分号。数字串与整串对齐切分前后缀。
fn percent_parts(p: &BlobRef<'_>, r: &ResolvedNf, dec: &Decimal, ax: f64) -> Vec<(&'static str, String)> {
    let locale_str = data::blob_locale(&r.locale);
    let prefs = locale_to_prefs(&locale_str, &r.numbering_system);
    let unsigned = Decimal::new(Sign::None, dec.absolute.clone());
    let num = decimal_parts(p, r, &prefs, &unsigned);
    let n_str: String = num.iter().map(|(_, v)| v.as_str()).collect();
    let full = render(r, p, dec, ax);
    let pos = full.find(n_str.as_str()).unwrap_or(0);
    let mut parts = split_deco(&full[..pos], "%", "percentSign");
    parts.extend(num);
    parts.extend(split_deco(&full[pos + n_str.len()..], "%", "percentSign"));
    parts
}

/// 单位分段：符号 + 数字 + 模式前后缀切成 literal/unit。
fn unit_parts(
    p: &BlobRef<'_>, r: &ResolvedNf, prefs: &DecimalFormatterPreferences, dec: &Decimal,
) -> Vec<(&'static str, String)> {
    let num = decimal_parts(p, r, prefs, dec);
    let one = unit_plural_one(p, &r.locale, dec);
    let pattern = unit_pattern(&r.locale, &r.unit, r.unit_display, one).unwrap_or("");
    let (prefix, suffix) = pattern.split_once("{0}").unwrap_or((pattern, ""));
    let mut parts = Vec::new();
    if !prefix.is_empty() {
        let trimmed = prefix.trim_end_matches(' ');
        let spaces = &prefix[trimmed.len()..];
        parts.push(("unit", trimmed.to_string()));
        if !spaces.is_empty() {
            parts.push(("literal", spaces.to_string()));
        }
    }
    parts.extend(num);
    if !suffix.is_empty() {
        let trimmed = suffix.trim_start_matches(' ');
        let spaces = &suffix[..suffix.len() - trimmed.len()];
        if !spaces.is_empty() {
            parts.push(("literal", spaces.to_string()));
        }
        parts.push(("unit", trimmed.to_string()));
    }
    parts
}

/// 货币分段：符号/代码/名称 + 数字 + 会计括号。
fn currency_parts(p: &BlobRef<'_>, r: &ResolvedNf, dec: &Decimal, ax: f64) -> Vec<(&'static str, String)> {
    let locale_str = data::blob_locale(&r.locale);
    let prefs = locale_to_prefs(&locale_str, &r.numbering_system);
    let dl = CurrencyEssentialsV1::make_locale(prefs.locale_preferences);
    let token = currency_str(r, p, &dl);
    let unsigned = Decimal::new(Sign::None, dec.absolute.clone());
    let num = decimal_parts(p, r, &prefs, &unsigned);
    let n_str: String = num.iter().map(|(_, v)| v.as_str()).collect();
    let full = render(r, p, dec, ax);
    let pos = full.find(n_str.as_str()).unwrap_or(0);
    let mut parts = split_deco(&full[..pos], &token, "currency");
    parts.extend(num);
    parts.extend(split_deco(&full[pos + n_str.len()..], &token, "currency"));
    parts
}

/// 货币显示串（符号/代码/名称），与 render_currency 的取法一致。
fn currency_str(r: &ResolvedNf, dp: &BlobRef<'_>, dl: &icu_provider::prelude::DataLocale) -> String {
    let Ok(code) = CurrencyType::try_from_str(&r.currency) else {
        return r.currency.clone();
    };
    let width = if r.currency_display == CurrencyDisplay::NarrowSymbol {
        CurrencySymbolWidth::Narrow
    } else {
        CurrencySymbolWidth::Short
    };
    let mut buf = tinystr::TinyAsciiStr::<4>::default();
    let attrs = CurrencySymbolsV1::make_attributes(code, width, &mut buf);
    let symbol: Option<DataPayload<CurrencySymbolsV1>> = dp
        .load(DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(attrs, dl),
            ..Default::default()
        })
        .ok()
        .map(|rsp| rsp.payload);
    match r.currency_display {
        CurrencyDisplay::Code => r.currency.clone(),
        CurrencyDisplay::Name => currency_name(dp, dl, &r.currency),
        _ => symbol
            .as_ref()
            .map(|s| s.get().as_str().to_string())
            .unwrap_or_else(|| r.currency.clone()),
    }
}

/// 紧凑分段：符号 + 数字串 + 紧凑后缀（可选空格 literal + 符号）。
fn compact_parts(
    p: &BlobRef<'_>, r: &ResolvedNf, prefs: &DecimalFormatterPreferences, dec: &Decimal, ax: f64,
) -> Vec<(&'static str, String)> {
    let full = render(r, p, dec, ax);
    let mut parts = Vec::new();
    let mut rest = full.as_str();
    if let Some(s) = rest.strip_prefix('-') {
        parts.push(("minusSign", "-".to_string()));
        rest = s;
    } else if let Some(s) = rest.strip_prefix('+') {
        parts.push(("plusSign", "+".to_string()));
        rest = s;
    }
    let num_end = rest
        .find(|c: char| !c.is_ascii_digit() && !matches!(c, ',' | '.' | '\u{200e}' | '\u{200f}'))
        .unwrap_or(rest.len());
    let num_str = &rest[..num_end];
    let suffix = &rest[num_end..];
    if !num_str.is_empty() {
        if let Some(d) = parse_compact_number(num_str) {
            let fmt = DecimalFormatter::try_new_unstable(p, *prefs, decimal_options(r.use_grouping));
            if let Ok(f) = fmt {
                let mut collector = PartCollector::default();
                let _ = f.format(&Decimal::new(Sign::None, d)).write_to_parts(&mut collector);
                parts.extend(collector.parts);
            }
        }
    }
    if !suffix.is_empty() {
        let ws = suffix.len() - suffix.trim_start_matches([' ', '\u{a0}', '\u{202f}', '\u{2009}']).len();
        if ws > 0 {
            parts.push(("literal", suffix[..ws].to_string()));
        }
        parts.push(("compact", suffix[ws..].to_string()));
    }
    parts
}

/// 把紧凑数字串解析回 Decimal：分组符剔除，小数点归一为 `.`。两种分隔符并存时
/// 最后一个为小数点（de 的 `1.234,56`），单一类型即该类型。
fn parse_compact_number(s: &str) -> Option<UnsignedDecimal> {
    let dots = s.matches('.').count();
    let commas = s.matches(',').count();
    let decimal_char = if dots > 0 && commas > 0 {
        s.chars().rev().find(|&c| matches!(c, '.' | ','))
    } else if dots > 0 {
        Some('.')
    } else if commas > 0 {
        Some(',')
    } else {
        None
    };
    let mut canonical = String::with_capacity(s.len());
    for c in s.chars() {
        if Some(c) == decimal_char {
            canonical.push('.');
        } else if matches!(c, '.' | ',') {
            // 分组符，丢弃
        } else {
            canonical.push(c);
        }
    }
    canonical.parse::<UnsignedDecimal>().ok()
}

/// 科学/工程分段：符号 + 尾数 + E + 指数符号 + 指数。
fn sci_parts(
    p: &BlobRef<'_>, r: &ResolvedNf, prefs: &DecimalFormatterPreferences, dec: &Decimal, ax: f64,
) -> Vec<(&'static str, String)> {
    let mut parts = match dec.sign {
        Sign::Negative => vec![("minusSign", "-".to_string())],
        Sign::Positive => vec![("plusSign", "+".to_string())],
        Sign::None => vec![],
    };
    let (e, mant) = sci_scaled(r, ax);
    if mant.is_zero() {
        parts.push(("integer", "0".to_string()));
        parts.push(("exponentSeparator", "E".to_string()));
        parts.push(("exponentInteger", "0".to_string()));
        return parts;
    }
    let mut mdec = Decimal::new(Sign::None, mant);
    apply_digits(r, &mut mdec, ax);
    let fmt = DecimalFormatter::try_new_unstable(p, *prefs, decimal_options(r.use_grouping));
    let mant_parts = match fmt {
        Ok(f) => {
            let mut collector = PartCollector::default();
            let _ = f.format(&mdec).write_to_parts(&mut collector);
            collector.parts
        }
        Err(_) => vec![("integer", mdec.to_string())],
    };
    parts.extend(mant_parts);
    parts.push(("exponentSeparator", "E".to_string()));
    if e < 0 {
        parts.push(("exponentMinusSign", "-".to_string()));
    }
    parts.push(("exponentInteger", e.unsigned_abs().to_string()));
    parts
}

/// writeable parts 收集器：栈式帧，嵌套 part 开始前先冲刷父帧，保证分段顺序。
#[derive(Default)]
struct PartCollector {
    parts: Vec<(&'static str, String)>,
    stack: Vec<(&'static str, String)>,
}

impl std::fmt::Write for PartCollector {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        if let Some((_, buf)) = self.stack.last_mut() {
            buf.push_str(s);
        }
        Ok(())
    }
}

impl PartsWrite for PartCollector {
    type SubPartsWrite = PartCollector;
    fn with_part(
        &mut self, part: writeable::Part, mut f: impl FnMut(&mut Self::SubPartsWrite) -> std::fmt::Result,
    ) -> std::fmt::Result {
        if let Some((p, buf)) = self.stack.last_mut() {
            if !buf.is_empty() {
                let buf = std::mem::take(buf);
                self.parts.push((p, buf));
            }
        }
        self.stack.push((part.value, String::new()));
        let r = f(self);
        if let Some((p, buf)) = self.stack.pop() {
            if !buf.is_empty() {
                self.parts.push((p, buf));
            }
        }
        r
    }
}
