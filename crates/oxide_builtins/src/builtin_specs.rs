//! 内置声明式 spec 汇总：global 普通函数、核心构造器（Object/Function/Error 及
//! 子类型/stub）、各原型与单例对象方法表，按调用方 VM 类型单态化。表序即安装顺序。

use oxide_runtime_api::{BuiltinCtorSlot, BuiltinRegistry, BuiltinSpec, VmHost};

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
        specs.push(BuiltinSpec::global_constructor(name, ctor_slot, nargs, ctor_fn));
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
        crate::stubs::weakref_stub::<V> as *const (),
    ));
    specs.push(BuiltinSpec::global_constructor(
        "FinalizationRegistry",
        BuiltinCtorSlot::FinalizationRegistryStub,
        1,
        crate::stubs::finalization_registry_stub::<V> as *const (),
    ));
    BuiltinRegistry::new(specs)
}
