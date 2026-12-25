//! 内置声明式 spec 汇总：global 普通函数表与 Object 构造器/原型表，按调用方
//! VM 类型单态化。表序即安装顺序。

use oxide_runtime_api::{BuiltinCtorSlot, BuiltinRegistry, BuiltinSpec, VmHost};

/// 建目标 VM 类型的内置 spec 注册表：global 普通函数（含 `__module*` 模块
/// 求值辅助，`__moduleWaitAll` 由 VM 侧注册时追加）与 Object 构造器/原型。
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
    BuiltinRegistry::new(specs)
}
