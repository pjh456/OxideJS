//! Intl.PluralRules 实现面：构造器选项解析、`select` / `selectRange` /
//! `resolvedOptions`。
//!
//! 实例的解析后选项存于 prop 0（普通 JS 对象），品牌判定走类型标签。复数类别由
//! ICU4X `PluralRules` / `PluralRulesWithRanges` 给出；位数与舍入沿用 NumberFormat
//! 的 fixed_decimal 管线，紧凑记数按压缩尾数取操作数。

use fixed_decimal::{Decimal, FloatPrecision, Sign};
use icu::plurals::{
    PluralCategory, PluralOperands, PluralRuleType, PluralRules as IcuPluralRules, PluralRulesOptions,
    PluralRulesPreferences, PluralRulesWithRanges,
};
use oxide_runtime_api::{
    to_integer_or_infinity, to_number_full, to_object, to_string_full, NativeResult, ProtoKind, VmHost,
};
use oxide_types::object::JsObject;
use oxide_types::value::JsValue;

use super::data::{self, BlobRef};
use super::native::{engine_error, make_array_from_list};
use super::number_format::{
    default_number_option, get_option, get_option_enum, increment_for, locale_nu_extension, new_plain_object, receiver,
    resolve_locales, set_prop, DEFAULT_LOCALE,
};

#[derive(Clone, Copy, PartialEq)]
enum PlType {
    Cardinal,
    Ordinal,
}

#[derive(Clone, Copy, PartialEq)]
enum Notation {
    Standard,
    Compact,
    Engineering,
    Scientific,
}

#[derive(Clone, Copy, PartialEq)]
enum RoundingMode {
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
enum RoundingPriority {
    Auto,
    MorePrecision,
    LessPrecision,
}

#[derive(Clone, Copy, PartialEq)]
enum TrailingZero {
    Auto,
    StripIfInteger,
}

/// 解析后的 PluralRules 选项。
#[derive(Clone)]
struct ResolvedPr {
    locale: String,
    numbering_system: String,
    kind: PlType,
    notation: Notation,
    compact_display: Option<String>,
    min_integer_digits: u16,
    min_fraction_digits: u16,
    max_fraction_digits: u16,
    min_sig_digits: Option<u8>,
    max_sig_digits: Option<u8>,
    rounding_increment: u32,
    rounding_mode: RoundingMode,
    rounding_priority: RoundingPriority,
    trailing_zero: TrailingZero,
}

/// `Intl.PluralRules(locales, options)` 构造器。
pub fn plural_rules_constructor<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    // 先定实例：选项解析会触发嵌套 native 调用，清零构造标记，故 pick 必须先行。
    let (ptr, ret) = match super::native::intl_ctor_pick(vm, args, ProtoKind::PluralRulesProto, false) {
        Ok(pair) => pair,
        Err(e) => return NativeResult::Err(e),
    };
    let resolved = match parse_pr_options(vm, args) {
        Ok(r) => r,
        Err(e) => return NativeResult::Err(e),
    };
    let opts_obj = store_resolved_pr(vm, &resolved);
    let obj = unsafe { &mut *ptr };
    obj.type_tag = JsObject::OBJ_TYPE_PLURAL_RULES;
    obj.set_prop_at(0, opts_obj);
    NativeResult::Ok(ret)
}

/// 解析并校验构造选项，返回决议后的选项。
fn parse_pr_options<H: VmHost>(vm: &mut H, args: &[u8]) -> Result<ResolvedPr, JsValue> {
    let locales = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    let options_arg = if args.len() < 3 { JsValue::undefined() } else { vm.reg(args[2]) };
    let options = if options_arg.is_undefined() {
        JsValue::undefined()
    } else {
        to_object(options_arg, vm).map_err(|e| engine_error(vm, &e))?
    };

    // 选项读取序：localeMatcher、type、numberingSystem、notation、compactDisplay、
    // 各 digit 选项、roundingIncrement、roundingMode、roundingPriority、trailingZeroDisplay。
    let _locale_matcher = get_option_enum(vm, options, "localeMatcher", &["best fit", "lookup"], "best fit")?;
    let kind_str = get_option_enum(vm, options, "type", &["cardinal", "ordinal"], "cardinal")?;
    let numbering_system_opt = get_option(vm, options, "numberingSystem")?;
    let notation_str =
        get_option_enum(vm, options, "notation", &["standard", "compact", "engineering", "scientific"], "standard")?;
    let compact_display_opt = get_option_enum(vm, options, "compactDisplay", &["short", "long"], "short")?;
    let min_integer_digits = get_option(vm, options, "minimumIntegerDigits")?;
    let min_fraction_digits = get_option(vm, options, "minimumFractionDigits")?;
    let max_fraction_digits = get_option(vm, options, "maximumFractionDigits")?;
    let min_sig_digits = get_option(vm, options, "minimumSignificantDigits")?;
    let max_sig_digits = get_option(vm, options, "maximumSignificantDigits")?;
    let rounding_increment = get_option(vm, options, "roundingIncrement")?;
    let rounding_mode = get_option_enum(
        vm,
        options,
        "roundingMode",
        &[
            "ceil",
            "floor",
            "expand",
            "trunc",
            "halfCeil",
            "halfFloor",
            "halfExpand",
            "halfTrunc",
            "halfEven",
        ],
        "halfExpand",
    )?;
    let rounding_priority =
        get_option_enum(vm, options, "roundingPriority", &["auto", "morePrecision", "lessPrecision"], "auto")?;
    let trailing_zero = get_option_enum(vm, options, "trailingZeroDisplay", &["auto", "stripIfInteger"], "auto")?;

    let locales_list = resolve_locales(vm, locales, options)?;
    let locale = locales_list[0].clone();

    let numbering_system = if !numbering_system_opt.is_undefined() {
        let ns = to_string_full(numbering_system_opt, vm).map_err(|e| engine_error(vm, &e))?;
        if !super::number_format::valid_numbering_system(&ns) {
            return Err(crate::error::create_range_error(vm, "invalid numbering system"));
        }
        ns.to_ascii_lowercase()
    } else {
        locale_nu_extension(&locale)
    };

    let mid = if min_integer_digits.is_undefined() {
        1.0
    } else {
        default_number_option(vm, min_integer_digits, 0.0, 21.0)?
    };
    let mnfd = if min_fraction_digits.is_undefined() {
        0.0
    } else {
        default_number_option(vm, min_fraction_digits, 0.0, 100.0)?
    };
    let mxfd = if max_fraction_digits.is_undefined() {
        mnfd.max(3.0)
    } else {
        default_number_option(vm, max_fraction_digits, 0.0, 100.0)?.max(mnfd)
    };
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
    let rounding_increment_value = if rounding_increment.is_undefined() {
        1u32
    } else {
        let n = to_integer_or_infinity(rounding_increment);
        if !n.is_finite() || n < 1.0 || n > u32::MAX as f64 {
            return Err(crate::error::create_range_error(vm, "invalid rounding increment"));
        }
        n as u32
    };
    let resolved = ResolvedPr {
        locale: locale.clone(),
        numbering_system,
        kind: if kind_str == "ordinal" { PlType::Ordinal } else { PlType::Cardinal },
        compact_display: if notation_str == "compact" { Some(compact_display_opt) } else { None },
        notation: match notation_str.as_str() {
            "compact" => Notation::Compact,
            "engineering" => Notation::Engineering,
            "scientific" => Notation::Scientific,
            _ => Notation::Standard,
        },
        min_integer_digits: mid as u16,
        min_fraction_digits: mnfd as u16,
        max_fraction_digits: mxfd as u16,
        min_sig_digits: min_sd,
        max_sig_digits: max_sd,
        rounding_increment: rounding_increment_value,
        rounding_mode: match rounding_mode.as_str() {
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
        rounding_priority: match rounding_priority.as_str() {
            "morePrecision" => RoundingPriority::MorePrecision,
            "lessPrecision" => RoundingPriority::LessPrecision,
            _ => RoundingPriority::Auto,
        },
        trailing_zero: if trailing_zero == "stripIfInteger" {
            TrailingZero::StripIfInteger
        } else {
            TrailingZero::Auto
        },
    };

    Ok(resolved)
}

fn store_resolved_pr<H: VmHost>(vm: &mut H, r: &ResolvedPr) -> JsValue {
    let obj = new_plain_object(vm);
    {
        let v = vm.new_string_owned(r.locale.clone());
        set_prop(vm, obj, "locale", v);
    }
    {
        let v = vm.new_string_owned(r.numbering_system.clone());
        set_prop(vm, obj, "numberingSystem", v);
    }
    let kind = if r.kind == PlType::Ordinal { "ordinal" } else { "cardinal" };
    {
        let v = vm.new_string(kind);
        set_prop(vm, obj, "type", v);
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
    if let Some(cd) = r.compact_display.as_deref() {
        let v = vm.new_string_owned(cd.to_string());
        set_prop(vm, obj, "compactDisplay", v);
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
    // pluralCategories：locale 类别按 zero/one/two/few/many/other 序。
    let categories = plural_categories(r);
    let items: Vec<JsValue> = categories.iter().map(|c| vm.new_string(c)).collect();
    {
        let v = make_array_from_list(vm, &items);
        set_prop(vm, obj, "pluralCategories", v);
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

fn read_resolved_pr<H: VmHost>(vm: &mut H, pr: JsValue) -> ResolvedPr {
    let ptr = pr.as_js_object_ptr();
    let obj = unsafe { &*ptr };
    let stored = obj.get_prop_at(0);
    let sptr = stored.as_js_object_ptr();
    let so = unsafe { &*sptr };
    let get = |key: &str| -> JsValue {
        let si = vm.perm_intern(key);
        vm.resolve_property(so, si).unwrap_or(JsValue::undefined())
    };
    let str_of = |key: &str| vm.lookup_str(get(key)).unwrap_or_default();
    let num_of = |key: &str| -> f64 {
        let v = get(key);
        if v.is_int() {
            v.as_int() as f64
        } else if v.is_double() {
            v.as_double()
        } else {
            0.0
        }
    };
    let has_min_sd = !get("minimumSignificantDigits").is_undefined();
    let has_max_sd = !get("maximumSignificantDigits").is_undefined();
    ResolvedPr {
        locale: str_of("locale"),
        numbering_system: str_of("numberingSystem"),
        kind: if str_of("type") == "ordinal" { PlType::Ordinal } else { PlType::Cardinal },
        compact_display: {
            let cd = str_of("compactDisplay");
            if cd.is_empty() {
                None
            } else {
                Some(cd)
            }
        },
        notation: match str_of("notation").as_str() {
            "compact" => Notation::Compact,
            "engineering" => Notation::Engineering,
            "scientific" => Notation::Scientific,
            _ => Notation::Standard,
        },
        min_integer_digits: num_of("minimumIntegerDigits") as u16,
        min_fraction_digits: num_of("minimumFractionDigits") as u16,
        max_fraction_digits: num_of("maximumFractionDigits") as u16,
        min_sig_digits: if has_min_sd { Some(num_of("minimumSignificantDigits") as u8) } else { None },
        max_sig_digits: if has_max_sd { Some(num_of("maximumSignificantDigits") as u8) } else { None },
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
        trailing_zero: if str_of("trailingZeroDisplay") == "stripIfInteger" {
            TrailingZero::StripIfInteger
        } else {
            TrailingZero::Auto
        },
    }
}

/// locale 的复数类别（zero/one/two/few/many/other 序）。
fn plural_categories(r: &ResolvedPr) -> Vec<&'static str> {
    data::with_blob(|p| {
        let prefs = pr_prefs(&r.locale, &r.numbering_system);
        let options = PluralRulesOptions::default().with_type(if r.kind == PlType::Ordinal {
            PluralRuleType::Ordinal
        } else {
            PluralRuleType::Cardinal
        });
        let rules = match IcuPluralRules::try_new_unstable(&p, prefs, options) {
            Ok(rules) => rules,
            Err(_) => return Vec::new(),
        };
        let mut out: Vec<&'static str> = Vec::new();
        for cat in rules.categories() {
            out.push(category_str(cat));
        }
        out
    })
}

fn category_str(cat: PluralCategory) -> &'static str {
    match cat {
        PluralCategory::Zero => "zero",
        PluralCategory::One => "one",
        PluralCategory::Two => "two",
        PluralCategory::Few => "few",
        PluralCategory::Many => "many",
        PluralCategory::Other => "other",
    }
}

fn pr_prefs(locale: &str, nu: &str) -> PluralRulesPreferences {
    let mut s = String::from(locale);
    if !nu.is_empty() && locale_nu_extension(locale).is_empty() {
        s.push_str(&format!("-u-nu-{nu}"));
    }
    let l = super::number_format::parse_locale(&s);
    PluralRulesPreferences::from(&l)
}

/// `Intl.PluralRules.prototype.select(n)`。
pub fn plural_rules_select<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let pr = match receiver(
        vm,
        args,
        JsObject::OBJ_TYPE_PLURAL_RULES,
        ProtoKind::PluralRulesProto,
        "Intl.PluralRules.prototype.select",
    ) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(e),
    };
    let value = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    let x = match to_number_full(value, vm) {
        Ok(x) => x,
        Err(e) => return NativeResult::Err(engine_error(vm, &e)),
    };
    let r = read_resolved_pr(vm, pr);
    let cat = select_category(&r, x);
    NativeResult::Ok(vm.new_string(cat))
}

/// 复数类别决议：非有限 → other；位数舍入后取操作数。
fn select_category(r: &ResolvedPr, x: f64) -> &'static str {
    if !x.is_finite() {
        return "other";
    }
    let sign = pick_sign_from_negative(x.is_sign_negative());
    let ax = x.abs();
    let mut dec = match Decimal::try_from_f64(ax, FloatPrecision::SignificantDigits(17)) {
        Ok(d) => d,
        Err(_) => return "other",
    };
    apply_digits_pr(r, &mut dec);
    dec.sign = sign;
    data::with_blob(|p| {
        let prefs = pr_prefs(&r.locale, &r.numbering_system);
        let options = PluralRulesOptions::default().with_type(if r.kind == PlType::Ordinal {
            PluralRuleType::Ordinal
        } else {
            PluralRuleType::Cardinal
        });
        let rules = match IcuPluralRules::try_new_unstable(&p, prefs, options) {
            Ok(rules) => rules,
            Err(_) => return "other",
        };
        let operands = operands_for(r, &dec);
        category_str(rules.category_for(operands))
    })
}

fn pick_sign_from_negative(negative: bool) -> Sign {
    if negative {
        Sign::Negative
    } else {
        Sign::None
    }
}

/// 复数操作数：紧凑记数取压缩尾数，其余取十进制值。
fn operands_for(r: &ResolvedPr, dec: &Decimal) -> PluralOperands {
    if r.notation == Notation::Compact {
        if dec.absolute.is_zero() {
            return PluralOperands::from(0u64);
        }
        let d = dec.absolute.nonzero_magnitude_start() + 1;
        let exp = ((d - 1) / 3) * 3;
        let mut mant = dec.absolute.clone();
        mant.multiply_pow10(-exp);
        return PluralOperands::from_significand_and_exponent(&mant, exp.max(0) as u8);
    }
    PluralOperands::from(&dec.absolute)
}

/// PluralRules 的位数舍入（无 useGrouping/signDisplay 介入）。
fn apply_digits_pr(r: &ResolvedPr, dec: &mut Decimal) {
    let mode = match r.rounding_mode {
        RoundingMode::Ceil | RoundingMode::Expand => fixed_decimal::UnsignedRoundingMode::Expand,
        RoundingMode::Floor | RoundingMode::Trunc => fixed_decimal::UnsignedRoundingMode::Trunc,
        RoundingMode::HalfCeil | RoundingMode::HalfExpand => fixed_decimal::UnsignedRoundingMode::HalfExpand,
        RoundingMode::HalfFloor | RoundingMode::HalfTrunc => fixed_decimal::UnsignedRoundingMode::HalfTrunc,
        RoundingMode::HalfEven => fixed_decimal::UnsignedRoundingMode::HalfEven,
    };
    let inc = increment_for(r.rounding_increment);
    if r.max_sig_digits.is_some() {
        if dec.absolute.is_zero() {
            return;
        }
        let maxsd = r.max_sig_digits.unwrap_or(21) as i16;
        let start = dec.absolute.nonzero_magnitude_start();
        let pos = start - (maxsd - 1);
        dec.absolute.round_with_mode_and_increment(pos, mode, inc);
        if let Some(minsd) = r.min_sig_digits {
            let d2 = dec.absolute.nonzero_magnitude_end() - dec.absolute.nonzero_magnitude_start() + 1;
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

/// `Intl.PluralRules.prototype.selectRange(start, end)`。
pub fn plural_rules_select_range<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let pr = match receiver(
        vm,
        args,
        JsObject::OBJ_TYPE_PLURAL_RULES,
        ProtoKind::PluralRulesProto,
        "Intl.PluralRules.prototype.selectRange",
    ) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(e),
    };
    let start = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    let end = if args.len() < 3 { JsValue::undefined() } else { vm.reg(args[2]) };
    if start.is_undefined() || end.is_undefined() {
        return NativeResult::Err(crate::error::create_type_error(vm, "selectRange requires two arguments"));
    }
    let x = match to_number_full(start, vm) {
        Ok(x) => x,
        Err(e) => return NativeResult::Err(engine_error(vm, &e)),
    };
    let y = match to_number_full(end, vm) {
        Ok(y) => y,
        Err(e) => return NativeResult::Err(engine_error(vm, &e)),
    };
    if x.is_nan() || y.is_nan() {
        return NativeResult::Err(crate::error::create_range_error(vm, "selectRange range is NaN"));
    }
    let r = read_resolved_pr(vm, pr);
    let cat = data::with_blob(|p| {
        let prefs = pr_prefs(&r.locale, &r.numbering_system);
        let options = PluralRulesOptions::default().with_type(if r.kind == PlType::Ordinal {
            PluralRuleType::Ordinal
        } else {
            PluralRuleType::Cardinal
        });
        let ranges = match PluralRulesWithRanges::try_new_unstable(&p, prefs, options) {
            Ok(ranges) => ranges,
            Err(_) => return "other",
        };
        let mut dx = Decimal::try_from_f64(x.abs(), FloatPrecision::SignificantDigits(17)).unwrap_or_default();
        let mut dy = Decimal::try_from_f64(y.abs(), FloatPrecision::SignificantDigits(17)).unwrap_or_default();
        apply_digits_pr(&r, &mut dx);
        apply_digits_pr(&r, &mut dy);
        let ox = operands_for(&r, &dx);
        let oy = operands_for(&r, &dy);
        let cx = ranges.rules().category_for(ox);
        let cy = ranges.rules().category_for(oy);
        if cx == PluralCategory::Other && cy == PluralCategory::Other {
            return "other";
        }
        if cx == cy {
            return category_str(cx);
        }
        category_str(ranges.resolve_range(cx, cy))
    });
    NativeResult::Ok(vm.new_string(cat))
}

/// `Intl.PluralRules.prototype.resolvedOptions()`。
pub fn plural_rules_resolved_options<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let pr = match receiver(
        vm,
        args,
        JsObject::OBJ_TYPE_PLURAL_RULES,
        ProtoKind::PluralRulesProto,
        "Intl.PluralRules.prototype.resolvedOptions",
    ) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(e),
    };
    let r = read_resolved_pr(vm, pr);
    let obj = store_resolved_pr(vm, &r);
    NativeResult::Ok(obj)
}

/// 抑制未使用告警的占位（DEFAULT_LOCALE 在 resolve_locales 内使用）。
const _: &str = DEFAULT_LOCALE;
const _: fn(BlobRef<'_>) = |_| {};
