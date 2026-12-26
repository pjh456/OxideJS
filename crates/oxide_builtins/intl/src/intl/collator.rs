//! Intl.Collator 实现面：构造器选项解析与校验、`compare` / `resolvedOptions`。
//!
//! 实例的解析后选项存于命名键（普通 JS 对象），品牌判定走类型标签。比较由
//! ICU4X collator 承担：sensitivity 折算 strength 与 case level，
//! ignorePunctuation 折算 alternate handling 与 max variable，numeric /
//! caseFirst / collation 走 locale 偏好。

use icu::collator::options::{AlternateHandling, CaseLevel, CollatorOptions, MaxVariable, Strength};
use icu::collator::{Collator, CollatorPreferences};
use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_runtime_api::{to_boolean, to_object, to_string_full, NativeResult, ProtoKind, VmHost};
use oxide_types::object::{JsObject, PropAttributes};
use oxide_types::value::JsValue;

use super::data;
use super::native::engine_error;
use super::number_format::{
    get_option, get_option_enum, new_plain_object, parse_locale, receiver, resolve_locales, set_prop, unwrap_intl,
};

/// 解析后的 Collator 选项（构造期决议，存于实例命名键的 JS 对象）。
#[derive(Clone)]
struct ResolvedColl {
    locale: String,
    usage: String,
    sensitivity: String,
    ignore_punctuation: bool,
    collation: String,
    numeric: bool,
    case_first: String,
}

/// `Intl.Collator(locales, options)` 构造器：解析并校验选项，决议解析后
/// 选项存入实例命名键，置 Collator 类型标签。
pub fn collator_constructor<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    // 先定实例：选项解析触发嵌套 native 调用会清零构造标记，pick 须先行。
    let (ptr, ret) = match super::native::intl_ctor_pick(vm, args, ProtoKind::CollatorProto, true) {
        Ok(pair) => pair,
        Err(e) => return NativeResult::Err(e),
    };
    let resolved = match parse_coll_options(vm, args) {
        Ok(r) => r,
        Err(e) => return NativeResult::Err(e),
    };
    let opts_obj = store_resolved(vm, &resolved);
    let obj = unsafe { &mut *ptr };
    obj.type_tag = JsObject::OBJ_TYPE_COLLATOR;
    let si = vm.perm_intern("\0colr");
    vm.set_or_create_prop_value(obj, si, opts_obj);
    NativeResult::Ok(ret)
}

/// 解析并校验构造选项，返回决议后的选项（纯决议，不触碰实例）。
fn parse_coll_options<H: VmHost>(vm: &mut H, args: &[u8]) -> Result<ResolvedColl, JsValue> {
    let locales = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    let options_arg = if args.len() < 3 { JsValue::undefined() } else { vm.reg(args[2]) };
    let options = if options_arg.is_undefined() {
        JsValue::undefined()
    } else {
        to_object(options_arg, vm).map_err(|e| engine_error(vm, &e))?
    };

    // 选项读取序：usage 先于 locale 决议（search 与 sort 的 locale 数据不同），
    // 随后 localeMatcher、sensitivity、ignorePunctuation、collation、numeric、caseFirst。
    let usage = get_option_enum(vm, options, "usage", &["sort", "search"], "sort")?;
    let _locale_matcher = get_option_enum(vm, options, "localeMatcher", &["best fit", "lookup"], "best fit")?;
    let sensitivity = get_option_enum(vm, options, "sensitivity", &["base", "accent", "case", "variant"], "variant")?;
    let ignore_opt = get_option(vm, options, "ignorePunctuation")?;
    let ignore_punctuation = if ignore_opt.is_undefined() { false } else { to_boolean(ignore_opt) };
    let collation_opt = get_option(vm, options, "collation")?;
    let numeric_opt = get_option(vm, options, "numeric")?;
    let numeric = if numeric_opt.is_undefined() { false } else { to_boolean(numeric_opt) };
    let case_first_opt = get_option(vm, options, "caseFirst")?;

    let locales_list = resolve_locales(vm, locales, options)?;
    let locale = locales_list[0].clone();

    // collation：选项优先，其次 locale -co-，最后 "default"。
    let collation = if !collation_opt.is_undefined() {
        let c = to_string_full(collation_opt, vm).map_err(|e| engine_error(vm, &e))?;
        if c.is_empty() {
            "default".to_string()
        } else {
            c.to_ascii_lowercase()
        }
    } else {
        let ext = locale_co_extension(&locale);
        if ext.is_empty() {
            "default".to_string()
        } else {
            ext
        }
    };

    // numeric / caseFirst：选项优先，其次 locale -kn- / -kf-，最后默认。
    let locale_kn = locale_kn_extension(&locale);
    let locale_kf = locale_kf_extension(&locale);
    let numeric = if !numeric_opt.is_undefined() {
        numeric
    } else if !locale_kn.is_empty() {
        locale_kn == "true"
    } else {
        false
    };
    let case_first = if !case_first_opt.is_undefined() {
        let cf = to_string_full(case_first_opt, vm).map_err(|e| engine_error(vm, &e))?;
        match cf.as_str() {
            "upper" | "lower" | "false" => cf.to_ascii_lowercase(),
            _ => "false".to_string(),
        }
    } else if !locale_kf.is_empty() {
        locale_kf
    } else {
        "false".to_string()
    };

    let resolved = ResolvedColl {
        locale,
        usage,
        sensitivity,
        ignore_punctuation,
        collation,
        numeric,
        case_first,
    };
    Ok(resolved)
}

/// locale 的 `-u-co-` 扩展值（小写），无则空串。
fn locale_co_extension(locale: &str) -> String {
    ext_value(locale, "co")
}

/// locale 的 `-u-kn-` 扩展值（小写），无则空串。
fn locale_kn_extension(locale: &str) -> String {
    ext_value(locale, "kn")
}

/// locale 的 `-u-kf-` 扩展值（小写），无则空串。
fn locale_kf_extension(locale: &str) -> String {
    ext_value(locale, "kf")
}

/// locale 的 `-u-<key>-` 扩展值（小写），无则空串。
fn ext_value(locale: &str, key: &str) -> String {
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

/// 把解析后选项写入普通 JS 对象（实例命名键载荷 / resolvedOptions 同源）。
fn store_resolved<H: VmHost>(vm: &mut H, r: &ResolvedColl) -> JsValue {
    let obj = new_plain_object(vm);
    {
        let v = vm.new_string_owned(r.locale.clone());
        set_prop(vm, obj, "locale", v);
    }
    {
        let v = vm.new_string_owned(r.usage.clone());
        set_prop(vm, obj, "usage", v);
    }
    {
        let v = vm.new_string_owned(r.sensitivity.clone());
        set_prop(vm, obj, "sensitivity", v);
    }
    set_prop(vm, obj, "ignorePunctuation", JsValue::bool(r.ignore_punctuation));
    {
        let v = vm.new_string_owned(r.collation.clone());
        set_prop(vm, obj, "collation", v);
    }
    set_prop(vm, obj, "numeric", JsValue::bool(r.numeric));
    {
        let v = vm.new_string_owned(r.case_first.clone());
        set_prop(vm, obj, "caseFirst", v);
    }
    obj
}

/// 从实例命名键读回解析后选项。
fn read_resolved<H: VmHost>(vm: &mut H, coll: JsValue) -> ResolvedColl {
    let ptr = coll.as_js_object_ptr();
    let obj = unsafe { &*ptr };
    let si = vm.perm_intern("\0colr");
    let stored = vm.resolve_property(obj, si).unwrap_or(JsValue::undefined());
    let sptr = stored.as_js_object_ptr();
    let so = unsafe { &*sptr };
    let get = |key: &str| -> JsValue {
        let si = vm.perm_intern(key);
        vm.resolve_property(so, si).unwrap_or(JsValue::undefined())
    };
    let str_of = |key: &str| vm.lookup_str(get(key)).unwrap_or_default();
    let bool_of = |key: &str| {
        let v = get(key);
        v.is_bool() && v.as_bool()
    };
    ResolvedColl {
        locale: str_of("locale"),
        usage: str_of("usage"),
        sensitivity: str_of("sensitivity"),
        ignore_punctuation: bool_of("ignorePunctuation"),
        collation: str_of("collation"),
        numeric: bool_of("numeric"),
        case_first: str_of("caseFirst"),
    }
}

/// `get Intl.Collator.prototype.compare`：返回绑定到当前实例的比较函数。
pub fn collator_compare_getter<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let coll = match unwrap_intl(vm, this_val, JsObject::OBJ_TYPE_COLLATOR, ProtoKind::CollatorProto, "compare") {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(e),
    };
    let function_proto = JsValue::from_js_object(vm.builtin_proto(ProtoKind::FunctionProto));
    let mut func = JsObject::new_empty(EMPTY_SHAPE_ID, function_proto);
    func.set_function(true);
    // SAFETY: collator_bound_compare 是合法 NativeFn 函数项。
    func.set_native_fn(Some(unsafe {
        oxide_types::object::NativeFnPtr::from_raw(collator_bound_compare::<H> as *const ())
    }));
    func.set_native_arg_count(2);
    let boxed: Box<JsValue> = Box::new(coll);
    func.set_native_data(Box::into_raw(boxed) as *mut u8);
    let func = vm.alloc_object(func);
    let fo = unsafe { &mut *func };
    let len_si = vm.perm_intern("length");
    let _ = vm.define_data_property(fo, len_si, JsValue::int(2), PropAttributes::new(false, false, true));
    let name_si = vm.perm_intern("name");
    {
        let v = vm.new_string("");
        let _ = vm.define_data_property(fo, name_si, v, PropAttributes::new(false, false, true));
    }
    NativeResult::Ok(JsValue::from_js_object(func))
}

/// 绑定比较函数：从 callee（reg 254）的 native_data 盒取回实例，比较两个实参。
pub fn collator_bound_compare<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let callee = vm.reg(254);
    let coll = match callee.as_js_object_ptr() {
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
    let x_val = if args.len() < 2 { JsValue::undefined() } else { vm.reg(args[1]) };
    let y_val = if args.len() < 3 { JsValue::undefined() } else { vm.reg(args[2]) };
    let x = match to_string_full(x_val, vm) {
        Ok(s) => s,
        Err(e) => return NativeResult::Err(engine_error(vm, &e)),
    };
    let y = match to_string_full(y_val, vm) {
        Ok(s) => s,
        Err(e) => return NativeResult::Err(engine_error(vm, &e)),
    };
    let r = read_resolved(vm, coll);
    let n = compare_strings(&r, &x, &y);
    NativeResult::Ok(JsValue::float(n))
}

/// 比较主流程：ICU4X collator 的 Ordering 折算为 -1 / 0 / 1。
fn compare_strings(r: &ResolvedColl, x: &str, y: &str) -> f64 {
    data::with_blob(|dp| {
        let prefs = coll_prefs(r);
        let options = coll_options(r);
        match Collator::try_new_unstable(&dp, prefs, options) {
            Ok(c) => match c.as_borrowed().compare(x, y) {
                std::cmp::Ordering::Less => -1.0,
                std::cmp::Ordering::Equal => 0.0,
                std::cmp::Ordering::Greater => 1.0,
            },
            Err(_) => f64::from(x.cmp(y) as i8),
        }
    })
}

/// ICU4X collator 偏好：locale 串带 -co/-kn/-kf。
fn coll_prefs(r: &ResolvedColl) -> CollatorPreferences {
    let mut l = super::number_format::strip_ext_key(&r.locale, "co");
    l = super::number_format::strip_ext_key(&l, "kn");
    l = super::number_format::strip_ext_key(&l, "kf");
    let mut ext: Vec<String> = Vec::new();
    if r.collation != "default" {
        ext.push(format!("co-{}", r.collation));
    }
    ext.push(format!("kn-{}", if r.numeric { "true" } else { "false" }));
    ext.push(format!("kf-{}", r.case_first));
    let s = format!("{l}-u-{}", ext.join("-"));
    let loc = parse_locale(&s);
    CollatorPreferences::from(&loc)
}

/// ICU4X collator 选项：sensitivity / ignorePunctuation 折算。
fn coll_options(r: &ResolvedColl) -> CollatorOptions {
    let mut options = CollatorOptions::default();
    options.strength = Some(match r.sensitivity.as_str() {
        "base" => Strength::Primary,
        "accent" => Strength::Secondary,
        "case" => Strength::Primary,
        _ => Strength::Tertiary,
    });
    if r.sensitivity == "case" {
        options.case_level = Some(CaseLevel::On);
    }
    if r.ignore_punctuation {
        options.alternate_handling = Some(AlternateHandling::Shifted);
        options.max_variable = Some(MaxVariable::Punctuation);
    }
    options
}

/// `Intl.Collator.prototype.resolvedOptions()`：解析后选项的普通对象副本。
pub fn collator_resolved_options<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let coll = match receiver(
        vm,
        args,
        JsObject::OBJ_TYPE_COLLATOR,
        ProtoKind::CollatorProto,
        "Intl.Collator.prototype.resolvedOptions",
    ) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(e),
    };
    let r = read_resolved(vm, coll);
    let obj = store_resolved(vm, &r);
    NativeResult::Ok(obj)
}
