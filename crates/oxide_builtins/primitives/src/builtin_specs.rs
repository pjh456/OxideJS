//! 内置声明式 spec 汇总：global 普通函数、核心构造器（Object/Function/Error 及
//! 子类型/stub）、各原型与单例对象方法表，按调用方 VM 类型单态化。表序即安装顺序。

use oxide_runtime_api::{BuiltinConstValue, BuiltinCtorSlot, BuiltinRegistry, BuiltinSpec, VmHost};

/// 建目标 VM 类型的内置 spec 注册表：global 普通函数（含 `__module*` 模块
/// 求值辅助，`__moduleWaitAll` 由 VM 侧注册时追加）、核心构造器、Object/
/// Function/Error 原型方法与 Reflect/console/stub 表。
pub fn build_builtin_specs<V: VmHost + oxide_builtins_host::host::HostEventTarget>() -> BuiltinRegistry {
    let mut specs: Vec<BuiltinSpec> = Vec::new();
    // global 普通函数：历史两张手写表（脏重建路径 12 个、新建 VM 路径 23 个）
    // 的并集；安装器按名幂等，重复经过不产生双份属性。
    for (name, fn_ptr, nargs) in [
        ("parseInt", crate::number::number_parse_int::<V> as *const (), 2),
        ("parseFloat", crate::number::number_parse_float::<V> as *const (), 1),
        ("isNaN", oxide_builtins_core::global::global_is_nan::<V> as *const (), 1),
        ("isFinite", oxide_builtins_core::global::global_is_finite::<V> as *const (), 1),
        ("escape", oxide_builtins_core::global::js_escape::<V> as *const (), 1),
        ("unescape", oxide_builtins_core::global::js_unescape::<V> as *const (), 1),
        ("encodeURI", oxide_builtins_core::global::encode_uri::<V> as *const (), 1),
        ("decodeURI", oxide_builtins_core::global::decode_uri::<V> as *const (), 1),
        (
            "encodeURIComponent",
            oxide_builtins_core::global::encode_uri_component::<V> as *const (),
            1,
        ),
        (
            "decodeURIComponent",
            oxide_builtins_core::global::decode_uri_component::<V> as *const (),
            1,
        ),
        // eval 为 VM 本地实现，spec 由 VM 侧注册表追加（名槽幂等，先注册者赢）。
        (
            "structuredClone",
            oxide_builtins_host::structured_clone::structured_clone_entry::<V> as *const (),
            1,
        ),
    ] {
        specs.push(BuiltinSpec::global_function(name, nargs, fn_ptr));
    }
    // `__module*` 模块求值辅助（import 实现；非 JS 标准全局）。
    for (name, fn_ptr, nargs) in [
        ("__moduleObject", oxide_builtins_module::module::module_object::<V> as *const (), 0),
        (
            "__modulePreRegister",
            oxide_builtins_module::module::module_pre_register::<V> as *const (),
            3,
        ),
        ("__moduleSet", oxide_builtins_module::module::module_set::<V> as *const (), 3),
        ("__moduleSetCell", oxide_builtins_module::module::module_set_cell::<V> as *const (), 3),
        (
            "__moduleSetReexport",
            oxide_builtins_module::module::module_set_reexport::<V> as *const (),
            5,
        ),
        ("__moduleAlias", oxide_builtins_module::module::module_alias::<V> as *const (), 3),
        ("__moduleGet", oxide_builtins_module::module::module_get::<V> as *const (), 2),
        ("__moduleLinkGet", oxide_builtins_module::module::module_link_get::<V> as *const (), 2),
        ("__moduleStar", oxide_builtins_module::module::module_star::<V> as *const (), 3),
        ("__moduleSeal", oxide_builtins_module::module::module_seal::<V> as *const (), 1),
        ("__moduleEval", oxide_builtins_module::module::module_eval::<V> as *const (), 1),
        (
            "__moduleDeferObject",
            oxide_builtins_module::module::module_defer_object::<V> as *const (),
            3,
        ),
        ("__moduleData", oxide_builtins_json::json::module_data::<V> as *const (), 2),
        (
            "__moduleSourceObject",
            oxide_builtins_module::module::module_source_object::<V> as *const (),
            0,
        ),
    ] {
        specs.push(BuiltinSpec::global_function(name, nargs, fn_ptr));
    }
    // Object 核心构造器（global 槽 + 构造器面）。
    specs.push(BuiltinSpec::global_constructor(
        "Object",
        BuiltinCtorSlot::ObjectConstructor,
        1,
        1,
        oxide_builtins_core::object::object_constructor::<V> as *const (),
    ));
    // Object 原型命名方法（描述符非枚举由 bind_method 统一设置）。
    for (name, fn_ptr, nargs) in [
        ("toString", oxide_builtins_core::object::object_proto_to_string::<V> as *const (), 0),
        ("valueOf", oxide_builtins_core::object::object_proto_value_of::<V> as *const (), 0),
        (
            "isPrototypeOf",
            oxide_builtins_core::object::object_proto_is_prototype_of::<V> as *const (),
            1,
        ),
        (
            "toLocaleString",
            oxide_builtins_core::object::object_proto_to_locale_string::<V> as *const (),
            0,
        ),
        (
            "__defineGetter__",
            oxide_builtins_core::object::object_proto_define_getter::<V> as *const (),
            2,
        ),
        (
            "__defineSetter__",
            oxide_builtins_core::object::object_proto_define_setter::<V> as *const (),
            2,
        ),
        (
            "__lookupGetter__",
            oxide_builtins_core::object::object_proto_lookup_getter::<V> as *const (),
            1,
        ),
        (
            "__lookupSetter__",
            oxide_builtins_core::object::object_proto_lookup_setter::<V> as *const (),
            1,
        ),
        ("toSource", oxide_builtins_module::to_source::to_source_object::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::object_proto_method(name, nargs, fn_ptr));
    }
    // Object 原型补装（kernel ObjectMethods 表按名读指针）。
    specs.push(BuiltinSpec::object_proto_method(
        "hasOwnProperty",
        1,
        oxide_builtins_core::object::object_proto_has_own_property::<V> as *const (),
    ));
    specs.push(BuiltinSpec::object_proto_method(
        "propertyIsEnumerable",
        1,
        oxide_builtins_core::object::object_proto_property_is_enumerable::<V> as *const (),
    ));
    // Object 静态方法（kernel ObjectMethods 表按名读指针）。
    for (name, fn_ptr, nargs) in [
        ("keys", oxide_builtins_core::object::object_keys::<V> as *const (), 1),
        ("values", oxide_builtins_core::object::object_values::<V> as *const (), 1),
        ("entries", oxide_builtins_core::object::object_entries::<V> as *const (), 1),
        ("create", oxide_builtins_core::object::object_create::<V> as *const (), 2),
        ("assign", oxide_builtins_core::object::object_assign::<V> as *const (), 2),
        ("is", oxide_builtins_core::object::object_is::<V> as *const (), 2),
        ("defineProperty", oxide_builtins_core::object::object_define_property::<V> as *const (), 3),
        (
            "defineProperties",
            oxide_builtins_core::object::object_define_properties::<V> as *const (),
            2,
        ),
        (
            "getOwnPropertyDescriptor",
            oxide_builtins_core::object::object_get_own_property_descriptor::<V> as *const (),
            2,
        ),
        (
            "getOwnPropertyDescriptors",
            oxide_builtins_core::object::object_get_own_property_descriptors::<V> as *const (),
            1,
        ),
        (
            "getOwnPropertyNames",
            oxide_builtins_core::object::object_get_own_property_names::<V> as *const (),
            1,
        ),
        (
            "getOwnPropertySymbols",
            oxide_builtins_core::object::object_get_own_property_symbols::<V> as *const (),
            1,
        ),
        ("freeze", oxide_builtins_core::object::object_freeze::<V> as *const (), 1),
        ("seal", oxide_builtins_core::object::object_seal::<V> as *const (), 1),
        (
            "preventExtensions",
            oxide_builtins_core::object::object_prevent_extensions::<V> as *const (),
            1,
        ),
        ("isFrozen", oxide_builtins_core::object::object_is_frozen::<V> as *const (), 1),
        ("isSealed", oxide_builtins_core::object::object_is_sealed::<V> as *const (), 1),
        ("isExtensible", oxide_builtins_core::object::object_is_extensible::<V> as *const (), 1),
        (
            "getPrototypeOf",
            oxide_builtins_core::object::object_get_prototype_of::<V> as *const (),
            1,
        ),
        (
            "setPrototypeOf",
            oxide_builtins_core::object::object_set_prototype_of::<V> as *const (),
            2,
        ),
        ("hasOwn", oxide_builtins_core::object::object_has_own::<V> as *const (), 2),
        ("fromEntries", oxide_builtins_core::object::object_from_entries::<V> as *const (), 1),
        ("groupBy", oxide_builtins_core::object::object_group_by::<V> as *const (), 2),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::ObjectConstructor, nargs, fn_ptr));
    }
    // Function 核心构造器（global 槽 + 构造器面，length=1）。
    specs.push(BuiltinSpec::global_constructor(
        "Function",
        BuiltinCtorSlot::FunctionConstructor,
        1,
        1,
        oxide_builtins_core::function::function_constructor::<V> as *const (),
    ));
    // Function.prototype 遗留扩展（描述符非枚举由 bind_method 统一设置）。
    specs.push(BuiltinSpec::function_proto_method(
        "toSource",
        0,
        oxide_builtins_module::to_source::to_source_function::<V> as *const (),
    ));
    // Function.prototype 方法（kernel FunctionMethods 表按名读指针）。
    for (name, fn_ptr, nargs) in [
        ("call", oxide_builtins_core::function::function_call::<V> as *const (), 1),
        ("apply", oxide_builtins_core::function::function_apply::<V> as *const (), 2),
        ("bind", oxide_builtins_core::function::function_bind::<V> as *const (), 1),
        ("toString", oxide_builtins_core::function::function_to_string::<V> as *const (), 0),
        (
            "[Symbol.hasInstance]",
            oxide_builtins_core::function::function_symbol_has_instance::<V> as *const (),
            1,
        ),
    ] {
        specs.push(BuiltinSpec::function_proto_method(name, nargs, fn_ptr));
    }
    // Error 核心构造器（global 槽 + 构造器面，length=1）。
    specs.push(BuiltinSpec::global_constructor(
        "Error",
        BuiltinCtorSlot::ErrorConstructor,
        1,
        1,
        oxide_builtins_core::error::error_constructor::<V> as *const (),
    ));
    // Error 子类型构造器（global 槽 + Box 构造器面；SuppressedError 为三参构造器）。
    for (name, ctor_slot, ctor_fn, nargs) in [
        (
            "TypeError",
            BuiltinCtorSlot::TypeErrorConstructor,
            oxide_builtins_core::error::type_error_constructor::<V> as *const (),
            1,
        ),
        (
            "ReferenceError",
            BuiltinCtorSlot::ReferenceErrorConstructor,
            oxide_builtins_core::error::reference_error_constructor::<V> as *const (),
            1,
        ),
        (
            "RangeError",
            BuiltinCtorSlot::RangeErrorConstructor,
            oxide_builtins_core::error::range_error_constructor::<V> as *const (),
            1,
        ),
        (
            "SyntaxError",
            BuiltinCtorSlot::SyntaxErrorConstructor,
            oxide_builtins_core::error::syntax_error_constructor::<V> as *const (),
            1,
        ),
        (
            "URIError",
            BuiltinCtorSlot::URIErrorConstructor,
            oxide_builtins_core::error::uri_error_constructor::<V> as *const (),
            1,
        ),
        (
            "EvalError",
            BuiltinCtorSlot::EvalErrorConstructor,
            oxide_builtins_core::error::eval_error_constructor::<V> as *const (),
            1,
        ),
        (
            "SuppressedError",
            BuiltinCtorSlot::SuppressedErrorConstructor,
            oxide_builtins_core::error::suppressed_error_constructor::<V> as *const (),
            3,
        ),
    ] {
        specs.push(BuiltinSpec::global_constructor(name, ctor_slot, nargs, nargs, ctor_fn));
    }
    // Error.prototype 遗留扩展。
    specs.push(BuiltinSpec::error_proto_method(
        "toSource",
        0,
        oxide_builtins_module::to_source::to_source_error::<V> as *const (),
    ));
    // Error.prototype 与 Error.isError（kernel ErrorMethods 表按名读指针）。
    specs.push(BuiltinSpec::error_proto_method(
        "toString",
        0,
        oxide_builtins_core::error::error_to_string::<V> as *const (),
    ));
    specs.push(BuiltinSpec::error_proto_method(
        "toJSON",
        1,
        oxide_builtins_core::error::error_to_json::<V> as *const (),
    ));
    specs.push(BuiltinSpec::ctor_method(
        "isError",
        BuiltinCtorSlot::ErrorConstructor,
        1,
        oxide_builtins_core::error::error_is_error::<V> as *const (),
    ));
    // Reflect 单例方法（Reflect 对象由 VM 侧 Box 自建，方法表来自这里）。
    for (name, fn_ptr, nargs) in [
        ("apply", oxide_builtins_core::reflect::reflect_apply::<V> as *const (), 3),
        ("construct", oxide_builtins_core::reflect::reflect_construct::<V> as *const (), 2),
        (
            "defineProperty",
            oxide_builtins_core::reflect::reflect_define_property::<V> as *const (),
            3,
        ),
        (
            "deleteProperty",
            oxide_builtins_core::reflect::reflect_delete_property::<V> as *const (),
            2,
        ),
        ("get", oxide_builtins_core::reflect::reflect_get::<V> as *const (), 2),
        (
            "getOwnPropertyDescriptor",
            oxide_builtins_core::reflect::reflect_get_own_property_descriptor::<V> as *const (),
            2,
        ),
        (
            "getPrototypeOf",
            oxide_builtins_core::reflect::reflect_get_prototype_of::<V> as *const (),
            1,
        ),
        ("has", oxide_builtins_core::reflect::reflect_has::<V> as *const (), 2),
        ("isExtensible", oxide_builtins_core::reflect::reflect_is_extensible::<V> as *const (), 1),
        ("ownKeys", oxide_builtins_core::reflect::reflect_own_keys::<V> as *const (), 1),
        (
            "preventExtensions",
            oxide_builtins_core::reflect::reflect_prevent_extensions::<V> as *const (),
            1,
        ),
        ("set", oxide_builtins_core::reflect::reflect_set::<V> as *const (), 3),
        (
            "setPrototypeOf",
            oxide_builtins_core::reflect::reflect_set_prototype_of::<V> as *const (),
            2,
        ),
    ] {
        specs.push(BuiltinSpec::reflect_method(name, nargs, fn_ptr));
    }
    // console 方法（console 对象占 BuiltinWorld P 槽，方法表来自这里）。
    for (name, fn_ptr, nargs) in [
        ("log", oxide_builtins_core::console::log::<V> as *const (), 1),
        ("warn", oxide_builtins_core::console::warn::<V> as *const (), 1),
        ("error", oxide_builtins_core::console::error::<V> as *const (), 1),
        ("info", oxide_builtins_core::console::info::<V> as *const (), 1),
        ("debug", oxide_builtins_core::console::debug::<V> as *const (), 1),
        ("trace", oxide_builtins_core::console::trace::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::console_method(name, nargs, fn_ptr));
    }
    // 未实现内置的 stub 构造器：原型对象与 constructor 回指由 VM 侧补装。
    specs.push(BuiltinSpec::global_constructor(
        "WeakRef",
        BuiltinCtorSlot::WeakRefStub,
        1,
        1,
        oxide_builtins_core::stubs::weakref_stub::<V> as *const (),
    ));
    specs.push(BuiltinSpec::global_constructor(
        "FinalizationRegistry",
        BuiltinCtorSlot::FinalizationRegistryStub,
        1,
        1,
        oxide_builtins_core::stubs::finalization_registry_stub::<V> as *const (),
    ));
    // String 构造器与原型（表序即原手工安装顺序）。
    specs.push(BuiltinSpec::global_constructor(
        "String",
        BuiltinCtorSlot::StringConstructor,
        1,
        1,
        oxide_builtins_string::string::string_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("toString", oxide_builtins_string::string::string_to_string::<V> as *const (), 0),
        ("toSource", oxide_builtins_module::to_source::to_source_string::<V> as *const (), 0),
        // kernel StringMethods 表按名读指针（nargs 与 kernel bind 表一致）。
        ("indexOf", oxide_builtins_string::string::string_index_of::<V> as *const (), 1),
        ("includes", oxide_builtins_string::string::string_includes::<V> as *const (), 1),
        ("charAt", oxide_builtins_string::string::string_char_at::<V> as *const (), 1),
        ("charCodeAt", oxide_builtins_string::string::string_char_code_at::<V> as *const (), 1),
        ("concat", oxide_builtins_string::string::string_concat::<V> as *const (), 1),
        ("slice", oxide_builtins_string::string::string_slice::<V> as *const (), 2),
        ("substring", oxide_builtins_string::string::string_substring::<V> as *const (), 2),
        ("toUpperCase", oxide_builtins_string::string::string_to_upper_case::<V> as *const (), 0),
        ("toLowerCase", oxide_builtins_string::string::string_to_lower_case::<V> as *const (), 0),
        (
            "toLocaleUpperCase",
            oxide_builtins_string::string::string_to_locale_upper_case::<V> as *const (),
            0,
        ),
        (
            "toLocaleLowerCase",
            oxide_builtins_string::string::string_to_locale_lower_case::<V> as *const (),
            0,
        ),
        ("localeCompare", oxide_builtins_string::string::string_locale_compare::<V> as *const (), 1),
        ("trim", oxide_builtins_string::string::string_trim::<V> as *const (), 0),
        ("repeat", oxide_builtins_string::string::string_repeat::<V> as *const (), 1),
        ("padStart", oxide_builtins_string::string::string_pad_start::<V> as *const (), 1),
        ("padEnd", oxide_builtins_string::string::string_pad_end::<V> as *const (), 1),
        ("startsWith", oxide_builtins_string::string::string_starts_with::<V> as *const (), 1),
        ("endsWith", oxide_builtins_string::string::string_ends_with::<V> as *const (), 1),
        ("split", oxide_builtins_string::string::string_split::<V> as *const (), 2),
        ("replace", oxide_builtins_string::string::string_replace::<V> as *const (), 2),
        ("match", oxide_builtins_string::string::string_match_fn::<V> as *const (), 1),
        ("search", oxide_builtins_string::string::string_search::<V> as *const (), 1),
        ("trimStart", oxide_builtins_string::string::string_trim_start::<V> as *const (), 0),
        ("trimEnd", oxide_builtins_string::string::string_trim_end::<V> as *const (), 0),
        ("codePointAt", oxide_builtins_string::string::string_code_point_at::<V> as *const (), 1),
        ("normalize", oxide_builtins_string::string::string_normalize::<V> as *const (), 0),
        ("matchAll", oxide_builtins_string::string::string_match_all::<V> as *const (), 1),
        ("replaceAll", oxide_builtins_string::string::string_replace_all::<V> as *const (), 2),
        ("valueOf", oxide_builtins_string::string::string_value_of::<V> as *const (), 0),
        ("substr", oxide_builtins_string::string::string_substr::<V> as *const (), 2),
        ("at", oxide_builtins_string::string::string_at::<V> as *const (), 1),
        ("lastIndexOf", oxide_builtins_string::string::string_last_index_of::<V> as *const (), 1),
        ("isWellFormed", oxide_builtins_string::string::string_is_well_formed::<V> as *const (), 0),
        ("toWellFormed", oxide_builtins_string::string::string_to_well_formed::<V> as *const (), 0),
        ("anchor", oxide_builtins_string::string::string_anchor::<V> as *const (), 1),
        ("big", oxide_builtins_string::string::string_big::<V> as *const (), 0),
        ("blink", oxide_builtins_string::string::string_blink::<V> as *const (), 0),
        ("bold", oxide_builtins_string::string::string_bold::<V> as *const (), 0),
        ("fixed", oxide_builtins_string::string::string_fixed::<V> as *const (), 0),
        ("fontcolor", oxide_builtins_string::string::string_fontcolor::<V> as *const (), 1),
        ("fontsize", oxide_builtins_string::string::string_fontsize::<V> as *const (), 1),
        ("italics", oxide_builtins_string::string::string_italics::<V> as *const (), 0),
        ("link", oxide_builtins_string::string::string_link::<V> as *const (), 1),
        ("small", oxide_builtins_string::string::string_small::<V> as *const (), 0),
        ("strike", oxide_builtins_string::string::string_strike::<V> as *const (), 0),
        ("sub", oxide_builtins_string::string::string_sub::<V> as *const (), 0),
        ("sup", oxide_builtins_string::string::string_sup::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::StringConstructor, nargs, fn_ptr));
    }
    // String 构造器静态方法（kernel StringMethods 表按名读指针）。
    for (name, fn_ptr, nargs) in [
        ("fromCharCode", oxide_builtins_string::string::string_from_char_code::<V> as *const (), 1),
        (
            "fromCodePoint",
            oxide_builtins_string::string::string_from_code_point::<V> as *const (),
            1,
        ),
        ("raw", oxide_builtins_string::string::string_raw::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::StringConstructor, nargs, fn_ptr));
    }
    specs.push(BuiltinSpec::proto_symbol_method(
        "[Symbol.iterator]",
        BuiltinCtorSlot::StringConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_ITERATOR,
        0,
        oxide_builtins_string::string::string_symbol_iterator::<V> as *const (),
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
        ("toSource", oxide_builtins_module::to_source::to_source_number::<V> as *const (), 0),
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
        ("parse", oxide_builtins_json::json::json_parse::<V> as *const (), 2),
        ("stringify", oxide_builtins_json::json::json_stringify::<V> as *const (), 3),
        ("rawJSON", oxide_builtins_json::json::json_raw_json::<V> as *const (), 1),
        ("isRawJSON", oxide_builtins_json::json::json_is_raw_json::<V> as *const (), 1),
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
        ("toSource", oxide_builtins_module::to_source::to_source_boolean::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::BooleanConstructor, nargs, fn_ptr));
    }
    // RegExp 构造器、静态方法、原型方法、遗留访问器与 well-known 符号方法。
    specs.push(BuiltinSpec::global_constructor(
        "RegExp",
        BuiltinCtorSlot::RegExpConstructor,
        2,
        2,
        oxide_builtins_string::regexp::regexp_constructor::<V> as *const (),
    ));
    specs.push(BuiltinSpec::ctor_method(
        "escape",
        BuiltinCtorSlot::RegExpConstructor,
        1,
        oxide_builtins_string::regexp::regexp_escape::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("exec", oxide_builtins_string::regexp::regexp_exec::<V> as *const (), 1),
        ("test", oxide_builtins_string::regexp::regexp_test::<V> as *const (), 1),
        ("toString", oxide_builtins_string::regexp::regexp_to_string::<V> as *const (), 0),
        ("compile", oxide_builtins_string::regexp::regexp_compile::<V> as *const (), 2),
        ("toSource", oxide_builtins_module::to_source::to_source_regexp::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::RegExpConstructor, nargs, fn_ptr));
    }
    // 遗留静态访问器（Annex B）：input/$_ 为 get+set 对（共享 [[RegExpInput]] 槽），
    // 其余 18 个为 getter（set 恒 undefined）。
    specs.push(BuiltinSpec::ctor_accessor_getset(
        "input",
        BuiltinCtorSlot::RegExpConstructor,
        oxide_builtins_string::regexp::regexp_legacy_get_input::<V> as *const (),
        oxide_builtins_string::regexp::regexp_legacy_set_input::<V> as *const (),
    ));
    specs.push(BuiltinSpec::ctor_accessor_getset(
        "$_",
        BuiltinCtorSlot::RegExpConstructor,
        oxide_builtins_string::regexp::regexp_legacy_get_input::<V> as *const (),
        oxide_builtins_string::regexp::regexp_legacy_set_input::<V> as *const (),
    ));
    for (name, fn_ptr) in [
        ("lastMatch", oxide_builtins_string::regexp::regexp_legacy_get_last_match::<V> as *const ()),
        ("$&", oxide_builtins_string::regexp::regexp_legacy_get_last_match::<V> as *const ()),
        ("lastParen", oxide_builtins_string::regexp::regexp_legacy_get_last_paren::<V> as *const ()),
        ("$+", oxide_builtins_string::regexp::regexp_legacy_get_last_paren::<V> as *const ()),
        (
            "leftContext",
            oxide_builtins_string::regexp::regexp_legacy_get_left_context::<V> as *const (),
        ),
        ("$`", oxide_builtins_string::regexp::regexp_legacy_get_left_context::<V> as *const ()),
        (
            "rightContext",
            oxide_builtins_string::regexp::regexp_legacy_get_right_context::<V> as *const (),
        ),
        ("$'", oxide_builtins_string::regexp::regexp_legacy_get_right_context::<V> as *const ()),
        ("index", oxide_builtins_string::regexp::regexp_legacy_get_index::<V> as *const ()),
        ("$1", oxide_builtins_string::regexp::regexp_legacy_get_dollar_1::<V> as *const ()),
        ("$2", oxide_builtins_string::regexp::regexp_legacy_get_dollar_2::<V> as *const ()),
        ("$3", oxide_builtins_string::regexp::regexp_legacy_get_dollar_3::<V> as *const ()),
        ("$4", oxide_builtins_string::regexp::regexp_legacy_get_dollar_4::<V> as *const ()),
        ("$5", oxide_builtins_string::regexp::regexp_legacy_get_dollar_5::<V> as *const ()),
        ("$6", oxide_builtins_string::regexp::regexp_legacy_get_dollar_6::<V> as *const ()),
        ("$7", oxide_builtins_string::regexp::regexp_legacy_get_dollar_7::<V> as *const ()),
        ("$8", oxide_builtins_string::regexp::regexp_legacy_get_dollar_8::<V> as *const ()),
        ("$9", oxide_builtins_string::regexp::regexp_legacy_get_dollar_9::<V> as *const ()),
    ] {
        specs.push(BuiltinSpec::ctor_accessor_getter(name, BuiltinCtorSlot::RegExpConstructor, fn_ptr));
    }
    // 原型只读访问器：source/flags 与 8 个单 flag 访问器（set 恒 undefined）。
    for (name, fn_ptr) in [
        ("source", oxide_builtins_string::regexp::regexp_get_source::<V> as *const ()),
        ("flags", oxide_builtins_string::regexp::regexp_get_flags::<V> as *const ()),
        ("global", oxide_builtins_string::regexp::regexp_get_global::<V> as *const ()),
        ("ignoreCase", oxide_builtins_string::regexp::regexp_get_ignore_case::<V> as *const ()),
        ("multiline", oxide_builtins_string::regexp::regexp_get_multiline::<V> as *const ()),
        ("dotAll", oxide_builtins_string::regexp::regexp_get_dot_all::<V> as *const ()),
        ("sticky", oxide_builtins_string::regexp::regexp_get_sticky::<V> as *const ()),
        ("unicode", oxide_builtins_string::regexp::regexp_get_unicode::<V> as *const ()),
        ("hasIndices", oxide_builtins_string::regexp::regexp_get_has_indices::<V> as *const ()),
        ("unicodeSets", oxide_builtins_string::regexp::regexp_get_unicode_sets::<V> as *const ()),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(name, BuiltinCtorSlot::RegExpConstructor, fn_ptr));
    }
    for (name, symbol_id, fn_ptr, nargs) in [
        (
            "[Symbol.match]",
            oxide_types::private_key::WELL_KNOWN_SYMBOL_MATCH,
            oxide_builtins_string::regexp::regexp_symbol_match::<V> as *const (),
            1,
        ),
        (
            "[Symbol.replace]",
            oxide_types::private_key::WELL_KNOWN_SYMBOL_REPLACE,
            oxide_builtins_string::regexp::regexp_symbol_replace::<V> as *const (),
            2,
        ),
        (
            "[Symbol.search]",
            oxide_types::private_key::WELL_KNOWN_SYMBOL_SEARCH,
            oxide_builtins_string::regexp::regexp_symbol_search::<V> as *const (),
            1,
        ),
        (
            "[Symbol.split]",
            oxide_types::private_key::WELL_KNOWN_SYMBOL_SPLIT,
            oxide_builtins_string::regexp::regexp_symbol_split::<V> as *const (),
            2,
        ),
        (
            "[Symbol.matchAll]",
            oxide_types::private_key::WELL_KNOWN_SYMBOL_MATCH_ALL,
            oxide_builtins_string::regexp::regexp_symbol_match_all::<V> as *const (),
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
        oxide_builtins_array::array::array_species_get::<V> as *const (),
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
        oxide_runtime_api::bigint::bigint_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("asIntN", oxide_runtime_api::bigint::bigint_as_int_n::<V> as *const (), 2),
        ("asUintN", oxide_runtime_api::bigint::bigint_as_uint_n::<V> as *const (), 2),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::BigIntConstructor, nargs, fn_ptr));
    }
    for (name, fn_ptr, nargs) in [
        ("toString", oxide_runtime_api::bigint::bigint_to_string::<V> as *const (), 0),
        ("toLocaleString", oxide_runtime_api::bigint::bigint_to_locale_string::<V> as *const (), 0),
        ("valueOf", oxide_runtime_api::bigint::bigint_value_of::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::BigIntConstructor, nargs, fn_ptr));
    }
    // Array 构造器静态方法、原型方法（kernel bind_array_methods 表序）与
    // toString/toSource 补装项；@@iterator 与 values 共享函数对象由 kernel 路径处理。
    specs.push(BuiltinSpec::global_constructor(
        "Array",
        BuiltinCtorSlot::ArrayConstructor,
        1,
        1,
        oxide_builtins_array::array::array_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("isArray", oxide_builtins_array::array::array_is_array::<V> as *const (), 1),
        ("from", oxide_builtins_array::array::array_from::<V> as *const (), 1),
        ("of", oxide_builtins_array::array::array_of::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::ArrayConstructor, nargs, fn_ptr));
    }
    for (name, fn_ptr, nargs) in [
        ("push", oxide_builtins_array::array::array_push::<V> as *const (), 1),
        ("pop", oxide_builtins_array::array::array_pop::<V> as *const (), 0),
        ("slice", oxide_builtins_array::array::array_slice::<V> as *const (), 2),
        ("splice", oxide_builtins_array::array::array_splice::<V> as *const (), 2),
        ("concat", oxide_builtins_array::array::array_concat::<V> as *const (), 1),
        ("join", oxide_builtins_array::array::array_join::<V> as *const (), 1),
        ("indexOf", oxide_builtins_array::array::array_index_of::<V> as *const (), 1),
        ("includes", oxide_builtins_array::array::array_includes::<V> as *const (), 1),
        ("reverse", oxide_builtins_array::array::array_reverse::<V> as *const (), 0),
        ("forEach", oxide_builtins_array::array::array_for_each::<V> as *const (), 1),
        ("map", oxide_builtins_array::array::array_map::<V> as *const (), 1),
        ("filter", oxide_builtins_array::array::array_filter::<V> as *const (), 1),
        ("reduce", oxide_builtins_array::array::array_reduce::<V> as *const (), 1),
        ("find", oxide_builtins_array::array::array_find::<V> as *const (), 1),
        ("some", oxide_builtins_array::array::array_some::<V> as *const (), 1),
        ("every", oxide_builtins_array::array::array_every::<V> as *const (), 1),
        ("flat", oxide_builtins_array::array::array_flat::<V> as *const (), 0),
        ("flatMap", oxide_builtins_array::array::array_flat_map::<V> as *const (), 1),
        ("shift", oxide_builtins_array::array::array_shift::<V> as *const (), 0),
        ("unshift", oxide_builtins_array::array::array_unshift::<V> as *const (), 1),
        ("fill", oxide_builtins_array::array::array_fill::<V> as *const (), 1),
        ("copyWithin", oxide_builtins_array::array::array_copy_within::<V> as *const (), 2),
        ("at", oxide_builtins_array::array::array_at::<V> as *const (), 1),
        ("lastIndexOf", oxide_builtins_array::array::array_last_index_of::<V> as *const (), 1),
        ("findIndex", oxide_builtins_array::array::array_find_index::<V> as *const (), 1),
        ("findLast", oxide_builtins_array::array::array_find_last::<V> as *const (), 1),
        ("reduceRight", oxide_builtins_array::array::array_reduce_right::<V> as *const (), 1),
        ("sort", oxide_builtins_array::array::array_sort::<V> as *const (), 0),
        ("values", oxide_builtins_array::array::array_values::<V> as *const (), 0),
        ("entries", oxide_builtins_array::array::array_entries::<V> as *const (), 0),
        ("keys", oxide_builtins_array::array::array_keys::<V> as *const (), 0),
        ("findLastIndex", oxide_builtins_array::array::array_find_last_index::<V> as *const (), 1),
        ("toSorted", oxide_builtins_array::array::array_to_sorted::<V> as *const (), 1),
        ("toReversed", oxide_builtins_array::array::array_to_reversed::<V> as *const (), 0),
        ("toSpliced", oxide_builtins_array::array::array_to_spliced::<V> as *const (), 2),
        ("with", oxide_builtins_array::array::array_with::<V> as *const (), 2),
        ("toString", oxide_builtins_array::array::array_to_string::<V> as *const (), 0),
        ("toSource", oxide_builtins_module::to_source::to_source_array::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::array_proto_method(name, nargs, fn_ptr));
    }
    // Array[Symbol.species] 访问器：getter 返回 receiver。
    specs.push(BuiltinSpec::ctor_symbol_getter(
        "get [Symbol.species]",
        BuiltinCtorSlot::ArrayConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_SPECIES,
        oxide_builtins_array::array::array_species_get::<V> as *const (),
    ));
    // Map 构造器（最终 length 0）、原型方法、groupBy、@@iterator 别名、size 与 species。
    specs.push(BuiltinSpec::global_constructor(
        "Map",
        BuiltinCtorSlot::MapConstructor,
        0,
        0,
        oxide_builtins_collections::map::map_constructor::<V> as *const (),
    ));
    specs.push(BuiltinSpec::ctor_method(
        "groupBy",
        BuiltinCtorSlot::MapConstructor,
        2,
        oxide_builtins_collections::map::map_group_by::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("set", oxide_builtins_collections::map::map_set::<V> as *const (), 2),
        ("get", oxide_builtins_collections::map::map_get::<V> as *const (), 1),
        ("getOrInsert", oxide_builtins_collections::map::map_get_or_insert::<V> as *const (), 2),
        (
            "getOrInsertComputed",
            oxide_builtins_collections::map::map_get_or_insert_computed::<V> as *const (),
            2,
        ),
        ("has", oxide_builtins_collections::map::map_has::<V> as *const (), 1),
        ("delete", oxide_builtins_collections::map::map_delete::<V> as *const (), 1),
        ("clear", oxide_builtins_collections::map::map_clear::<V> as *const (), 0),
        ("forEach", oxide_builtins_collections::map::map_for_each::<V> as *const (), 1),
        ("entries", oxide_builtins_collections::map::map_entries::<V> as *const (), 0),
        ("values", oxide_builtins_collections::map::map_values::<V> as *const (), 0),
        ("keys", oxide_builtins_collections::map::map_keys::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::map_proto_method(name, nargs, fn_ptr));
    }
    // Map.prototype[@@iterator] 与 entries 共享函数对象。
    specs.push(
        BuiltinSpec::proto_symbol_method(
            "[Symbol.iterator]",
            BuiltinCtorSlot::MapConstructor,
            oxide_types::private_key::WELL_KNOWN_SYMBOL_ITERATOR,
            0,
            oxide_builtins_collections::map::map_entries::<V> as *const (),
        )
        .with_alias("entries"),
    );
    specs.push(BuiltinSpec::proto_accessor_getter(
        "size",
        BuiltinCtorSlot::MapConstructor,
        oxide_builtins_collections::map::map_size::<V> as *const (),
    ));
    specs.push(BuiltinSpec::ctor_symbol_getter(
        "get [Symbol.species]",
        BuiltinCtorSlot::MapConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_SPECIES,
        oxide_builtins_array::array::array_species_get::<V> as *const (),
    ));
    // Set 构造器（最终 length 0）、原型方法、keys 与 @@iterator 别名（均复制 values）、
    // size 与 species。
    specs.push(BuiltinSpec::global_constructor(
        "Set",
        BuiltinCtorSlot::SetConstructor,
        0,
        0,
        oxide_builtins_collections::set::set_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("add", oxide_builtins_collections::set::set_add::<V> as *const (), 1),
        ("has", oxide_builtins_collections::set::set_has::<V> as *const (), 1),
        ("delete", oxide_builtins_collections::set::set_delete::<V> as *const (), 1),
        ("clear", oxide_builtins_collections::set::set_clear::<V> as *const (), 0),
        ("forEach", oxide_builtins_collections::set::set_for_each::<V> as *const (), 1),
        ("entries", oxide_builtins_collections::set::set_entries::<V> as *const (), 0),
        ("values", oxide_builtins_collections::set::set_values::<V> as *const (), 0),
        ("union", oxide_builtins_collections::set::set_union::<V> as *const (), 1),
        ("intersection", oxide_builtins_collections::set::set_intersection::<V> as *const (), 1),
        ("difference", oxide_builtins_collections::set::set_difference::<V> as *const (), 1),
        (
            "symmetricDifference",
            oxide_builtins_collections::set::set_symmetric_difference::<V> as *const (),
            1,
        ),
        ("isSubsetOf", oxide_builtins_collections::set::set_is_subset_of::<V> as *const (), 1),
        ("isSupersetOf", oxide_builtins_collections::set::set_is_superset_of::<V> as *const (), 1),
        (
            "isDisjointFrom",
            oxide_builtins_collections::set::set_is_disjoint_from::<V> as *const (),
            1,
        ),
        ("keys", oxide_builtins_collections::set::set_values::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::set_proto_method(name, nargs, fn_ptr).with_alias(if name == "keys" {
            "values"
        } else {
            ""
        }));
    }
    // Set.prototype[@@iterator] 与 values 共享函数对象。
    specs.push(
        BuiltinSpec::proto_symbol_method(
            "[Symbol.iterator]",
            BuiltinCtorSlot::SetConstructor,
            oxide_types::private_key::WELL_KNOWN_SYMBOL_ITERATOR,
            0,
            oxide_builtins_collections::set::set_values::<V> as *const (),
        )
        .with_alias("values"),
    );
    specs.push(BuiltinSpec::proto_accessor_getter(
        "size",
        BuiltinCtorSlot::SetConstructor,
        oxide_builtins_collections::set::set_size::<V> as *const (),
    ));
    specs.push(BuiltinSpec::ctor_symbol_getter(
        "get [Symbol.species]",
        BuiltinCtorSlot::SetConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_SPECIES,
        oxide_builtins_array::array::array_species_get::<V> as *const (),
    ));
    // WeakSet 构造器（Box 自建，P 留存 stub_objects）与原型方法（站点标签 = 族名）。
    specs.push(BuiltinSpec::global_constructor(
        "WeakSet",
        BuiltinCtorSlot::WeakSetConstructor,
        0,
        0,
        oxide_builtins_collections::weak_set::weak_set_constructor::<V> as *const (),
    ));
    for (name, nargs) in [
        ("add", 1),
        ("has", 1),
        ("delete", 1),
        ("getOrInsert", 2),
        ("entries", 0),
        ("keys", 0),
        ("values", 0),
    ] {
        let fn_ptr = match name {
            "add" => oxide_builtins_collections::weak_set::weak_set_add::<V> as *const (),
            "has" => oxide_builtins_collections::weak_set::weak_set_has::<V> as *const (),
            "delete" => oxide_builtins_collections::weak_set::weak_set_delete::<V> as *const (),
            "getOrInsert" => oxide_builtins_collections::weak_set::weak_set_get_or_insert::<V> as *const (),
            "entries" => oxide_builtins_collections::weak_set::weak_set_entries::<V> as *const (),
            "keys" => oxide_builtins_collections::weak_set::weak_set_keys::<V> as *const (),
            _ => oxide_builtins_collections::weak_set::weak_set_values::<V> as *const (),
        };
        specs.push(BuiltinSpec::weak_set_proto_method(name, "WeakSet", nargs, fn_ptr));
    }
    // WeakMap 构造器（Box 自建，P 留存 stub_objects）与原型方法（站点标签 = 族名）。
    specs.push(BuiltinSpec::global_constructor(
        "WeakMap",
        BuiltinCtorSlot::WeakMapConstructor,
        0,
        0,
        oxide_builtins_collections::weak_map::weak_map_constructor::<V> as *const (),
    ));
    for (name, nargs) in [
        ("set", 2),
        ("get", 1),
        ("has", 1),
        ("delete", 1),
        ("getOrInsert", 2),
        ("getOrInsertComputed", 2),
        ("entries", 0),
        ("keys", 0),
        ("values", 0),
    ] {
        let fn_ptr = match name {
            "set" => oxide_builtins_collections::weak_map::weak_map_set::<V> as *const (),
            "get" => oxide_builtins_collections::weak_map::weak_map_get::<V> as *const (),
            "has" => oxide_builtins_collections::weak_map::weak_map_has::<V> as *const (),
            "delete" => oxide_builtins_collections::weak_map::weak_map_delete::<V> as *const (),
            "getOrInsert" => oxide_builtins_collections::weak_map::weak_map_get_or_insert::<V> as *const (),
            "getOrInsertComputed" => {
                oxide_builtins_collections::weak_map::weak_map_get_or_insert_computed::<V> as *const ()
            }
            "entries" => oxide_builtins_collections::weak_map::weak_map_entries::<V> as *const (),
            "keys" => oxide_builtins_collections::weak_map::weak_map_keys::<V> as *const (),
            _ => oxide_builtins_collections::weak_map::weak_map_values::<V> as *const (),
        };
        specs.push(BuiltinSpec::weak_map_proto_method(name, "WeakMap", nargs, fn_ptr));
    }
    // Iterator 构造器（Box 自建）、静态方法与 %IteratorPrototype% 原型方法。
    specs.push(BuiltinSpec::global_constructor(
        "Iterator",
        BuiltinCtorSlot::IteratorConstructor,
        0,
        0,
        oxide_builtins_iterators::iterator::iterator_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("from", oxide_builtins_iterators::iterator::iterator_from::<V> as *const (), 1),
        ("zip", oxide_builtins_iterators::iterator::iterator_zip::<V> as *const (), 1),
        ("zipKeyed", oxide_builtins_iterators::iterator::iterator_zip_keyed::<V> as *const (), 1),
        ("concat", oxide_builtins_iterators::iterator::iterator_concat::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::iterator_static_method(name, nargs, fn_ptr));
    }
    for (name, fn_ptr, nargs) in [
        ("forEach", oxide_builtins_iterators::iterator::iterator_for_each::<V> as *const (), 1),
        ("every", oxide_builtins_iterators::iterator::iterator_every::<V> as *const (), 1),
        ("some", oxide_builtins_iterators::iterator::iterator_some::<V> as *const (), 1),
        ("find", oxide_builtins_iterators::iterator::iterator_find::<V> as *const (), 1),
        ("reduce", oxide_builtins_iterators::iterator::iterator_reduce::<V> as *const (), 1),
        ("toArray", oxide_builtins_iterators::iterator::iterator_to_array::<V> as *const (), 0),
        ("map", oxide_builtins_iterators::iterator::iterator_map::<V> as *const (), 1),
        ("filter", oxide_builtins_iterators::iterator::iterator_filter::<V> as *const (), 1),
        ("take", oxide_builtins_iterators::iterator::iterator_take::<V> as *const (), 1),
        ("drop", oxide_builtins_iterators::iterator::iterator_drop::<V> as *const (), 1),
        ("flatMap", oxide_builtins_iterators::iterator::iterator_flat_map::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::IteratorConstructor, nargs, fn_ptr));
    }
    specs.push(BuiltinSpec::proto_symbol_method(
        "[Symbol.iterator]",
        BuiltinCtorSlot::IteratorConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_ITERATOR,
        0,
        oxide_builtins_iterators::iterator::iterator_symbol_iterator::<V> as *const (),
    ));
    specs.push(BuiltinSpec::proto_symbol_method(
        "[Symbol.dispose]",
        BuiltinCtorSlot::IteratorConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_DISPOSE,
        0,
        oxide_builtins_iterators::iterator::iterator_dispose::<V> as *const (),
    ));
    // ArrayBuffer 构造器、静态 isView、species 访问器、原型方法与五枚只读访问器。
    specs.push(BuiltinSpec::global_constructor(
        "ArrayBuffer",
        BuiltinCtorSlot::ArrayBufferConstructor,
        1,
        1,
        oxide_builtins_typed_arrays::array_buffer::array_buffer_constructor::<V> as *const (),
    ));
    specs.push(BuiltinSpec::ctor_method(
        "isView",
        BuiltinCtorSlot::ArrayBufferConstructor,
        1,
        oxide_builtins_typed_arrays::array_buffer::array_buffer_is_view::<V> as *const (),
    ));
    specs.push(BuiltinSpec::ctor_symbol_getter(
        "get [Symbol.species]",
        BuiltinCtorSlot::ArrayBufferConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_SPECIES,
        oxide_builtins_array::array::array_species_get::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        (
            "resize",
            oxide_builtins_typed_arrays::array_buffer::array_buffer_resize::<V> as *const (),
            1,
        ),
        (
            "slice",
            oxide_builtins_typed_arrays::array_buffer::array_buffer_slice::<V> as *const (),
            2,
        ),
        (
            "sliceToImmutable",
            oxide_builtins_typed_arrays::array_buffer::array_buffer_slice_to_immutable::<V> as *const (),
            2,
        ),
        (
            "toString",
            oxide_builtins_typed_arrays::array_buffer::array_buffer_to_string::<V> as *const (),
            0,
        ),
        (
            "markImmutable",
            oxide_builtins_typed_arrays::array_buffer::array_buffer_mark_immutable::<V> as *const (),
            0,
        ),
        (
            "transfer",
            oxide_builtins_typed_arrays::array_buffer::array_buffer_transfer::<V> as *const (),
            0,
        ),
        (
            "transferToFixedLength",
            oxide_builtins_typed_arrays::array_buffer::array_buffer_transfer_to_fixed_length::<V> as *const (),
            0,
        ),
        (
            "transferToImmutable",
            oxide_builtins_typed_arrays::array_buffer::array_buffer_transfer_to_immutable::<V> as *const (),
            0,
        ),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::ArrayBufferConstructor, nargs, fn_ptr));
    }
    for (name, fn_ptr) in [
        (
            "byteLength",
            oxide_builtins_typed_arrays::array_buffer::array_buffer_byte_length::<V> as *const (),
        ),
        (
            "resizable",
            oxide_builtins_typed_arrays::array_buffer::array_buffer_resizable::<V> as *const (),
        ),
        (
            "maxByteLength",
            oxide_builtins_typed_arrays::array_buffer::array_buffer_max_byte_length::<V> as *const (),
        ),
        (
            "immutable",
            oxide_builtins_typed_arrays::array_buffer::array_buffer_immutable::<V> as *const (),
        ),
        (
            "detached",
            oxide_builtins_typed_arrays::array_buffer::array_buffer_detached::<V> as *const (),
        ),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(name, BuiltinCtorSlot::ArrayBufferConstructor, fn_ptr));
    }
    // SharedArrayBuffer 构造器、原型 grow/slice 与三枚只读访问器。
    specs.push(BuiltinSpec::global_constructor(
        "SharedArrayBuffer",
        BuiltinCtorSlot::SharedArrayBufferConstructor,
        1,
        1,
        oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        (
            "grow",
            oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_grow::<V> as *const (),
            1,
        ),
        (
            "slice",
            oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_slice::<V> as *const (),
            2,
        ),
    ] {
        specs.push(BuiltinSpec::proto_method(
            name,
            BuiltinCtorSlot::SharedArrayBufferConstructor,
            nargs,
            fn_ptr,
        ));
    }
    for (name, fn_ptr) in [
        (
            "byteLength",
            oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_byte_length::<V> as *const (),
        ),
        (
            "maxByteLength",
            oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_max_byte_length::<V> as *const (),
        ),
        (
            "growable",
            oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_growable::<V> as *const (),
        ),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(
            name,
            BuiltinCtorSlot::SharedArrayBufferConstructor,
            fn_ptr,
        ));
    }
    // DataView 构造器、原型 21 个读写方法与 toString、三枚只读访问器。
    specs.push(BuiltinSpec::global_constructor(
        "DataView",
        BuiltinCtorSlot::DataViewConstructor,
        1,
        1,
        oxide_builtins_typed_arrays::data_view::data_view_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("getInt8", oxide_builtins_typed_arrays::data_view::data_view_get_int8::<V> as *const (), 1),
        (
            "getUint8",
            oxide_builtins_typed_arrays::data_view::data_view_get_uint8::<V> as *const (),
            1,
        ),
        (
            "getInt16",
            oxide_builtins_typed_arrays::data_view::data_view_get_int16::<V> as *const (),
            1,
        ),
        (
            "getUint16",
            oxide_builtins_typed_arrays::data_view::data_view_get_uint16::<V> as *const (),
            1,
        ),
        (
            "getInt32",
            oxide_builtins_typed_arrays::data_view::data_view_get_int32::<V> as *const (),
            1,
        ),
        (
            "getUint32",
            oxide_builtins_typed_arrays::data_view::data_view_get_uint32::<V> as *const (),
            1,
        ),
        (
            "getFloat32",
            oxide_builtins_typed_arrays::data_view::data_view_get_float32::<V> as *const (),
            1,
        ),
        (
            "getFloat16",
            oxide_builtins_typed_arrays::data_view::data_view_get_float16::<V> as *const (),
            1,
        ),
        (
            "getFloat64",
            oxide_builtins_typed_arrays::data_view::data_view_get_float64::<V> as *const (),
            1,
        ),
        (
            "getBigInt64",
            oxide_builtins_typed_arrays::data_view::data_view_get_big_int64::<V> as *const (),
            1,
        ),
        (
            "getBigUint64",
            oxide_builtins_typed_arrays::data_view::data_view_get_big_uint64::<V> as *const (),
            1,
        ),
        ("setInt8", oxide_builtins_typed_arrays::data_view::data_view_set_int8::<V> as *const (), 2),
        (
            "setUint8",
            oxide_builtins_typed_arrays::data_view::data_view_set_uint8::<V> as *const (),
            2,
        ),
        (
            "setInt16",
            oxide_builtins_typed_arrays::data_view::data_view_set_int16::<V> as *const (),
            2,
        ),
        (
            "setUint16",
            oxide_builtins_typed_arrays::data_view::data_view_set_uint16::<V> as *const (),
            2,
        ),
        (
            "setInt32",
            oxide_builtins_typed_arrays::data_view::data_view_set_int32::<V> as *const (),
            2,
        ),
        (
            "setUint32",
            oxide_builtins_typed_arrays::data_view::data_view_set_uint32::<V> as *const (),
            2,
        ),
        (
            "setFloat32",
            oxide_builtins_typed_arrays::data_view::data_view_set_float32::<V> as *const (),
            2,
        ),
        (
            "setFloat16",
            oxide_builtins_typed_arrays::data_view::data_view_set_float16::<V> as *const (),
            2,
        ),
        (
            "setFloat64",
            oxide_builtins_typed_arrays::data_view::data_view_set_float64::<V> as *const (),
            2,
        ),
        (
            "setBigInt64",
            oxide_builtins_typed_arrays::data_view::data_view_set_big_int64::<V> as *const (),
            2,
        ),
        (
            "setBigUint64",
            oxide_builtins_typed_arrays::data_view::data_view_set_big_uint64::<V> as *const (),
            2,
        ),
        (
            "toString",
            oxide_builtins_typed_arrays::data_view::data_view_to_string::<V> as *const (),
            0,
        ),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::DataViewConstructor, nargs, fn_ptr));
    }
    for (name, fn_ptr) in [
        (
            "buffer",
            oxide_builtins_typed_arrays::data_view::data_view_buffer_getter::<V> as *const (),
        ),
        (
            "byteOffset",
            oxide_builtins_typed_arrays::data_view::data_view_byte_offset_getter::<V> as *const (),
        ),
        (
            "byteLength",
            oxide_builtins_typed_arrays::data_view::data_view_byte_length_getter::<V> as *const (),
        ),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(name, BuiltinCtorSlot::DataViewConstructor, fn_ptr));
    }
    // TypedArray 家族：抽象构造器 of/from、共享原型 30 方法、四枚只读访问器、
    // @@toStringTag 符号访问器与 Uint8Array base64/hex 特置；11 个具体构造器
    // （configure 与 global 名、BYTES_PER_ELEMENT 由 VM 侧安装）。
    for (name, fn_ptr, nargs) in [
        ("of", oxide_builtins_typed_arrays::typed_array::typed_array_of::<V> as *const (), 0),
        ("from", oxide_builtins_typed_arrays::typed_array::typed_array_from::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::ctor_method(
            name,
            BuiltinCtorSlot::TypedArrayAbstractConstructor,
            nargs,
            fn_ptr,
        ));
    }
    for (name, fn_ptr, nargs) in [
        ("at", oxide_builtins_typed_arrays::typed_array::typed_array_at::<V> as *const (), 1),
        ("fill", oxide_builtins_typed_arrays::typed_array::typed_array_fill::<V> as *const (), 1),
        ("set", oxide_builtins_typed_arrays::typed_array::typed_array_set::<V> as *const (), 1),
        ("slice", oxide_builtins_typed_arrays::typed_array::typed_array_slice::<V> as *const (), 2),
        (
            "subarray",
            oxide_builtins_typed_arrays::typed_array::typed_array_subarray::<V> as *const (),
            2,
        ),
        ("map", oxide_builtins_typed_arrays::typed_array::typed_array_map::<V> as *const (), 1),
        (
            "filter",
            oxide_builtins_typed_arrays::typed_array::typed_array_filter::<V> as *const (),
            1,
        ),
        (
            "reduce",
            oxide_builtins_typed_arrays::typed_array::typed_array_reduce::<V> as *const (),
            1,
        ),
        (
            "reduceRight",
            oxide_builtins_typed_arrays::typed_array::typed_array_reduce_right::<V> as *const (),
            1,
        ),
        (
            "forEach",
            oxide_builtins_typed_arrays::typed_array::typed_array_for_each::<V> as *const (),
            1,
        ),
        ("every", oxide_builtins_typed_arrays::typed_array::typed_array_every::<V> as *const (), 1),
        ("some", oxide_builtins_typed_arrays::typed_array::typed_array_some::<V> as *const (), 1),
        ("find", oxide_builtins_typed_arrays::typed_array::typed_array_find::<V> as *const (), 1),
        (
            "findIndex",
            oxide_builtins_typed_arrays::typed_array::typed_array_find_index::<V> as *const (),
            1,
        ),
        (
            "findLast",
            oxide_builtins_typed_arrays::typed_array::typed_array_find_last::<V> as *const (),
            1,
        ),
        (
            "findLastIndex",
            oxide_builtins_typed_arrays::typed_array::typed_array_find_last_index::<V> as *const (),
            1,
        ),
        (
            "indexOf",
            oxide_builtins_typed_arrays::typed_array::typed_array_index_of::<V> as *const (),
            1,
        ),
        (
            "lastIndexOf",
            oxide_builtins_typed_arrays::typed_array::typed_array_last_index_of::<V> as *const (),
            1,
        ),
        (
            "includes",
            oxide_builtins_typed_arrays::typed_array::typed_array_includes::<V> as *const (),
            1,
        ),
        ("join", oxide_builtins_typed_arrays::typed_array::typed_array_join::<V> as *const (), 1),
        (
            "values",
            oxide_builtins_typed_arrays::typed_array::typed_array_values::<V> as *const (),
            0,
        ),
        ("keys", oxide_builtins_typed_arrays::typed_array::typed_array_keys::<V> as *const (), 0),
        (
            "entries",
            oxide_builtins_typed_arrays::typed_array::typed_array_entries::<V> as *const (),
            0,
        ),
        ("sort", oxide_builtins_typed_arrays::typed_array::typed_array_sort::<V> as *const (), 1),
        (
            "reverse",
            oxide_builtins_typed_arrays::typed_array::typed_array_reverse::<V> as *const (),
            0,
        ),
        (
            "copyWithin",
            oxide_builtins_typed_arrays::typed_array::typed_array_copy_within::<V> as *const (),
            2,
        ),
        (
            "toLocaleString",
            oxide_builtins_typed_arrays::typed_array::typed_array_to_locale_string::<V> as *const (),
            0,
        ),
        (
            "toReversed",
            oxide_builtins_typed_arrays::typed_array::typed_array_to_reversed::<V> as *const (),
            0,
        ),
        (
            "toSorted",
            oxide_builtins_typed_arrays::typed_array::typed_array_to_sorted::<V> as *const (),
            1,
        ),
        ("with", oxide_builtins_typed_arrays::typed_array::typed_array_with::<V> as *const (), 2),
    ] {
        specs.push(BuiltinSpec::proto_method(
            name,
            BuiltinCtorSlot::TypedArrayAbstractConstructor,
            nargs,
            fn_ptr,
        ));
    }
    for (name, fn_ptr) in [
        (
            "buffer",
            oxide_builtins_typed_arrays::typed_array::typed_array_buffer_getter::<V> as *const (),
        ),
        (
            "byteOffset",
            oxide_builtins_typed_arrays::typed_array::typed_array_byte_offset_getter::<V> as *const (),
        ),
        (
            "byteLength",
            oxide_builtins_typed_arrays::typed_array::typed_array_byte_length_getter::<V> as *const (),
        ),
        (
            "length",
            oxide_builtins_typed_arrays::typed_array::typed_array_length_getter::<V> as *const (),
        ),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(
            name,
            BuiltinCtorSlot::TypedArrayAbstractConstructor,
            fn_ptr,
        ));
    }
    specs.push(BuiltinSpec::proto_symbol_getter(
        "get [Symbol.toStringTag]",
        BuiltinCtorSlot::TypedArrayAbstractConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
        oxide_builtins_typed_arrays::typed_array::typed_array_to_string_tag_getter::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        (
            "toBase64",
            oxide_builtins_typed_arrays::typed_array::uint8array_to_base64::<V> as *const (),
            0,
        ),
        ("toHex", oxide_builtins_typed_arrays::typed_array::uint8array_to_hex::<V> as *const (), 0),
        (
            "setFromBase64",
            oxide_builtins_typed_arrays::typed_array::uint8array_set_from_base64::<V> as *const (),
            1,
        ),
        (
            "setFromHex",
            oxide_builtins_typed_arrays::typed_array::uint8array_set_from_hex::<V> as *const (),
            1,
        ),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::Uint8ArrayConstructor, nargs, fn_ptr));
    }
    for (name, fn_ptr, nargs) in [
        (
            "fromBase64",
            oxide_builtins_typed_arrays::typed_array::uint8array_from_base64::<V> as *const (),
            1,
        ),
        (
            "fromHex",
            oxide_builtins_typed_arrays::typed_array::uint8array_from_hex::<V> as *const (),
            1,
        ),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::Uint8ArrayConstructor, nargs, fn_ptr));
    }
    for (name, ctor_slot, fn_ptr) in [
        (
            "Int8Array",
            BuiltinCtorSlot::Int8ArrayConstructor,
            oxide_builtins_typed_arrays::typed_array::int8array_constructor::<V> as *const (),
        ),
        (
            "Uint8Array",
            BuiltinCtorSlot::Uint8ArrayConstructor,
            oxide_builtins_typed_arrays::typed_array::uint8array_constructor::<V> as *const (),
        ),
        (
            "Uint8ClampedArray",
            BuiltinCtorSlot::Uint8ClampedArrayConstructor,
            oxide_builtins_typed_arrays::typed_array::uint8clampedarray_constructor::<V> as *const (),
        ),
        (
            "Int16Array",
            BuiltinCtorSlot::Int16ArrayConstructor,
            oxide_builtins_typed_arrays::typed_array::int16array_constructor::<V> as *const (),
        ),
        (
            "Uint16Array",
            BuiltinCtorSlot::Uint16ArrayConstructor,
            oxide_builtins_typed_arrays::typed_array::uint16array_constructor::<V> as *const (),
        ),
        (
            "Int32Array",
            BuiltinCtorSlot::Int32ArrayConstructor,
            oxide_builtins_typed_arrays::typed_array::int32array_constructor::<V> as *const (),
        ),
        (
            "Uint32Array",
            BuiltinCtorSlot::Uint32ArrayConstructor,
            oxide_builtins_typed_arrays::typed_array::uint32array_constructor::<V> as *const (),
        ),
        (
            "Float32Array",
            BuiltinCtorSlot::Float32ArrayConstructor,
            oxide_builtins_typed_arrays::typed_array::float32array_constructor::<V> as *const (),
        ),
        (
            "Float64Array",
            BuiltinCtorSlot::Float64ArrayConstructor,
            oxide_builtins_typed_arrays::typed_array::float64array_constructor::<V> as *const (),
        ),
        (
            "BigInt64Array",
            BuiltinCtorSlot::BigInt64ArrayConstructor,
            oxide_builtins_typed_arrays::typed_array::bigint64array_constructor::<V> as *const (),
        ),
        (
            "BigUint64Array",
            BuiltinCtorSlot::BigUint64ArrayConstructor,
            oxide_builtins_typed_arrays::typed_array::biguint64array_constructor::<V> as *const (),
        ),
    ] {
        specs.push(BuiltinSpec::global_constructor(name, ctor_slot, 3, 3, fn_ptr));
    }
    // Atomics 单例纯对象：全局槽与 14 个原子方法。
    specs.push(BuiltinSpec::global_value("Atomics", BuiltinCtorSlot::AtomicsObject));
    for (name, fn_ptr, nargs) in [
        ("load", oxide_builtins_typed_arrays::atomics::atomics_load::<V> as *const (), 2),
        ("store", oxide_builtins_typed_arrays::atomics::atomics_store::<V> as *const (), 3),
        ("exchange", oxide_builtins_typed_arrays::atomics::atomics_exchange::<V> as *const (), 3),
        ("add", oxide_builtins_typed_arrays::atomics::atomics_add::<V> as *const (), 3),
        ("sub", oxide_builtins_typed_arrays::atomics::atomics_sub::<V> as *const (), 3),
        ("and", oxide_builtins_typed_arrays::atomics::atomics_and::<V> as *const (), 3),
        ("or", oxide_builtins_typed_arrays::atomics::atomics_or::<V> as *const (), 3),
        ("xor", oxide_builtins_typed_arrays::atomics::atomics_xor::<V> as *const (), 3),
        (
            "compareExchange",
            oxide_builtins_typed_arrays::atomics::atomics_compare_exchange::<V> as *const (),
            4,
        ),
        (
            "isLockFree",
            oxide_builtins_typed_arrays::atomics::atomics_is_lock_free::<V> as *const (),
            1,
        ),
        ("wait", oxide_builtins_typed_arrays::atomics::atomics_wait::<V> as *const (), 4),
        ("notify", oxide_builtins_typed_arrays::atomics::atomics_notify::<V> as *const (), 3),
        ("waitAsync", oxide_builtins_typed_arrays::atomics::atomics_wait_async::<V> as *const (), 4),
        ("pause", oxide_builtins_typed_arrays::atomics::atomics_pause::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::AtomicsObject, nargs, fn_ptr));
    }
    // Date 构造器（length 7）、3 个静态方法、48 个原型方法、@@toPrimitive 与 global 槽。
    specs.push(BuiltinSpec::global_constructor(
        "Date",
        BuiltinCtorSlot::DateConstructor,
        7,
        7,
        crate::date::date_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("now", crate::date::date_now::<V> as *const (), 0),
        ("parse", crate::date::date_parse::<V> as *const (), 1),
        ("UTC", crate::date::date_utc::<V> as *const (), 7),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::DateConstructor, nargs, fn_ptr));
    }
    for (name, fn_ptr, nargs) in [
        ("getTime", crate::date::date_get_time::<V> as *const (), 0),
        ("getFullYear", crate::date::date_get_full_year::<V> as *const (), 0),
        ("getMonth", crate::date::date_get_month::<V> as *const (), 0),
        ("getDate", crate::date::date_get_date::<V> as *const (), 0),
        ("getDay", crate::date::date_get_day::<V> as *const (), 0),
        ("getHours", crate::date::date_get_hours::<V> as *const (), 0),
        ("getMinutes", crate::date::date_get_minutes::<V> as *const (), 0),
        ("getSeconds", crate::date::date_get_seconds::<V> as *const (), 0),
        ("getMilliseconds", crate::date::date_get_milliseconds::<V> as *const (), 0),
        ("getUTCFullYear", crate::date::date_get_utc_full_year::<V> as *const (), 0),
        ("getUTCMonth", crate::date::date_get_utc_month::<V> as *const (), 0),
        ("getUTCDate", crate::date::date_get_utc_date::<V> as *const (), 0),
        ("getUTCDay", crate::date::date_get_utc_day::<V> as *const (), 0),
        ("getUTCHours", crate::date::date_get_utc_hours::<V> as *const (), 0),
        ("getUTCMinutes", crate::date::date_get_utc_minutes::<V> as *const (), 0),
        ("getUTCSeconds", crate::date::date_get_utc_seconds::<V> as *const (), 0),
        ("getUTCMilliseconds", crate::date::date_get_utc_milliseconds::<V> as *const (), 0),
        ("getTimezoneOffset", crate::date::date_get_timezone_offset::<V> as *const (), 0),
        ("setTime", crate::date::date_set_time::<V> as *const (), 1),
        ("setFullYear", crate::date::date_set_full_year::<V> as *const (), 3),
        ("setMonth", crate::date::date_set_month::<V> as *const (), 2),
        ("setDate", crate::date::date_set_date::<V> as *const (), 1),
        ("setHours", crate::date::date_set_hours::<V> as *const (), 4),
        ("setMinutes", crate::date::date_set_minutes::<V> as *const (), 3),
        ("setSeconds", crate::date::date_set_seconds::<V> as *const (), 2),
        ("setMilliseconds", crate::date::date_set_milliseconds::<V> as *const (), 1),
        ("setUTCFullYear", crate::date::date_set_utc_full_year::<V> as *const (), 3),
        ("setUTCMonth", crate::date::date_set_utc_month::<V> as *const (), 2),
        ("setUTCDate", crate::date::date_set_utc_date::<V> as *const (), 1),
        ("setUTCHours", crate::date::date_set_utc_hours::<V> as *const (), 4),
        ("setUTCMinutes", crate::date::date_set_utc_minutes::<V> as *const (), 3),
        ("setUTCSeconds", crate::date::date_set_utc_seconds::<V> as *const (), 2),
        ("setUTCMilliseconds", crate::date::date_set_utc_milliseconds::<V> as *const (), 1),
        ("getYear", crate::date::date_get_year::<V> as *const (), 0),
        ("setYear", crate::date::date_set_year::<V> as *const (), 1),
        ("toISOString", crate::date::date_to_iso_string::<V> as *const (), 0),
        ("toJSON", crate::date::date_to_json::<V> as *const (), 1),
        ("toString", crate::date::date_to_string::<V> as *const (), 0),
        ("toDateString", crate::date::date_to_date_string::<V> as *const (), 0),
        ("toTimeString", crate::date::date_to_time_string::<V> as *const (), 0),
        ("toUTCString", crate::date::date_to_utc_string::<V> as *const (), 0),
        ("toGMTString", crate::date::date_to_gmt_string::<V> as *const (), 0),
        ("toLocaleDateString", crate::date::date_to_locale_date_string::<V> as *const (), 0),
        ("toLocaleString", crate::date::date_to_locale_string::<V> as *const (), 0),
        ("toLocaleTimeString", crate::date::date_to_locale_time_string::<V> as *const (), 0),
        ("valueOf", crate::date::date_value_of::<V> as *const (), 0),
        ("toTemporalInstant", crate::date::date_to_temporal_instant::<V> as *const (), 0),
        ("toSource", oxide_builtins_module::to_source::to_source_date::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::DateConstructor, nargs, fn_ptr));
    }
    specs.push(BuiltinSpec::proto_symbol_method(
        "[Symbol.toPrimitive]",
        BuiltinCtorSlot::DateConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_PRIMITIVE,
        1,
        crate::date::date_to_primitive::<V> as *const (),
    ));
    // Temporal.Now：8 个方法与 @@toStringTag。
    for (name, fn_ptr, nargs) in [
        ("instant", oxide_builtins_temporal::temporal::now_instant::<V> as *const (), 0),
        ("timeZoneId", oxide_builtins_temporal::temporal::now_time_zone_id::<V> as *const (), 0),
        ("plainDateISO", oxide_builtins_temporal::temporal::now_plain_date_iso::<V> as *const (), 0),
        (
            "plainDateTimeISO",
            oxide_builtins_temporal::temporal::now_plain_date_time_iso::<V> as *const (),
            0,
        ),
        ("plainTimeISO", oxide_builtins_temporal::temporal::now_plain_time_iso::<V> as *const (), 0),
        (
            "plainMonthDayISO",
            oxide_builtins_temporal::temporal::now_plain_month_day_iso::<V> as *const (),
            0,
        ),
        (
            "plainYearMonthISO",
            oxide_builtins_temporal::temporal::now_plain_year_month_iso::<V> as *const (),
            0,
        ),
        (
            "zonedDateTimeISO",
            oxide_builtins_temporal::temporal::now_zoned_date_time_iso::<V> as *const (),
            0,
        ),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::TemporalNowObject, nargs, fn_ptr));
    }
    specs.push(BuiltinSpec::symbol_data_prop(
        "Temporal.Now",
        BuiltinCtorSlot::TemporalNowObject,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
    ));
    // Temporal.Instant：构造器（length 1）、4 个静态方法、4 个访问器、
    // 13 个原型方法与 @@toStringTag。
    specs.push(BuiltinSpec::global_constructor(
        "Instant",
        BuiltinCtorSlot::TemporalInstantConstructor,
        1,
        1,
        oxide_builtins_temporal::temporal::instant_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("from", oxide_builtins_temporal::temporal::instant_from::<V> as *const (), 1),
        ("compare", oxide_builtins_temporal::temporal::instant_compare::<V> as *const (), 2),
        (
            "fromEpochMilliseconds",
            oxide_builtins_temporal::temporal::instant_from_epoch_milliseconds::<V> as *const (),
            1,
        ),
        (
            "fromEpochNanoseconds",
            oxide_builtins_temporal::temporal::instant_from_epoch_nanoseconds::<V> as *const (),
            1,
        ),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::TemporalInstantConstructor, nargs, fn_ptr));
    }
    for (name, getter) in [
        ("epochSeconds", oxide_builtins_temporal::temporal::instant_epoch_seconds::<V> as *const ()),
        (
            "epochMilliseconds",
            oxide_builtins_temporal::temporal::instant_epoch_milliseconds::<V> as *const (),
        ),
        (
            "epochMicroseconds",
            oxide_builtins_temporal::temporal::instant_epoch_microseconds::<V> as *const (),
        ),
        (
            "epochNanoseconds",
            oxide_builtins_temporal::temporal::instant_epoch_nanoseconds::<V> as *const (),
        ),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(
            name,
            BuiltinCtorSlot::TemporalInstantConstructor,
            getter,
        ));
    }
    for (name, fn_ptr, nargs) in [
        ("add", oxide_builtins_temporal::temporal::instant_add::<V> as *const (), 1),
        ("equals", oxide_builtins_temporal::temporal::instant_equals::<V> as *const (), 1),
        ("round", oxide_builtins_temporal::temporal::instant_round::<V> as *const (), 1),
        ("since", oxide_builtins_temporal::temporal::instant_since::<V> as *const (), 1),
        ("subtract", oxide_builtins_temporal::temporal::instant_subtract::<V> as *const (), 1),
        ("toJSON", oxide_builtins_temporal::temporal::instant_to_json::<V> as *const (), 0),
        (
            "toLocaleString",
            oxide_builtins_temporal::temporal::instant_to_locale_string::<V> as *const (),
            0,
        ),
        ("toString", oxide_builtins_temporal::temporal::instant_to_string::<V> as *const (), 0),
        (
            "toZonedDateTimeISO",
            oxide_builtins_temporal::temporal::instant_to_zoned_date_time_iso::<V> as *const (),
            1,
        ),
        ("until", oxide_builtins_temporal::temporal::instant_until::<V> as *const (), 1),
        ("valueOf", oxide_builtins_temporal::temporal::instant_value_of::<V> as *const (), 0),
        ("with", oxide_builtins_temporal::temporal::instant_with::<V> as *const (), 1),
        ("toDate", oxide_builtins_temporal::temporal::instant_to_date::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(
            name,
            BuiltinCtorSlot::TemporalInstantConstructor,
            nargs,
            fn_ptr,
        ));
    }
    specs.push(BuiltinSpec::symbol_data_prop(
        "Temporal.Instant",
        BuiltinCtorSlot::TemporalInstantConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
    ));
    // Temporal.ZonedDateTime：构造器（length 2）、2 个静态方法、30 个访问器、
    // @@toStringTag（在原型方法之前）与 20 个原型方法。
    specs.push(BuiltinSpec::global_constructor(
        "ZonedDateTime",
        BuiltinCtorSlot::TemporalZonedDateTimeConstructor,
        2,
        2,
        oxide_builtins_temporal::temporal::zoned_date_time_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("from", oxide_builtins_temporal::temporal::zoned_date_time_from::<V> as *const (), 1),
        ("compare", oxide_builtins_temporal::temporal::zoned_date_time_compare::<V> as *const (), 2),
    ] {
        specs.push(BuiltinSpec::ctor_method(
            name,
            BuiltinCtorSlot::TemporalZonedDateTimeConstructor,
            nargs,
            fn_ptr,
        ));
    }
    for (name, getter) in [
        (
            "epochNanoseconds",
            oxide_builtins_temporal::temporal::zoned_date_time_epoch_nanoseconds::<V> as *const (),
        ),
        (
            "timeZoneId",
            oxide_builtins_temporal::temporal::zoned_date_time_time_zone_id::<V> as *const (),
        ),
        (
            "calendarId",
            oxide_builtins_temporal::temporal::zoned_date_time_calendar_id::<V> as *const (),
        ),
        (
            "epochSeconds",
            oxide_builtins_temporal::temporal::zoned_date_time_epoch_seconds::<V> as *const (),
        ),
        (
            "epochMilliseconds",
            oxide_builtins_temporal::temporal::zoned_date_time_epoch_milliseconds::<V> as *const (),
        ),
        (
            "epochMicroseconds",
            oxide_builtins_temporal::temporal::zoned_date_time_epoch_microseconds::<V> as *const (),
        ),
        ("offset", oxide_builtins_temporal::temporal::zoned_date_time_offset::<V> as *const ()),
        (
            "offsetNanoseconds",
            oxide_builtins_temporal::temporal::zoned_date_time_offset_nanoseconds::<V> as *const (),
        ),
        ("year", oxide_builtins_temporal::temporal::zoned_date_time_year::<V> as *const ()),
        ("month", oxide_builtins_temporal::temporal::zoned_date_time_month::<V> as *const ()),
        ("day", oxide_builtins_temporal::temporal::zoned_date_time_day::<V> as *const ()),
        ("hour", oxide_builtins_temporal::temporal::zoned_date_time_hour::<V> as *const ()),
        ("minute", oxide_builtins_temporal::temporal::zoned_date_time_minute::<V> as *const ()),
        ("second", oxide_builtins_temporal::temporal::zoned_date_time_second::<V> as *const ()),
        (
            "millisecond",
            oxide_builtins_temporal::temporal::zoned_date_time_millisecond::<V> as *const (),
        ),
        (
            "microsecond",
            oxide_builtins_temporal::temporal::zoned_date_time_microsecond::<V> as *const (),
        ),
        (
            "nanosecond",
            oxide_builtins_temporal::temporal::zoned_date_time_nanosecond::<V> as *const (),
        ),
        (
            "dayOfWeek",
            oxide_builtins_temporal::temporal::zoned_date_time_day_of_week::<V> as *const (),
        ),
        (
            "dayOfYear",
            oxide_builtins_temporal::temporal::zoned_date_time_day_of_year::<V> as *const (),
        ),
        (
            "weekOfYear",
            oxide_builtins_temporal::temporal::zoned_date_time_week_of_year::<V> as *const (),
        ),
        (
            "yearOfWeek",
            oxide_builtins_temporal::temporal::zoned_date_time_year_of_week::<V> as *const (),
        ),
        (
            "monthCode",
            oxide_builtins_temporal::temporal::zoned_date_time_month_code::<V> as *const (),
        ),
        (
            "daysInMonth",
            oxide_builtins_temporal::temporal::zoned_date_time_days_in_month::<V> as *const (),
        ),
        (
            "daysInWeek",
            oxide_builtins_temporal::temporal::zoned_date_time_days_in_week::<V> as *const (),
        ),
        (
            "daysInYear",
            oxide_builtins_temporal::temporal::zoned_date_time_days_in_year::<V> as *const (),
        ),
        (
            "monthsInYear",
            oxide_builtins_temporal::temporal::zoned_date_time_months_in_year::<V> as *const (),
        ),
        (
            "inLeapYear",
            oxide_builtins_temporal::temporal::zoned_date_time_in_leap_year::<V> as *const (),
        ),
        ("era", oxide_builtins_temporal::temporal::zoned_date_time_era::<V> as *const ()),
        ("eraYear", oxide_builtins_temporal::temporal::zoned_date_time_era_year::<V> as *const ()),
        (
            "hoursInDay",
            oxide_builtins_temporal::temporal::zoned_date_time_hours_in_day::<V> as *const (),
        ),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(
            name,
            BuiltinCtorSlot::TemporalZonedDateTimeConstructor,
            getter,
        ));
    }
    specs.push(BuiltinSpec::symbol_data_prop(
        "Temporal.ZonedDateTime",
        BuiltinCtorSlot::TemporalZonedDateTimeConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
    ));
    for (name, fn_ptr, nargs) in [
        ("toJSON", oxide_builtins_temporal::temporal::zoned_date_time_to_json::<V> as *const (), 0),
        (
            "toLocaleString",
            oxide_builtins_temporal::temporal::zoned_date_time_to_locale_string::<V> as *const (),
            0,
        ),
        (
            "toString",
            oxide_builtins_temporal::temporal::zoned_date_time_to_string::<V> as *const (),
            0,
        ),
        (
            "valueOf",
            oxide_builtins_temporal::temporal::zoned_date_time_value_of::<V> as *const (),
            0,
        ),
        (
            "withTimeZone",
            oxide_builtins_temporal::temporal::zoned_date_time_with_time_zone::<V> as *const (),
            1,
        ),
        ("equals", oxide_builtins_temporal::temporal::zoned_date_time_equals::<V> as *const (), 1),
        ("round", oxide_builtins_temporal::temporal::zoned_date_time_round::<V> as *const (), 1),
        ("until", oxide_builtins_temporal::temporal::zoned_date_time_until::<V> as *const (), 1),
        ("since", oxide_builtins_temporal::temporal::zoned_date_time_since::<V> as *const (), 1),
        ("with", oxide_builtins_temporal::temporal::zoned_date_time_with::<V> as *const (), 1),
        (
            "withCalendar",
            oxide_builtins_temporal::temporal::zoned_date_time_with_calendar::<V> as *const (),
            1,
        ),
        (
            "withPlainTime",
            oxide_builtins_temporal::temporal::zoned_date_time_with_plain_time::<V> as *const (),
            1,
        ),
        ("add", oxide_builtins_temporal::temporal::zoned_date_time_add::<V> as *const (), 1),
        (
            "subtract",
            oxide_builtins_temporal::temporal::zoned_date_time_subtract::<V> as *const (),
            1,
        ),
        (
            "toInstant",
            oxide_builtins_temporal::temporal::zoned_date_time_to_instant::<V> as *const (),
            0,
        ),
        (
            "toPlainDate",
            oxide_builtins_temporal::temporal::zoned_date_time_to_plain_date::<V> as *const (),
            0,
        ),
        (
            "toPlainDateTime",
            oxide_builtins_temporal::temporal::zoned_date_time_to_plain_date_time::<V> as *const (),
            0,
        ),
        (
            "toPlainTime",
            oxide_builtins_temporal::temporal::zoned_date_time_to_plain_time::<V> as *const (),
            0,
        ),
        (
            "startOfDay",
            oxide_builtins_temporal::temporal::zoned_date_time_start_of_day::<V> as *const (),
            0,
        ),
        (
            "getTimeZoneTransition",
            oxide_builtins_temporal::temporal::zoned_date_time_get_time_zone_transition::<V> as *const (),
            1,
        ),
    ] {
        specs.push(BuiltinSpec::proto_method(
            name,
            BuiltinCtorSlot::TemporalZonedDateTimeConstructor,
            nargs,
            fn_ptr,
        ));
    }
    // Temporal.PlainDate：构造器（length 3）、2 个静态方法、16 个访问器、
    // 15 个原型方法与 @@toStringTag。
    specs.push(BuiltinSpec::global_constructor(
        "PlainDate",
        BuiltinCtorSlot::TemporalPlainDateConstructor,
        3,
        3,
        oxide_builtins_temporal::temporal::plain_date_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("from", oxide_builtins_temporal::temporal::plain_date_from::<V> as *const (), 1),
        ("compare", oxide_builtins_temporal::temporal::plain_date_compare::<V> as *const (), 2),
    ] {
        specs.push(BuiltinSpec::ctor_method(
            name,
            BuiltinCtorSlot::TemporalPlainDateConstructor,
            nargs,
            fn_ptr,
        ));
    }
    for (name, getter) in [
        ("year", oxide_builtins_temporal::temporal::plain_date_year::<V> as *const ()),
        ("month", oxide_builtins_temporal::temporal::plain_date_month::<V> as *const ()),
        ("day", oxide_builtins_temporal::temporal::plain_date_day::<V> as *const ()),
        ("dayOfWeek", oxide_builtins_temporal::temporal::plain_date_day_of_week::<V> as *const ()),
        ("dayOfYear", oxide_builtins_temporal::temporal::plain_date_day_of_year::<V> as *const ()),
        (
            "daysInMonth",
            oxide_builtins_temporal::temporal::plain_date_days_in_month::<V> as *const (),
        ),
        ("daysInWeek", oxide_builtins_temporal::temporal::plain_date_days_in_week::<V> as *const ()),
        ("daysInYear", oxide_builtins_temporal::temporal::plain_date_days_in_year::<V> as *const ()),
        (
            "monthsInYear",
            oxide_builtins_temporal::temporal::plain_date_months_in_year::<V> as *const (),
        ),
        ("inLeapYear", oxide_builtins_temporal::temporal::plain_date_in_leap_year::<V> as *const ()),
        ("weekOfYear", oxide_builtins_temporal::temporal::plain_date_week_of_year::<V> as *const ()),
        ("yearOfWeek", oxide_builtins_temporal::temporal::plain_date_year_of_week::<V> as *const ()),
        ("monthCode", oxide_builtins_temporal::temporal::plain_date_month_code::<V> as *const ()),
        ("era", oxide_builtins_temporal::temporal::plain_date_era::<V> as *const ()),
        ("eraYear", oxide_builtins_temporal::temporal::plain_date_era_year::<V> as *const ()),
        ("calendarId", oxide_builtins_temporal::temporal::plain_date_calendar_id::<V> as *const ()),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(
            name,
            BuiltinCtorSlot::TemporalPlainDateConstructor,
            getter,
        ));
    }
    for (name, fn_ptr, nargs) in [
        ("toString", oxide_builtins_temporal::temporal::plain_date_to_string::<V> as *const (), 0),
        ("toJSON", oxide_builtins_temporal::temporal::plain_date_to_json::<V> as *const (), 0),
        ("valueOf", oxide_builtins_temporal::temporal::plain_date_value_of::<V> as *const (), 0),
        ("equals", oxide_builtins_temporal::temporal::plain_date_equals::<V> as *const (), 1),
        ("add", oxide_builtins_temporal::temporal::plain_date_add::<V> as *const (), 1),
        ("subtract", oxide_builtins_temporal::temporal::plain_date_subtract::<V> as *const (), 1),
        ("until", oxide_builtins_temporal::temporal::plain_date_until::<V> as *const (), 1),
        ("since", oxide_builtins_temporal::temporal::plain_date_since::<V> as *const (), 1),
        ("with", oxide_builtins_temporal::temporal::plain_date_with::<V> as *const (), 1),
        (
            "withCalendar",
            oxide_builtins_temporal::temporal::plain_date_with_calendar::<V> as *const (),
            1,
        ),
        (
            "toPlainDateTime",
            oxide_builtins_temporal::temporal::plain_date_to_plain_date_time::<V> as *const (),
            0,
        ),
        (
            "toPlainMonthDay",
            oxide_builtins_temporal::temporal::plain_date_to_plain_month_day::<V> as *const (),
            0,
        ),
        (
            "toPlainYearMonth",
            oxide_builtins_temporal::temporal::plain_date_to_plain_year_month::<V> as *const (),
            0,
        ),
        (
            "toZonedDateTime",
            oxide_builtins_temporal::temporal::plain_date_to_zoned_datetime::<V> as *const (),
            1,
        ),
        ("round", oxide_builtins_temporal::temporal::plain_date_round::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::proto_method(
            name,
            BuiltinCtorSlot::TemporalPlainDateConstructor,
            nargs,
            fn_ptr,
        ));
    }
    specs.push(BuiltinSpec::symbol_data_prop(
        "Temporal.PlainDate",
        BuiltinCtorSlot::TemporalPlainDateConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
    ));
    // Temporal.PlainTime：构造器（native 6 参、length 0）、2 个静态方法、
    // 6 个访问器、11 个原型方法与 @@toStringTag。
    specs.push(BuiltinSpec::global_constructor(
        "PlainTime",
        BuiltinCtorSlot::TemporalPlainTimeConstructor,
        0,
        6,
        oxide_builtins_temporal::temporal::plain_time_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("from", oxide_builtins_temporal::temporal::plain_time_from::<V> as *const (), 1),
        ("compare", oxide_builtins_temporal::temporal::plain_time_compare::<V> as *const (), 2),
    ] {
        specs.push(BuiltinSpec::ctor_method(
            name,
            BuiltinCtorSlot::TemporalPlainTimeConstructor,
            nargs,
            fn_ptr,
        ));
    }
    for (name, getter) in [
        ("hour", oxide_builtins_temporal::temporal::plain_time_hour::<V> as *const ()),
        ("minute", oxide_builtins_temporal::temporal::plain_time_minute::<V> as *const ()),
        ("second", oxide_builtins_temporal::temporal::plain_time_second::<V> as *const ()),
        ("millisecond", oxide_builtins_temporal::temporal::plain_time_millisecond::<V> as *const ()),
        ("microsecond", oxide_builtins_temporal::temporal::plain_time_microsecond::<V> as *const ()),
        ("nanosecond", oxide_builtins_temporal::temporal::plain_time_nanosecond::<V> as *const ()),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(
            name,
            BuiltinCtorSlot::TemporalPlainTimeConstructor,
            getter,
        ));
    }
    for (name, fn_ptr, nargs) in [
        ("toString", oxide_builtins_temporal::temporal::plain_time_to_string::<V> as *const (), 0),
        ("toJSON", oxide_builtins_temporal::temporal::plain_time_to_json::<V> as *const (), 0),
        (
            "toLocaleString",
            oxide_builtins_temporal::temporal::plain_time_to_locale_string::<V> as *const (),
            0,
        ),
        ("valueOf", oxide_builtins_temporal::temporal::plain_time_value_of::<V> as *const (), 0),
        ("equals", oxide_builtins_temporal::temporal::plain_time_equals::<V> as *const (), 1),
        ("until", oxide_builtins_temporal::temporal::plain_time_until::<V> as *const (), 1),
        ("since", oxide_builtins_temporal::temporal::plain_time_since::<V> as *const (), 1),
        ("add", oxide_builtins_temporal::temporal::plain_time_add::<V> as *const (), 1),
        ("subtract", oxide_builtins_temporal::temporal::plain_time_subtract::<V> as *const (), 1),
        ("round", oxide_builtins_temporal::temporal::plain_time_round::<V> as *const (), 1),
        ("with", oxide_builtins_temporal::temporal::plain_time_with::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::proto_method(
            name,
            BuiltinCtorSlot::TemporalPlainTimeConstructor,
            nargs,
            fn_ptr,
        ));
    }
    specs.push(BuiltinSpec::symbol_data_prop(
        "Temporal.PlainTime",
        BuiltinCtorSlot::TemporalPlainTimeConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
    ));
    // Temporal.PlainDateTime：构造器（length 3）、2 个静态方法、23 个访问器、
    // 15 个原型方法与 @@toStringTag。
    specs.push(BuiltinSpec::global_constructor(
        "PlainDateTime",
        BuiltinCtorSlot::TemporalPlainDateTimeConstructor,
        3,
        3,
        oxide_builtins_temporal::temporal::plain_date_time_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("from", oxide_builtins_temporal::temporal::plain_date_time_from::<V> as *const (), 1),
        ("compare", oxide_builtins_temporal::temporal::plain_date_time_compare::<V> as *const (), 2),
    ] {
        specs.push(BuiltinSpec::ctor_method(
            name,
            BuiltinCtorSlot::TemporalPlainDateTimeConstructor,
            nargs,
            fn_ptr,
        ));
    }
    for (name, getter) in [
        ("year", oxide_builtins_temporal::temporal::plain_date_time_year::<V> as *const ()),
        ("month", oxide_builtins_temporal::temporal::plain_date_time_month::<V> as *const ()),
        ("day", oxide_builtins_temporal::temporal::plain_date_time_day::<V> as *const ()),
        (
            "dayOfWeek",
            oxide_builtins_temporal::temporal::plain_date_time_day_of_week::<V> as *const (),
        ),
        (
            "dayOfYear",
            oxide_builtins_temporal::temporal::plain_date_time_day_of_year::<V> as *const (),
        ),
        (
            "daysInMonth",
            oxide_builtins_temporal::temporal::plain_date_time_days_in_month::<V> as *const (),
        ),
        (
            "daysInWeek",
            oxide_builtins_temporal::temporal::plain_date_time_days_in_week::<V> as *const (),
        ),
        (
            "daysInYear",
            oxide_builtins_temporal::temporal::plain_date_time_days_in_year::<V> as *const (),
        ),
        (
            "monthsInYear",
            oxide_builtins_temporal::temporal::plain_date_time_months_in_year::<V> as *const (),
        ),
        (
            "inLeapYear",
            oxide_builtins_temporal::temporal::plain_date_time_in_leap_year::<V> as *const (),
        ),
        (
            "weekOfYear",
            oxide_builtins_temporal::temporal::plain_date_time_week_of_year::<V> as *const (),
        ),
        (
            "yearOfWeek",
            oxide_builtins_temporal::temporal::plain_date_time_year_of_week::<V> as *const (),
        ),
        (
            "monthCode",
            oxide_builtins_temporal::temporal::plain_date_time_month_code::<V> as *const (),
        ),
        ("era", oxide_builtins_temporal::temporal::plain_date_time_era::<V> as *const ()),
        ("eraYear", oxide_builtins_temporal::temporal::plain_date_time_era_year::<V> as *const ()),
        ("hour", oxide_builtins_temporal::temporal::plain_date_time_hour::<V> as *const ()),
        ("minute", oxide_builtins_temporal::temporal::plain_date_time_minute::<V> as *const ()),
        ("second", oxide_builtins_temporal::temporal::plain_date_time_second::<V> as *const ()),
        (
            "millisecond",
            oxide_builtins_temporal::temporal::plain_date_time_millisecond::<V> as *const (),
        ),
        (
            "microsecond",
            oxide_builtins_temporal::temporal::plain_date_time_microsecond::<V> as *const (),
        ),
        (
            "nanosecond",
            oxide_builtins_temporal::temporal::plain_date_time_nanosecond::<V> as *const (),
        ),
        (
            "calendarId",
            oxide_builtins_temporal::temporal::plain_date_time_calendar_id::<V> as *const (),
        ),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(
            name,
            BuiltinCtorSlot::TemporalPlainDateTimeConstructor,
            getter,
        ));
    }
    for (name, fn_ptr, nargs) in [
        (
            "toPlainDate",
            oxide_builtins_temporal::temporal::plain_date_time_to_plain_date::<V> as *const (),
            0,
        ),
        (
            "toPlainTime",
            oxide_builtins_temporal::temporal::plain_date_time_to_plain_time::<V> as *const (),
            0,
        ),
        (
            "toZonedDateTime",
            oxide_builtins_temporal::temporal::plain_date_time_to_zoned_datetime::<V> as *const (),
            1,
        ),
        (
            "valueOf",
            oxide_builtins_temporal::temporal::plain_date_time_value_of::<V> as *const (),
            0,
        ),
        (
            "toString",
            oxide_builtins_temporal::temporal::plain_date_time_to_string::<V> as *const (),
            0,
        ),
        ("toJSON", oxide_builtins_temporal::temporal::plain_date_time_to_json::<V> as *const (), 0),
        ("add", oxide_builtins_temporal::temporal::plain_date_time_add::<V> as *const (), 1),
        (
            "subtract",
            oxide_builtins_temporal::temporal::plain_date_time_subtract::<V> as *const (),
            1,
        ),
        ("until", oxide_builtins_temporal::temporal::plain_date_time_until::<V> as *const (), 1),
        ("since", oxide_builtins_temporal::temporal::plain_date_time_since::<V> as *const (), 1),
        ("equals", oxide_builtins_temporal::temporal::plain_date_time_equals::<V> as *const (), 1),
        ("with", oxide_builtins_temporal::temporal::plain_date_time_with::<V> as *const (), 1),
        (
            "withCalendar",
            oxide_builtins_temporal::temporal::plain_date_time_with_calendar::<V> as *const (),
            1,
        ),
        (
            "withPlainTime",
            oxide_builtins_temporal::temporal::plain_date_time_with_plain_time::<V> as *const (),
            0,
        ),
        ("round", oxide_builtins_temporal::temporal::plain_date_time_round::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::proto_method(
            name,
            BuiltinCtorSlot::TemporalPlainDateTimeConstructor,
            nargs,
            fn_ptr,
        ));
    }
    specs.push(BuiltinSpec::symbol_data_prop(
        "Temporal.PlainDateTime",
        BuiltinCtorSlot::TemporalPlainDateTimeConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
    ));
    // Temporal.Duration：构造器（native 10 参、length 0）、2 个静态方法、
    // 12 个访问器、12 个原型方法与 @@toStringTag。
    specs.push(BuiltinSpec::global_constructor(
        "Duration",
        BuiltinCtorSlot::TemporalDurationConstructor,
        0,
        10,
        oxide_builtins_temporal::temporal::duration_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("from", oxide_builtins_temporal::temporal::duration_from::<V> as *const (), 1),
        ("compare", oxide_builtins_temporal::temporal::duration_compare::<V> as *const (), 2),
    ] {
        specs.push(BuiltinSpec::ctor_method(
            name,
            BuiltinCtorSlot::TemporalDurationConstructor,
            nargs,
            fn_ptr,
        ));
    }
    for (name, getter) in [
        ("years", oxide_builtins_temporal::temporal::duration_years::<V> as *const ()),
        ("months", oxide_builtins_temporal::temporal::duration_months::<V> as *const ()),
        ("weeks", oxide_builtins_temporal::temporal::duration_weeks::<V> as *const ()),
        ("days", oxide_builtins_temporal::temporal::duration_days::<V> as *const ()),
        ("hours", oxide_builtins_temporal::temporal::duration_hours::<V> as *const ()),
        ("minutes", oxide_builtins_temporal::temporal::duration_minutes::<V> as *const ()),
        ("seconds", oxide_builtins_temporal::temporal::duration_seconds::<V> as *const ()),
        ("milliseconds", oxide_builtins_temporal::temporal::duration_milliseconds::<V> as *const ()),
        ("microseconds", oxide_builtins_temporal::temporal::duration_microseconds::<V> as *const ()),
        ("nanoseconds", oxide_builtins_temporal::temporal::duration_nanoseconds::<V> as *const ()),
        ("sign", oxide_builtins_temporal::temporal::duration_sign::<V> as *const ()),
        ("blank", oxide_builtins_temporal::temporal::duration_blank::<V> as *const ()),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(
            name,
            BuiltinCtorSlot::TemporalDurationConstructor,
            getter,
        ));
    }
    for (name, fn_ptr, nargs) in [
        ("abs", oxide_builtins_temporal::temporal::duration_abs::<V> as *const (), 0),
        ("negated", oxide_builtins_temporal::temporal::duration_negated::<V> as *const (), 0),
        ("add", oxide_builtins_temporal::temporal::duration_add::<V> as *const (), 1),
        ("subtract", oxide_builtins_temporal::temporal::duration_subtract::<V> as *const (), 1),
        ("equals", oxide_builtins_temporal::temporal::duration_equals::<V> as *const (), 1),
        ("round", oxide_builtins_temporal::temporal::duration_round::<V> as *const (), 1),
        ("with", oxide_builtins_temporal::temporal::duration_with::<V> as *const (), 1),
        ("total", oxide_builtins_temporal::temporal::duration_total::<V> as *const (), 1),
        ("toString", oxide_builtins_temporal::temporal::duration_to_string::<V> as *const (), 0),
        ("toJSON", oxide_builtins_temporal::temporal::duration_to_json::<V> as *const (), 0),
        (
            "toLocaleString",
            oxide_builtins_temporal::temporal::duration_to_locale_string::<V> as *const (),
            0,
        ),
        ("valueOf", oxide_builtins_temporal::temporal::duration_value_of::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(
            name,
            BuiltinCtorSlot::TemporalDurationConstructor,
            nargs,
            fn_ptr,
        ));
    }
    specs.push(BuiltinSpec::symbol_data_prop(
        "Temporal.Duration",
        BuiltinCtorSlot::TemporalDurationConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
    ));
    // Temporal.PlainMonthDay：构造器（length 2）、from、3 个访问器、
    // 10 个原型方法与 @@toStringTag。
    specs.push(BuiltinSpec::global_constructor(
        "PlainMonthDay",
        BuiltinCtorSlot::TemporalPlainMonthDayConstructor,
        2,
        2,
        oxide_builtins_temporal::temporal::plain_month_day_constructor::<V> as *const (),
    ));
    specs.push(BuiltinSpec::ctor_method(
        "from",
        BuiltinCtorSlot::TemporalPlainMonthDayConstructor,
        1,
        oxide_builtins_temporal::temporal::plain_month_day_from::<V> as *const (),
    ));
    for (name, getter) in [
        ("day", oxide_builtins_temporal::temporal::plain_month_day_day::<V> as *const ()),
        (
            "monthCode",
            oxide_builtins_temporal::temporal::plain_month_day_month_code::<V> as *const (),
        ),
        (
            "calendarId",
            oxide_builtins_temporal::temporal::plain_month_day_calendar_id::<V> as *const (),
        ),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(
            name,
            BuiltinCtorSlot::TemporalPlainMonthDayConstructor,
            getter,
        ));
    }
    for (name, fn_ptr, nargs) in [
        (
            "toString",
            oxide_builtins_temporal::temporal::plain_month_day_to_string::<V> as *const (),
            0,
        ),
        ("toJSON", oxide_builtins_temporal::temporal::plain_month_day_to_json::<V> as *const (), 0),
        (
            "toLocaleString",
            oxide_builtins_temporal::temporal::plain_month_day_to_locale_string::<V> as *const (),
            0,
        ),
        (
            "valueOf",
            oxide_builtins_temporal::temporal::plain_month_day_value_of::<V> as *const (),
            0,
        ),
        ("equals", oxide_builtins_temporal::temporal::plain_month_day_equals::<V> as *const (), 1),
        ("with", oxide_builtins_temporal::temporal::plain_month_day_with::<V> as *const (), 1),
        (
            "toPlainDate",
            oxide_builtins_temporal::temporal::plain_month_day_to_plain_date::<V> as *const (),
            1,
        ),
        ("add", oxide_builtins_temporal::temporal::plain_month_day_add::<V> as *const (), 1),
        (
            "subtract",
            oxide_builtins_temporal::temporal::plain_month_day_subtract::<V> as *const (),
            1,
        ),
        ("round", oxide_builtins_temporal::temporal::plain_month_day_round::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::proto_method(
            name,
            BuiltinCtorSlot::TemporalPlainMonthDayConstructor,
            nargs,
            fn_ptr,
        ));
    }
    specs.push(BuiltinSpec::symbol_data_prop(
        "Temporal.PlainMonthDay",
        BuiltinCtorSlot::TemporalPlainMonthDayConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
    ));
    // Temporal.PlainYearMonth：构造器（length 2）、2 个静态方法、10 个访问器、
    // 12 个原型方法与 @@toStringTag。
    specs.push(BuiltinSpec::global_constructor(
        "PlainYearMonth",
        BuiltinCtorSlot::TemporalPlainYearMonthConstructor,
        2,
        2,
        oxide_builtins_temporal::temporal::plain_year_month_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        ("from", oxide_builtins_temporal::temporal::plain_year_month_from::<V> as *const (), 1),
        (
            "compare",
            oxide_builtins_temporal::temporal::plain_year_month_compare::<V> as *const (),
            2,
        ),
    ] {
        specs.push(BuiltinSpec::ctor_method(
            name,
            BuiltinCtorSlot::TemporalPlainYearMonthConstructor,
            nargs,
            fn_ptr,
        ));
    }
    for (name, getter) in [
        ("year", oxide_builtins_temporal::temporal::plain_year_month_year::<V> as *const ()),
        ("month", oxide_builtins_temporal::temporal::plain_year_month_month::<V> as *const ()),
        (
            "monthCode",
            oxide_builtins_temporal::temporal::plain_year_month_month_code::<V> as *const (),
        ),
        (
            "calendarId",
            oxide_builtins_temporal::temporal::plain_year_month_calendar_id::<V> as *const (),
        ),
        (
            "daysInMonth",
            oxide_builtins_temporal::temporal::plain_year_month_days_in_month::<V> as *const (),
        ),
        (
            "daysInYear",
            oxide_builtins_temporal::temporal::plain_year_month_days_in_year::<V> as *const (),
        ),
        (
            "monthsInYear",
            oxide_builtins_temporal::temporal::plain_year_month_months_in_year::<V> as *const (),
        ),
        (
            "inLeapYear",
            oxide_builtins_temporal::temporal::plain_year_month_in_leap_year::<V> as *const (),
        ),
        ("era", oxide_builtins_temporal::temporal::plain_year_month_era::<V> as *const ()),
        ("eraYear", oxide_builtins_temporal::temporal::plain_year_month_era_year::<V> as *const ()),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(
            name,
            BuiltinCtorSlot::TemporalPlainYearMonthConstructor,
            getter,
        ));
    }
    for (name, fn_ptr, nargs) in [
        (
            "toString",
            oxide_builtins_temporal::temporal::plain_year_month_to_string::<V> as *const (),
            0,
        ),
        ("toJSON", oxide_builtins_temporal::temporal::plain_year_month_to_json::<V> as *const (), 0),
        (
            "toLocaleString",
            oxide_builtins_temporal::temporal::plain_year_month_to_locale_string::<V> as *const (),
            0,
        ),
        (
            "valueOf",
            oxide_builtins_temporal::temporal::plain_year_month_value_of::<V> as *const (),
            0,
        ),
        ("equals", oxide_builtins_temporal::temporal::plain_year_month_equals::<V> as *const (), 1),
        ("add", oxide_builtins_temporal::temporal::plain_year_month_add::<V> as *const (), 1),
        (
            "subtract",
            oxide_builtins_temporal::temporal::plain_year_month_subtract::<V> as *const (),
            1,
        ),
        ("with", oxide_builtins_temporal::temporal::plain_year_month_with::<V> as *const (), 1),
        (
            "toPlainDate",
            oxide_builtins_temporal::temporal::plain_year_month_to_plain_date::<V> as *const (),
            1,
        ),
        ("until", oxide_builtins_temporal::temporal::plain_year_month_until::<V> as *const (), 1),
        ("since", oxide_builtins_temporal::temporal::plain_year_month_since::<V> as *const (), 1),
        ("round", oxide_builtins_temporal::temporal::plain_year_month_round::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::proto_method(
            name,
            BuiltinCtorSlot::TemporalPlainYearMonthConstructor,
            nargs,
            fn_ptr,
        ));
    }
    specs.push(BuiltinSpec::symbol_data_prop(
        "Temporal.PlainYearMonth",
        BuiltinCtorSlot::TemporalPlainYearMonthConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
    ));
    // Temporal 命名空间：成员槽（表序即安装顺序）、@@toStringTag 与 global 槽。
    specs.push(BuiltinSpec::namespace_member("Now", BuiltinCtorSlot::TemporalNowObject));
    specs.push(BuiltinSpec::namespace_member("Instant", BuiltinCtorSlot::TemporalInstantConstructor));
    specs.push(BuiltinSpec::namespace_member("PlainDate", BuiltinCtorSlot::TemporalPlainDateConstructor));
    specs.push(BuiltinSpec::namespace_member("PlainTime", BuiltinCtorSlot::TemporalPlainTimeConstructor));
    specs.push(BuiltinSpec::namespace_member(
        "PlainDateTime",
        BuiltinCtorSlot::TemporalPlainDateTimeConstructor,
    ));
    specs.push(BuiltinSpec::namespace_member("Duration", BuiltinCtorSlot::TemporalDurationConstructor));
    specs.push(BuiltinSpec::namespace_member(
        "ZonedDateTime",
        BuiltinCtorSlot::TemporalZonedDateTimeConstructor,
    ));
    specs.push(BuiltinSpec::namespace_member(
        "PlainMonthDay",
        BuiltinCtorSlot::TemporalPlainMonthDayConstructor,
    ));
    specs.push(BuiltinSpec::namespace_member(
        "PlainYearMonth",
        BuiltinCtorSlot::TemporalPlainYearMonthConstructor,
    ));
    specs.push(BuiltinSpec::symbol_data_prop(
        "Temporal",
        BuiltinCtorSlot::TemporalObject,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
    ));
    specs.push(BuiltinSpec::global_value("Temporal", BuiltinCtorSlot::TemporalObject));
    // Intl 命名空间：global 槽、2 个静态方法与 @@toStringTag。
    specs.push(BuiltinSpec::global_value("Intl", BuiltinCtorSlot::IntlObject));
    for (name, fn_ptr, nargs) in [
        (
            "getCanonicalLocales",
            oxide_builtins_intl::intl::get_canonical_locales::<V> as *const (),
            1,
        ),
        ("supportedValuesOf", oxide_builtins_intl::intl::supported_values_of::<V> as *const (), 1),
    ] {
        specs.push(BuiltinSpec::ctor_method(name, BuiltinCtorSlot::IntlObject, nargs, fn_ptr));
    }
    specs.push(BuiltinSpec::symbol_data_prop(
        "Intl",
        BuiltinCtorSlot::IntlObject,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
    ));
    // 十组 Intl 构造器/原型对：构造器（length 为表内值、native 0 参）、
    // supportedLocalesOf、原型 @@toStringTag 与命名空间成员槽。
    for (name, ctor_slot, ctor_fn, length, tag) in [
        (
            "NumberFormat",
            BuiltinCtorSlot::IntlNumberFormatConstructor,
            oxide_builtins_intl::intl::number_format_constructor::<V> as *const (),
            0,
            "Intl.NumberFormat",
        ),
        (
            "DateTimeFormat",
            BuiltinCtorSlot::IntlDateTimeFormatConstructor,
            oxide_builtins_intl::intl::date_time_format_constructor::<V> as *const (),
            0,
            "Intl.DateTimeFormat",
        ),
        (
            "Collator",
            BuiltinCtorSlot::IntlCollatorConstructor,
            oxide_builtins_intl::intl::collator_constructor::<V> as *const (),
            0,
            "Intl.Collator",
        ),
        (
            "PluralRules",
            BuiltinCtorSlot::IntlPluralRulesConstructor,
            oxide_builtins_intl::intl::plural_rules_constructor::<V> as *const (),
            0,
            "Intl.PluralRules",
        ),
        (
            "ListFormat",
            BuiltinCtorSlot::IntlListFormatConstructor,
            oxide_builtins_intl::intl::list_format_constructor::<V> as *const (),
            0,
            "Intl.ListFormat",
        ),
        (
            "RelativeTimeFormat",
            BuiltinCtorSlot::IntlRelativeTimeFormatConstructor,
            oxide_builtins_intl::intl::relative_time_format_constructor::<V> as *const (),
            0,
            "Intl.RelativeTimeFormat",
        ),
        (
            "DisplayNames",
            BuiltinCtorSlot::IntlDisplayNamesConstructor,
            oxide_builtins_intl::intl::display_names_constructor::<V> as *const (),
            2,
            "Intl.DisplayNames",
        ),
        (
            "Segmenter",
            BuiltinCtorSlot::IntlSegmenterConstructor,
            oxide_builtins_intl::intl::segmenter_constructor::<V> as *const (),
            0,
            "Intl.Segmenter",
        ),
        (
            "Locale",
            BuiltinCtorSlot::IntlLocaleConstructor,
            oxide_builtins_intl::intl::locale_constructor::<V> as *const (),
            1,
            "Intl.Locale",
        ),
        (
            "DurationFormat",
            BuiltinCtorSlot::IntlDurationFormatConstructor,
            oxide_builtins_intl::intl::duration_format_constructor::<V> as *const (),
            0,
            "Intl.DurationFormat",
        ),
    ] {
        specs.push(BuiltinSpec::global_constructor(name, ctor_slot, length, 0, ctor_fn));
        specs.push(BuiltinSpec::ctor_method(
            "supportedLocalesOf",
            ctor_slot,
            1,
            oxide_builtins_intl::intl::supported_locales_of::<V> as *const (),
        ));
        specs.push(BuiltinSpec::symbol_data_prop(
            tag,
            ctor_slot,
            oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
        ));
        specs.push(BuiltinSpec::namespace_member(name, ctor_slot));
    }
    // Intl.NumberFormat 原型：format 为 getter（返回绑定函数），其余为方法。
    specs.push(BuiltinSpec::proto_accessor_getter(
        "format",
        BuiltinCtorSlot::IntlNumberFormatConstructor,
        oxide_builtins_intl::intl::number_format_format_getter::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        (
            "formatToParts",
            oxide_builtins_intl::intl::number_format_format_to_parts::<V> as *const (),
            1,
        ),
        (
            "resolvedOptions",
            oxide_builtins_intl::intl::number_format_resolved_options::<V> as *const (),
            0,
        ),
    ] {
        specs.push(BuiltinSpec::proto_method(
            name,
            BuiltinCtorSlot::IntlNumberFormatConstructor,
            nargs,
            fn_ptr,
        ));
    }
    for (name, fn_ptr, nargs) in [
        ("select", oxide_builtins_intl::intl::plural_rules_select::<V> as *const (), 1),
        ("selectRange", oxide_builtins_intl::intl::plural_rules_select_range::<V> as *const (), 2),
        (
            "resolvedOptions",
            oxide_builtins_intl::intl::plural_rules_resolved_options::<V> as *const (),
            0,
        ),
    ] {
        specs.push(BuiltinSpec::proto_method(
            name,
            BuiltinCtorSlot::IntlPluralRulesConstructor,
            nargs,
            fn_ptr,
        ));
    }
    // Intl.DateTimeFormat 原型：format 为 getter（返回绑定函数），其余为方法。
    specs.push(BuiltinSpec::proto_accessor_getter(
        "format",
        BuiltinCtorSlot::IntlDateTimeFormatConstructor,
        oxide_builtins_intl::intl::date_time_format_format_getter::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        (
            "formatRange",
            oxide_builtins_intl::intl::date_time_format_format_range::<V> as *const (),
            2,
        ),
        (
            "formatRangeToParts",
            oxide_builtins_intl::intl::date_time_format_format_range_to_parts::<V> as *const (),
            2,
        ),
        (
            "formatToParts",
            oxide_builtins_intl::intl::date_time_format_format_to_parts::<V> as *const (),
            1,
        ),
        (
            "resolvedOptions",
            oxide_builtins_intl::intl::date_time_format_resolved_options::<V> as *const (),
            0,
        ),
    ] {
        specs.push(BuiltinSpec::proto_method(
            name,
            BuiltinCtorSlot::IntlDateTimeFormatConstructor,
            nargs,
            fn_ptr,
        ));
    }
    // Intl.Collator 原型：compare 为 getter（返回绑定函数），其余为方法。
    specs.push(BuiltinSpec::proto_accessor_getter(
        "compare",
        BuiltinCtorSlot::IntlCollatorConstructor,
        oxide_builtins_intl::intl::collator_compare_getter::<V> as *const (),
    ));
    specs.push(BuiltinSpec::proto_method(
        "resolvedOptions",
        BuiltinCtorSlot::IntlCollatorConstructor,
        0,
        oxide_builtins_intl::intl::collator_resolved_options::<V> as *const (),
    ));
    // Event 族四组构造器（global 槽与构造器面 length 2，native 形参 2）。
    for (name, ctor_slot, ctor_fn) in [
        (
            "Event",
            BuiltinCtorSlot::EventConstructor,
            oxide_builtins_host::event::event_constructor::<V> as *const (),
        ),
        (
            "MessageEvent",
            BuiltinCtorSlot::MessageEventConstructor,
            oxide_builtins_host::event::message_event_constructor::<V> as *const (),
        ),
        (
            "ErrorEvent",
            BuiltinCtorSlot::ErrorEventConstructor,
            oxide_builtins_host::event::error_event_constructor::<V> as *const (),
        ),
        (
            "CustomEvent",
            BuiltinCtorSlot::CustomEventConstructor,
            oxide_builtins_host::event::custom_event_constructor::<V> as *const (),
        ),
    ] {
        specs.push(BuiltinSpec::global_constructor(name, ctor_slot, 2, 2, ctor_fn));
    }
    // Event.prototype 方法与 getter（表序即安装顺序）。
    for (name, fn_ptr, nargs) in [
        ("preventDefault", oxide_builtins_host::event::event_prevent_default::<V> as *const (), 0),
        ("stopPropagation", oxide_builtins_host::event::event_stop_propagation::<V> as *const (), 0),
        (
            "stopImmediatePropagation",
            oxide_builtins_host::event::event_stop_immediate_propagation::<V> as *const (),
            0,
        ),
        ("composedPath", oxide_builtins_host::event::event_composed_path::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::EventConstructor, nargs, fn_ptr));
    }
    for (name, fn_ptr) in [
        ("type", oxide_builtins_host::event::event_type_getter::<V> as *const ()),
        ("target", oxide_builtins_host::event::event_target_getter::<V> as *const ()),
        ("currentTarget", oxide_builtins_host::event::event_current_target_getter::<V> as *const ()),
        ("eventPhase", oxide_builtins_host::event::event_phase_getter::<V> as *const ()),
        ("isTrusted", oxide_builtins_host::event::event_is_trusted_getter::<V> as *const ()),
        ("bubbles", oxide_builtins_host::event::event_bubbles_getter::<V> as *const ()),
        ("cancelable", oxide_builtins_host::event::event_cancelable_getter::<V> as *const ()),
        (
            "defaultPrevented",
            oxide_builtins_host::event::event_default_prevented_getter::<V> as *const (),
        ),
        ("composed", oxide_builtins_host::event::event_composed_getter::<V> as *const ()),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(name, BuiltinCtorSlot::EventConstructor, fn_ptr));
    }
    // MessageEvent.prototype getter。
    for (name, fn_ptr) in [
        ("data", oxide_builtins_host::event::message_event_data_getter::<V> as *const ()),
        ("origin", oxide_builtins_host::event::message_event_origin_getter::<V> as *const ()),
        ("lastEpoch", oxide_builtins_host::event::message_event_last_epoch_getter::<V> as *const ()),
        ("source", oxide_builtins_host::event::message_event_source_getter::<V> as *const ()),
        ("ports", oxide_builtins_host::event::message_event_ports_getter::<V> as *const ()),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(name, BuiltinCtorSlot::MessageEventConstructor, fn_ptr));
    }
    // ErrorEvent.prototype getter。
    for (name, fn_ptr) in [
        ("message", oxide_builtins_host::event::error_event_message_getter::<V> as *const ()),
        ("filename", oxide_builtins_host::event::error_event_filename_getter::<V> as *const ()),
        ("lineno", oxide_builtins_host::event::error_event_lineno_getter::<V> as *const ()),
        ("colno", oxide_builtins_host::event::error_event_colno_getter::<V> as *const ()),
        ("error", oxide_builtins_host::event::error_event_error_getter::<V> as *const ()),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(name, BuiltinCtorSlot::ErrorEventConstructor, fn_ptr));
    }
    // CustomEvent.prototype getter。
    specs.push(BuiltinSpec::proto_accessor_getter(
        "detail",
        BuiltinCtorSlot::CustomEventConstructor,
        oxide_builtins_host::event::custom_event_detail_getter::<V> as *const (),
    ));
    // EventTarget.prototype 三方法（无构造器，仅原型）。
    for (name, fn_ptr, nargs) in [
        (
            "addEventListener",
            oxide_builtins_host::event_target::event_target_add_event_listener::<V> as *const (),
            3,
        ),
        (
            "removeEventListener",
            oxide_builtins_host::event_target::event_target_remove_event_listener::<V> as *const (),
            3,
        ),
        (
            "dispatchEvent",
            oxide_builtins_host::event_target::event_target_dispatch_event::<V> as *const (),
            1,
        ),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::EventTargetProto, nargs, fn_ptr));
    }
    // MessageChannel 域：构造器、原型方法与 readyState。
    specs.push(BuiltinSpec::global_constructor(
        "MessageChannel",
        BuiltinCtorSlot::MessageChannelConstructor,
        0,
        0,
        oxide_builtins_host::message_channel::message_channel_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        (
            "postMessage",
            oxide_builtins_host::message_channel::message_port_post_message::<V> as *const (),
            2,
        ),
        ("close", oxide_builtins_host::message_channel::message_port_close::<V> as *const (), 0),
        ("start", oxide_builtins_host::message_channel::message_port_start::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::MessageChannelConstructor, nargs, fn_ptr));
    }
    specs.push(BuiltinSpec::proto_accessor_getter(
        "readyState",
        BuiltinCtorSlot::MessageChannelConstructor,
        oxide_builtins_host::message_channel::message_port_ready_state::<V> as *const (),
    ));
    // BroadcastChannel 域：构造器、原型方法与 name/readyState。
    specs.push(BuiltinSpec::global_constructor(
        "BroadcastChannel",
        BuiltinCtorSlot::BroadcastChannelConstructor,
        1,
        1,
        oxide_builtins_host::broadcast_channel::broadcast_channel_constructor::<V> as *const (),
    ));
    for (name, fn_ptr, nargs) in [
        (
            "postMessage",
            oxide_builtins_host::broadcast_channel::broadcast_channel_post_message::<V> as *const (),
            1,
        ),
        (
            "close",
            oxide_builtins_host::broadcast_channel::broadcast_channel_close::<V> as *const (),
            0,
        ),
    ] {
        specs.push(BuiltinSpec::proto_method(
            name,
            BuiltinCtorSlot::BroadcastChannelConstructor,
            nargs,
            fn_ptr,
        ));
    }
    for (name, fn_ptr) in [
        ("name", oxide_builtins_host::broadcast_channel::broadcast_channel_name::<V> as *const ()),
        (
            "readyState",
            oxide_builtins_host::broadcast_channel::broadcast_channel_ready_state::<V> as *const (),
        ),
    ] {
        specs.push(BuiltinSpec::proto_accessor_getter(
            name,
            BuiltinCtorSlot::BroadcastChannelConstructor,
            fn_ptr,
        ));
    }
    // DisposableStack 原型方法、disposed getter 与 @@toStringTag（构造器 Box 自建）。
    for (name, fn_ptr, nargs) in [
        ("use", oxide_builtins_host::disposable_stack::disposable_stack_use::<V> as *const (), 1),
        (
            "adopt",
            oxide_builtins_host::disposable_stack::disposable_stack_adopt::<V> as *const (),
            2,
        ),
        (
            "defer",
            oxide_builtins_host::disposable_stack::disposable_stack_defer::<V> as *const (),
            1,
        ),
        (
            "dispose",
            oxide_builtins_host::disposable_stack::disposable_stack_dispose::<V> as *const (),
            0,
        ),
        ("move", oxide_builtins_host::disposable_stack::disposable_stack_move::<V> as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::DisposableStackProto, nargs, fn_ptr));
    }
    specs.push(BuiltinSpec::proto_accessor_getter(
        "disposed",
        BuiltinCtorSlot::DisposableStackProto,
        oxide_builtins_host::disposable_stack::disposable_stack_disposed_getter::<V> as *const (),
    ));
    specs.push(BuiltinSpec::symbol_data_prop(
        "DisposableStack",
        BuiltinCtorSlot::DisposableStackProto,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
    ));
    BuiltinRegistry::new(specs)
}
