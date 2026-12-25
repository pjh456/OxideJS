//! 内置声明式 spec 汇总：global 普通函数、核心构造器（Object/Function/Error 及
//! 子类型/stub）、各原型与单例对象方法表，按调用方 VM 类型单态化。表序即安装顺序。

use oxide_runtime_api::{BuiltinConstValue, BuiltinCtorSlot, BuiltinRegistry, BuiltinSpec, VmHost};

/// 建目标 VM 类型的内置 spec 注册表：global 普通函数（含 `__module*` 模块
/// 求值辅助，`__moduleWaitAll` 由 VM 侧注册时追加）、核心构造器、Object/
/// Function/Error 原型方法与 Reflect/console/stub 表。
pub fn build_builtin_specs<V: VmHost>() -> BuiltinRegistry {
    let mut specs: Vec<BuiltinSpec> = Vec::new();
    // global 普通函数：历史两张手写表（脏重建路径 12 个、新建 VM 路径 23 个）
    // 的并集；安装器按名幂等，重复经过不产生双份属性。
    for (name, fn_ptr, nargs) in [
        ("parseInt", crate::number::number_parse_int::<V> as *const (), 2),
        ("parseFloat", crate::number::number_parse_float::<V> as *const (), 1),
        ("isNaN", crate::global::global_is_nan::<V> as *const (), 1),
        ("isFinite", crate::global::global_is_finite::<V> as *const (), 1),
        ("escape", crate::global::js_escape::<V> as *const (), 1),
        ("unescape", crate::global::js_unescape::<V> as *const (), 1),
        ("encodeURI", crate::global::encode_uri::<V> as *const (), 1),
        ("decodeURI", crate::global::decode_uri::<V> as *const (), 1),
        ("encodeURIComponent", crate::global::encode_uri_component::<V> as *const (), 1),
        ("decodeURIComponent", crate::global::decode_uri_component::<V> as *const (), 1),
        ("eval", crate::eval::eval::<V> as *const (), 1),
        ("structuredClone", crate::structured_clone::structured_clone_entry::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::global_function(name, nargs, fn_ptr));
    }
    // `__module*` 模块求值辅助（import 实现；非 JS 标准全局）。
    for (name, fn_ptr, nargs) in [
        ("__moduleObject", crate::module::module_object::<V> as *const (), 0),
        ("__modulePreRegister", crate::module::module_pre_register::<V> as *const (), 3),
        ("__moduleSet", crate::module::module_set::<V> as *const (), 3),
        ("__moduleSetCell", crate::module::module_set_cell::<V> as *const (), 3),
        ("__moduleSetReexport", crate::module::module_set_reexport::<V> as *const (), 5),
        ("__moduleAlias", crate::module::module_alias::<V> as *const (), 3),
        ("__moduleGet", crate::module::module_get::<V> as *const (), 2),
        ("__moduleLinkGet", crate::module::module_link_get::<V> as *const (), 2),
        ("__moduleStar", crate::module::module_star::<V> as *const (), 3),
        ("__moduleSeal", crate::module::module_seal::<V> as *const (), 1),
        ("__moduleEval", crate::module::module_eval::<V> as *const (), 1),
        ("__moduleDeferObject", crate::module::module_defer_object::<V> as *const (), 3),
        ("__moduleData", crate::module::module_data::<V> as *const (), 2),
        ("__moduleSourceObject", crate::module::module_source_object::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::global_function(name, nargs, fn_ptr));
    }
    // Object 核心构造器（global 槽 + 构造器面）。
    specs.push(BuiltinSpec::global_constructor(
        "Object",
        BuiltinCtorSlot::ObjectConstructor,
        1,
        1,
        crate::object::object_constructor::<V> as *const (),
    ));
    // Object 原型命名方法（描述符非枚举由 bind_method 统一设置）。
    for (name, fn_ptr, nargs) in [
        ("toString", crate::object::object_proto_to_string::<V> as *const (), 0),
        ("valueOf", crate::object::object_proto_value_of::<V> as *const (), 0),
        ("isPrototypeOf", crate::object::object_proto_is_prototype_of::<V> as *const (), 1),
        ("toLocaleString", crate::object::object_proto_to_locale_string::<V> as *const (), 0),
        ("__defineGetter__", crate::object::object_proto_define_getter::<V> as *const (), 2),
        ("__defineSetter__", crate::object::object_proto_define_setter::<V> as *const (), 2),
        ("__lookupGetter__", crate::object::object_proto_lookup_getter::<V> as *const (), 1),
        ("__lookupSetter__", crate::object::object_proto_lookup_setter::<V> as *const (), 1),
        ("toSource", crate::to_source::to_source_object::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::object_proto_method(name, nargs, fn_ptr));
    }
    // Function 核心构造器（global 槽 + 构造器面，length=1）。
    specs.push(BuiltinSpec::global_constructor(
        "Function",
        BuiltinCtorSlot::FunctionConstructor,
        1,
        1,
        crate::function::function_constructor::<V> as *const (),
    ));
    // Function.prototype 遗留扩展（描述符非枚举由 bind_method 统一设置）。
    specs.push(BuiltinSpec::function_proto_method(
        "toSource",
        0,
        crate::to_source::to_source_function::<V> as *const (),
    ));
    // Error 核心构造器（global 槽 + 构造器面，length=1）。
    specs.push(BuiltinSpec::global_constructor(
        "Error",
        BuiltinCtorSlot::ErrorConstructor,
        1,
        1,
        crate::error::error_constructor::<V> as *const (),
    ));
    // Error 子类型构造器（global 槽 + Box 构造器面；SuppressedError 为三参构造器）。
    for (name, ctor_slot, ctor_fn, nargs) in [
        (
            "TypeError",
            BuiltinCtorSlot::TypeErrorConstructor,
            crate::error::type_error_constructor::<V> as *const (),
            1,
        ),
        (
            "ReferenceError",
            BuiltinCtorSlot::ReferenceErrorConstructor,
            crate::error::reference_error_constructor::<V> as *const (),
            1,
        ),
        (
            "RangeError",
            BuiltinCtorSlot::RangeErrorConstructor,
            crate::error::range_error_constructor::<V> as *const (),
            1,
        ),
        (
            "SyntaxError",
            BuiltinCtorSlot::SyntaxErrorConstructor,
            crate::error::syntax_error_constructor::<V> as *const (),
            1,
        ),
        (
            "URIError",
            BuiltinCtorSlot::URIErrorConstructor,
            crate::error::uri_error_constructor::<V> as *const (),
            1,
        ),
        (
            "EvalError",
            BuiltinCtorSlot::EvalErrorConstructor,
            crate::error::eval_error_constructor::<V> as *const (),
            1,
        ),
        (
            "SuppressedError",
            BuiltinCtorSlot::SuppressedErrorConstructor,
            crate::error::suppressed_error_constructor::<V> as *const (),
            3,
        ),
    ] {
        specs.push(BuiltinSpec::global_constructor(name, ctor_slot, nargs, nargs, ctor_fn));
    }
    // Error.prototype 遗留扩展。
    specs.push(BuiltinSpec::error_proto_method(
        "toSource",
        0,
        crate::to_source::to_source_error::<V> as *const (),
    ));
    // Reflect 单例方法（Reflect 对象由 VM 侧 Box 自建，方法表来自这里）。
    for (name, fn_ptr, nargs) in [
        ("apply", crate::reflect::reflect_apply::<V> as *const (), 3),
        ("construct", crate::reflect::reflect_construct::<V> as *const (), 2),
        ("defineProperty", crate::reflect::reflect_define_property::<V> as *const (), 3),
        ("deleteProperty", crate::reflect::reflect_delete_property::<V> as *const (), 2),
        ("get", crate::reflect::reflect_get::<V> as *const (), 2),
        (
            "getOwnPropertyDescriptor",
            crate::reflect::reflect_get_own_property_descriptor::<V> as *const (),
            2,
        ),
        ("getPrototypeOf", crate::reflect::reflect_get_prototype_of::<V> as *const (), 1),
        ("has", crate::reflect::reflect_has::<V> as *const (), 2),
        ("isExtensible", crate::reflect::reflect_is_extensible::<V> as *const (), 1),
        ("ownKeys", crate::reflect::reflect_own_keys::<V> as *const (), 1),
        ("preventExtensions", crate::reflect::reflect_prevent_extensions::<V> as *const (), 1),
        ("set", crate::reflect::reflect_set::<V> as *const (), 3),
        ("setPrototypeOf", crate::reflect::reflect_set_prototype_of::<V> as *const (), 2),
    ] {
        specs.push(BuiltinSpec::reflect_method(name, nargs, fn_ptr));
    }
    // console 方法（console 对象占 BuiltinWorld P 槽，方法表来自这里）。
    for (name, fn_ptr, nargs) in [
        ("log", crate::console::log::<V> as *const (), 1),
        ("warn", crate::console::warn::<V> as *const (), 1),
        ("error", crate::console::error::<V> as *const (), 1),
        ("info", crate::console::info::<V> as *const (), 1),
        ("debug", crate::console::debug::<V> as *const (), 1),
        ("trace", crate::console::trace::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::console_method(name, nargs, fn_ptr));
    }
    // 未实现内置的 stub 构造器：原型对象与 constructor 回指由 VM 侧补装。
    specs.push(BuiltinSpec::global_constructor(
        "WeakRef",
        BuiltinCtorSlot::WeakRefStub,
        1,
        1,
        crate::stubs::weakref_stub::<V> as *const (),
    ));
    specs.push(BuiltinSpec::global_constructor(
        "FinalizationRegistry",
        BuiltinCtorSlot::FinalizationRegistryStub,
        1,
        1,
        crate::stubs::finalization_registry_stub::<V> as *const (),
    ));
    // String 构造器与原型（表序即原手工安装顺序）。
    specs.push(BuiltinSpec::global_constructor(
        "String",
        BuiltinCtorSlot::StringConstructor,
        1,
        1,
        crate::string::string_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("toString", crate::string::string_to_string::<V> as *const (), 0),
        ("toSource", crate::to_source::to_source_string::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::StringConstructor, nargs, fn_ptr));
    }
    specs.push(BuiltinSpec::proto_symbol_method(
        "[Symbol.iterator]",
        BuiltinCtorSlot::StringConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_ITERATOR,
        0,
        crate::string::string_symbol_iterator::<V> as *const (),
    ));
    // Number 构造器、静态方法、常量与原型方法。
    specs.push(BuiltinSpec::global_constructor(
        "Number",
        BuiltinCtorSlot::NumberConstructor,
        1,
        1,
        crate::number::number_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("isNaN", crate::number::number_is_nan::<V> as *const (), 1),
        ("isFinite", crate::number::number_is_finite::<V> as *const (), 1),
        ("isInteger", crate::number::number_is_integer::<V> as *const (), 1),
        ("isSafeInteger", crate::number::number_is_safe_integer::<V> as *const (), 1),
        // parseInt 形式参数为 (string, radix)，length 按规范取 2。
        ("parseInt", crate::number::number_parse_int::<V> as *const (), 2),
        ("parseFloat", crate::number::number_parse_float::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::NumberConstructor, nargs, fn_ptr));
    }
    for (name, value) in [
        ("EPSILON", BuiltinConstValue::Float(2.220446049250313e-16)),
        ("MAX_SAFE_INTEGER", BuiltinConstValue::Float(9007199254740991f64)),
        ("MIN_SAFE_INTEGER", BuiltinConstValue::Float(-9007199254740991f64)),
        ("MAX_VALUE", BuiltinConstValue::Float(1.7976931348623157e308)),
        ("MIN_VALUE", BuiltinConstValue::Float(5e-324)),
        ("NaN", BuiltinConstValue::Float(f64::NAN)),
        ("NEGATIVE_INFINITY", BuiltinConstValue::Float(f64::NEG_INFINITY)),
        ("POSITIVE_INFINITY", BuiltinConstValue::Float(f64::INFINITY)),
    ] {
        specs.push(BuiltinSpec::ctor_const(name, BuiltinCtorSlot::NumberConstructor, value));
    }
    for (name, fn_ptr, nargs) in [
        ("toString", crate::number::number_to_string::<V> as *const (), 1),
        ("toFixed", crate::number::number_to_fixed::<V> as *const (), 1),
        ("toExponential", crate::number::number_to_exponential::<V> as *const (), 1),
        ("toPrecision", crate::number::number_to_precision::<V> as *const (), 1),
        // toLocaleString 为 Number.prototype 的 own 属性（规范 21.7.3.25）：
        // 保留参数不计 length（length 0），locale 参数忽略、恒十进制。
        ("toLocaleString", crate::number::number_to_locale_string::<V> as *const (), 0),
        ("valueOf", crate::number::number_value_of::<V> as *const (), 0),
        ("toSource", crate::to_source::to_source_number::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::NumberConstructor, nargs, fn_ptr));
    }
    // Math 单例：全局槽、方法与常量。
    specs.push(BuiltinSpec::global_value("Math", BuiltinCtorSlot::MathObject));
    for (name, fn_ptr, nargs) in [
        ("abs", crate::math::math_abs::<V> as *const (), 1),
        ("acos", crate::math::math_acos::<V> as *const (), 1),
        ("asin", crate::math::math_asin::<V> as *const (), 1),
        ("atan", crate::math::math_atan::<V> as *const (), 1),
        ("atan2", crate::math::math_atan2::<V> as *const (), 2),
        ("cbrt", crate::math::math_cbrt::<V> as *const (), 1),
        ("ceil", crate::math::math_ceil::<V> as *const (), 1),
        ("cos", crate::math::math_cos::<V> as *const (), 1),
        ("cosh", crate::math::math_cosh::<V> as *const (), 1),
        ("exp", crate::math::math_exp::<V> as *const (), 1),
        ("floor", crate::math::math_floor::<V> as *const (), 1),
        ("hypot", crate::math::math_hypot::<V> as *const (), 2),
        ("imul", crate::math::math_imul::<V> as *const (), 2),
        ("log", crate::math::math_log::<V> as *const (), 1),
        ("log10", crate::math::math_log10::<V> as *const (), 1),
        ("log2", crate::math::math_log2::<V> as *const (), 1),
        ("max", crate::math::math_max::<V> as *const (), 2),
        ("min", crate::math::math_min::<V> as *const (), 2),
        ("pow", crate::math::math_pow::<V> as *const (), 2),
        ("random", crate::math::math_random::<V> as *const (), 0),
        ("round", crate::math::math_round::<V> as *const (), 1),
        ("sign", crate::math::math_sign::<V> as *const (), 1),
        ("sin", crate::math::math_sin::<V> as *const (), 1),
        ("sinh", crate::math::math_sinh::<V> as *const (), 1),
        ("sqrt", crate::math::math_sqrt::<V> as *const (), 1),
        ("tan", crate::math::math_tan::<V> as *const (), 1),
        ("tanh", crate::math::math_tanh::<V> as *const (), 1),
        ("trunc", crate::math::math_trunc::<V> as *const (), 1),
        ("acosh", crate::math::math_acosh::<V> as *const (), 1),
        ("asinh", crate::math::math_asinh::<V> as *const (), 1),
        ("atanh", crate::math::math_atanh::<V> as *const (), 1),
        ("clz32", crate::math::math_clz32::<V> as *const (), 1),
        ("expm1", crate::math::math_expm1::<V> as *const (), 1),
        ("f16round", crate::math::math_f16round::<V> as *const (), 1),
        ("fround", crate::math::math_fround::<V> as *const (), 1),
        ("log1p", crate::math::math_log1p::<V> as *const (), 1),
        ("sumPrecise", crate::math::math_sum_precise::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::MathObject, nargs, fn_ptr));
    }
    for (name, value) in [
        ("PI", BuiltinConstValue::Float(std::f64::consts::PI)),
        ("E", BuiltinConstValue::Float(std::f64::consts::E)),
        ("LN10", BuiltinConstValue::Float(std::f64::consts::LN_10)),
        ("LN2", BuiltinConstValue::Float(std::f64::consts::LN_2)),
        ("LOG10E", BuiltinConstValue::Float(std::f64::consts::LOG10_E)),
        ("LOG2E", BuiltinConstValue::Float(std::f64::consts::LOG2_E)),
        ("SQRT1_2", BuiltinConstValue::Float(std::f64::consts::FRAC_1_SQRT_2)),
        ("SQRT2", BuiltinConstValue::Float(std::f64::consts::SQRT_2)),
    ] {
        specs.push(BuiltinSpec::ctor_const(name, BuiltinCtorSlot::MathObject, value));
    }
    // JSON 单例：全局槽与方法。
    specs.push(BuiltinSpec::global_value("JSON", BuiltinCtorSlot::JsonObject));
    for (name, fn_ptr, nargs) in [
        ("parse", crate::json::json_parse::<V> as *const (), 2),
        ("stringify", crate::json::json_stringify::<V> as *const (), 3),
        ("rawJSON", crate::json::json_raw_json::<V> as *const (), 1),
        ("isRawJSON", crate::json::json_is_raw_json::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::JsonObject, nargs, fn_ptr));
    }
    // Boolean 构造器与原型方法。
    specs.push(BuiltinSpec::global_constructor(
        "Boolean",
        BuiltinCtorSlot::BooleanConstructor,
        1,
        1,
        crate::boolean::boolean_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("valueOf", crate::boolean::boolean_prototype_value_of::<V> as *const (), 0),
        ("toString", crate::boolean::boolean_prototype_to_string::<V> as *const (), 0),
        ("toSource", crate::to_source::to_source_boolean::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::BooleanConstructor, nargs, fn_ptr));
    }
    // RegExp 构造器、静态方法、原型方法、遗留访问器与 well-known 符号方法。
    specs.push(BuiltinSpec::global_constructor(
        "RegExp",
        BuiltinCtorSlot::RegExpConstructor,
        2,
        2,
        crate::regexp::regexp_constructor::<V> as *const (),
    ));
    specs.push(BuiltinSpec::ctor_method(
        "escape",
        BuiltinCtorSlot::RegExpConstructor,
        1,
        crate::regexp::regexp_escape::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("exec", crate::regexp::regexp_exec::<V> as *const (), 1),
        ("test", crate::regexp::regexp_test::<V> as *const (), 1),
        ("toString", crate::regexp::regexp_to_string::<V> as *const (), 0),
        ("compile", crate::regexp::regexp_compile::<V> as *const (), 2),
        ("toSource", crate::to_source::to_source_regexp::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::RegExpConstructor, nargs, fn_ptr));
    }
    // 遗留静态访问器（Annex B）：input/$_ 为 get+set 对（共享 [[RegExpInput]] 槽），
    // 其余 18 个为 getter（set 恒 undefined）。
    specs.push(BuiltinSpec::ctor_accessor_getset(
        "input",
        BuiltinCtorSlot::RegExpConstructor,
        crate::regexp::regexp_legacy_get_input::<V> as *const (),
        crate::regexp::regexp_legacy_set_input::<V> as *const (),
    ));
    specs.push(BuiltinSpec::ctor_accessor_getset(
        "$_",
        BuiltinCtorSlot::RegExpConstructor,
        crate::regexp::regexp_legacy_get_input::<V> as *const (),
        crate::regexp::regexp_legacy_set_input::<V> as *const (),
    ));
    for (name, fn_ptr) in [
        ("lastMatch", crate::regexp::regexp_legacy_get_last_match::<V> as *const ()),
        ("$&", crate::regexp::regexp_legacy_get_last_match::<V> as *const ()),
        ("lastParen", crate::regexp::regexp_legacy_get_last_paren::<V> as *const ()),
        ("$+", crate::regexp::regexp_legacy_get_last_paren::<V> as *const ()),
        ("leftContext", crate::regexp::regexp_legacy_get_left_context::<V> as *const ()),
        ("$`", crate::regexp::regexp_legacy_get_left_context::<V> as *const ()),
        ("rightContext", crate::regexp::regexp_legacy_get_right_context::<V> as *const ()),
        ("$'", crate::regexp::regexp_legacy_get_right_context::<V> as *const ()),
        ("index", crate::regexp::regexp_legacy_get_index::<V> as *const ()),
        ("$1", crate::regexp::regexp_legacy_get_dollar_1::<V> as *const ()),
        ("$2", crate::regexp::regexp_legacy_get_dollar_2::<V> as *const ()),
        ("$3", crate::regexp::regexp_legacy_get_dollar_3::<V> as *const ()),
        ("$4", crate::regexp::regexp_legacy_get_dollar_4::<V> as *const ()),
        ("$5", crate::regexp::regexp_legacy_get_dollar_5::<V> as *const ()),
        ("$6", crate::regexp::regexp_legacy_get_dollar_6::<V> as *const ()),
        ("$7", crate::regexp::regexp_legacy_get_dollar_7::<V> as *const ()),
        ("$8", crate::regexp::regexp_legacy_get_dollar_8::<V> as *const ()),
        ("$9", crate::regexp::regexp_legacy_get_dollar_9::<V> as *const ()),
    ] {
        specs.push(BuiltinSpec::ctor_accessor_getter(name, BuiltinCtorSlot::RegExpConstructor, fn_ptr));
    }
    // 原型只读访问器：source/flags 与 8 个单 flag 访问器（set 恒 undefined）。
    for (name, fn_ptr) in [
        ("source", crate::regexp::regexp_get_source::<V> as *const ()),
        ("flags", crate::regexp::regexp_get_flags::<V> as *const ()),
        ("global", crate::regexp::regexp_get_global::<V> as *const ()),
        ("ignoreCase", crate::regexp::regexp_get_ignore_case::<V> as *const ()),
        ("multiline", crate::regexp::regexp_get_multiline::<V> as *const ()),
        ("dotAll", crate::regexp::regexp_get_dot_all::<V> as *const ()),
        ("sticky", crate::regexp::regexp_get_sticky::<V> as *const ()),
        ("unicode", crate::regexp::regexp_get_unicode::<V> as *const ()),
        ("hasIndices", crate::regexp::regexp_get_has_indices::<V> as *const ()),
        ("unicodeSets", crate::regexp::regexp_get_unicode_sets::<V> as *const ()),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(name, BuiltinCtorSlot::RegExpConstructor, fn_ptr));
    }
    for (name, symbol_id, fn_ptr, nargs) in [
        (
            "[Symbol.match]",
            oxide_types::private_key::WELL_KNOWN_SYMBOL_MATCH,
            crate::regexp::regexp_symbol_match::<V> as *const (),
            1,
        ),
        (
            "[Symbol.replace]",
            oxide_types::private_key::WELL_KNOWN_SYMBOL_REPLACE,
            crate::regexp::regexp_symbol_replace::<V> as *const (),
            2,
        ),
        (
            "[Symbol.search]",
            oxide_types::private_key::WELL_KNOWN_SYMBOL_SEARCH,
            crate::regexp::regexp_symbol_search::<V> as *const (),
            1,
        ),
        (
            "[Symbol.split]",
            oxide_types::private_key::WELL_KNOWN_SYMBOL_SPLIT,
            crate::regexp::regexp_symbol_split::<V> as *const (),
            2,
        ),
        (
            "[Symbol.matchAll]",
            oxide_types::private_key::WELL_KNOWN_SYMBOL_MATCH_ALL,
            crate::regexp::regexp_symbol_match_all::<V> as *const (),
            1,
        ),
    ] {
        specs.push(BuiltinSpec::proto_symbol_method(
            name,
            BuiltinCtorSlot::RegExpConstructor,
            symbol_id,
            nargs,
            fn_ptr,
        ));
    }
    // RegExp[Symbol.species] 访问器：getter 返回 receiver（派生类沿静态原型链解析）。
    specs.push(BuiltinSpec::ctor_symbol_getter(
        "get [Symbol.species]",
        BuiltinCtorSlot::RegExpConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_SPECIES,
        crate::array::array_species_get::<V> as *const (),
    ));
    // Symbol 构造器（Function.length 按规范取 0，native 形参 1）、静态方法、
    // 原型方法与 description 访问器；well-known 符号原语表由 VM 侧安装。
    specs.push(BuiltinSpec::global_constructor(
        "Symbol",
        BuiltinCtorSlot::SymbolConstructor,
        0,
        1,
        crate::symbol::symbol_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("for", crate::symbol::symbol_for::<V> as *const (), 1),
        ("keyFor", crate::symbol::symbol_key_for::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::SymbolConstructor, nargs, fn_ptr));
    }
    for (name, fn_ptr, nargs) in [
        ("toString", crate::symbol::symbol_to_string::<V> as *const (), 0),
        ("valueOf", crate::symbol::symbol_value_of::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::SymbolConstructor, nargs, fn_ptr));
    }
    specs.push(BuiltinSpec::proto_accessor_getter(
        "description",
        BuiltinCtorSlot::SymbolConstructor,
        crate::symbol::symbol_description_getter::<V> as *const (),
    ));
    specs.push(BuiltinSpec::proto_symbol_method(
        "[Symbol.toPrimitive]",
        BuiltinCtorSlot::SymbolConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_PRIMITIVE,
        1,
        crate::symbol::symbol_to_primitive::<V> as *const (),
    ));
    // BigInt 构造器、静态方法与原型方法（@@toStringTag 与全局名由 VM 侧安装）。
    specs.push(BuiltinSpec::global_constructor(
        "BigInt",
        BuiltinCtorSlot::BigIntConstructor,
        1,
        1,
        crate::bigint::bigint_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("asIntN", crate::bigint::bigint_as_int_n::<V> as *const (), 2),
        ("asUintN", crate::bigint::bigint_as_uint_n::<V> as *const (), 2),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::BigIntConstructor, nargs, fn_ptr));
    }
    for (name, fn_ptr, nargs) in [
        ("toString", crate::bigint::bigint_to_string::<V> as *const (), 0),
        ("toLocaleString", crate::bigint::bigint_to_locale_string::<V> as *const (), 0),
        ("valueOf", crate::bigint::bigint_value_of::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::BigIntConstructor, nargs, fn_ptr));
    }
    BuiltinRegistry::new(specs)
}
