//! 内置声明式 spec 汇总：global 普通函数、核心构造器（Object/Function/Error 及
//! 子类型/stub）、各原型与单例对象方法表，按调用方 VM 类型单态化。表序即安装顺序。

use oxide_runtime_api::{BuiltinConstValue, BuiltinCtorSlot, BuiltinRegistry, BuiltinSpec, VmHost};

/// 声明式 spec 表行：`BuiltinSpec::ctor(…);` 逐行展开为一次 push，表序即行序。
macro_rules! define_specs {
    ($vec:ident, $( $push:expr );* $(;)? ) => {
        $( $vec.push($push); )*
    };
}

/// 建目标 VM 类型的内置 spec 注册表：global 普通函数（含 `__module*` 模块
/// 求值辅助，`__moduleWaitAll` 由 VM 侧注册时追加）、核心构造器、Object/
/// Function/Error 原型方法与 Reflect/console/stub 表。
pub fn build_builtin_specs<V: VmHost + oxide_builtins_host::host::HostEventTarget>() -> BuiltinRegistry {
    let mut specs: Vec<BuiltinSpec> = Vec::new();
    // global 普通函数：历史两张手写表（脏重建路径 12 个、新建 VM 路径 23 个）
    // 的并集；安装器按名幂等，重复经过不产生双份属性。
    define_specs!(specs,
        BuiltinSpec::global_function("parseInt", 2, crate::number::number_parse_int::<V> as *const ());
        BuiltinSpec::global_function("parseFloat", 1, crate::number::number_parse_float::<V> as *const ());
        BuiltinSpec::global_function("isNaN", 1, oxide_builtins_core::global::global_is_nan::<V> as *const ());
        BuiltinSpec::global_function("isFinite", 1, oxide_builtins_core::global::global_is_finite::<V> as *const ());
        BuiltinSpec::global_function("escape", 1, oxide_builtins_core::global::js_escape::<V> as *const ());
        BuiltinSpec::global_function("unescape", 1, oxide_builtins_core::global::js_unescape::<V> as *const ());
        BuiltinSpec::global_function("encodeURI", 1, oxide_builtins_core::global::encode_uri::<V> as *const ());
        BuiltinSpec::global_function("decodeURI", 1, oxide_builtins_core::global::decode_uri::<V> as *const ());
        BuiltinSpec::global_function("encodeURIComponent", 1, oxide_builtins_core::global::encode_uri_component::<V> as *const ());
        BuiltinSpec::global_function("decodeURIComponent", 1, oxide_builtins_core::global::decode_uri_component::<V> as *const ());
        BuiltinSpec::global_function("structuredClone", 1, oxide_builtins_host::structured_clone::structured_clone_entry::<V> as *const ());
    );
    // `__module*` 模块求值辅助（import 实现；非 JS 标准全局）。
    define_specs!(specs,
        BuiltinSpec::global_function("__moduleObject", 0, oxide_builtins_module::module::module_object::<V> as *const ());
        BuiltinSpec::global_function("__modulePreRegister", 3, oxide_builtins_module::module::module_pre_register::<V> as *const ());
        BuiltinSpec::global_function("__moduleSet", 3, oxide_builtins_module::module::module_set::<V> as *const ());
        BuiltinSpec::global_function("__moduleSetCell", 3, oxide_builtins_module::module::module_set_cell::<V> as *const ());
        BuiltinSpec::global_function("__moduleSetReexport", 5, oxide_builtins_module::module::module_set_reexport::<V> as *const ());
        BuiltinSpec::global_function("__moduleBegin", 2, oxide_builtins_module::module::module_begin::<V> as *const ());
        BuiltinSpec::global_function("__moduleNsByPath", 1, oxide_builtins_module::module::module_ns_by_path::<V> as *const ());
        BuiltinSpec::global_function("__moduleDeclareExports", 1, oxide_builtins_module::module::module_declare_exports::<V> as *const ());
        BuiltinSpec::global_function("__modulePreregPath", 2, oxide_builtins_module::module::module_prereg_path::<V> as *const ());
        BuiltinSpec::global_function("__modulePreregDeclared", 1, oxide_builtins_module::module::module_prereg_declared::<V> as *const ());
        BuiltinSpec::global_function("__moduleResolveExport", 2, oxide_builtins_module::module::module_resolve_export::<V> as *const ());
        BuiltinSpec::global_function("__moduleEnd", 2, oxide_builtins_module::module::module_end::<V> as *const ());
        BuiltinSpec::global_function("__moduleMeta", 1, oxide_builtins_module::module::module_meta::<V> as *const ());
        BuiltinSpec::global_function("__moduleRegSet", 3, oxide_builtins_module::module::module_reg_set::<V> as *const ());
        BuiltinSpec::global_function("__moduleRegSetCell", 3, oxide_builtins_module::module::module_reg_set_cell::<V> as *const ());
        BuiltinSpec::global_function("__moduleRegSetReexport", 5, oxide_builtins_module::module::module_reg_set_reexport::<V> as *const ());
        BuiltinSpec::global_function("__moduleAlias", 3, oxide_builtins_module::module::module_alias::<V> as *const ());
        BuiltinSpec::global_function("__moduleGet", 2, oxide_builtins_module::module::module_get::<V> as *const ());
        BuiltinSpec::global_function("__moduleGetPath", 2, oxide_builtins_module::module::module_get_path::<V> as *const ());
        BuiltinSpec::global_function("__moduleLinkGet", 2, oxide_builtins_module::module::module_link_get::<V> as *const ());
        BuiltinSpec::global_function("__moduleStar", 3, oxide_builtins_module::module::module_star::<V> as *const ());
        BuiltinSpec::global_function("__moduleSeal", 1, oxide_builtins_module::module::module_seal::<V> as *const ());
        BuiltinSpec::global_function("__moduleEval", 1, oxide_builtins_module::module::module_eval::<V> as *const ());
        BuiltinSpec::global_function("__dynamicImport", 4, oxide_builtins_module::module::dynamic_import::<V> as *const ());
        BuiltinSpec::global_function("__moduleDeferObject", 3, oxide_builtins_module::module::module_defer_object::<V> as *const ());
        BuiltinSpec::global_function("__moduleData", 2, oxide_builtins_json::json::module_data::<V> as *const ());
        BuiltinSpec::global_function("__moduleSourceObject", 0, oxide_builtins_module::module::module_source_object::<V> as *const ());
    );
    // Object 核心构造器（global 槽 + 构造器面）。
    specs.push(BuiltinSpec::global_constructor(
        "Object",
        BuiltinCtorSlot::ObjectConstructor,
        1,
        1,
        oxide_builtins_core::object::object_constructor::<V> as *const (),
    ));
    // Object 原型命名方法（描述符非枚举由 bind_method 统一设置）。
    define_specs!(specs,
        BuiltinSpec::object_proto_method("toString", 0, oxide_builtins_core::object::object_proto_to_string::<V> as *const ());
        BuiltinSpec::object_proto_method("valueOf", 0, oxide_builtins_core::object::object_proto_value_of::<V> as *const ());
        BuiltinSpec::object_proto_method("isPrototypeOf", 1, oxide_builtins_core::object::object_proto_is_prototype_of::<V> as *const ());
        BuiltinSpec::object_proto_method("toLocaleString", 0, oxide_builtins_core::object::object_proto_to_locale_string::<V> as *const ());
        BuiltinSpec::object_proto_method("__defineGetter__", 2, oxide_builtins_core::object::object_proto_define_getter::<V> as *const ());
        BuiltinSpec::object_proto_method("__defineSetter__", 2, oxide_builtins_core::object::object_proto_define_setter::<V> as *const ());
        BuiltinSpec::object_proto_method("__lookupGetter__", 1, oxide_builtins_core::object::object_proto_lookup_getter::<V> as *const ());
        BuiltinSpec::object_proto_method("__lookupSetter__", 1, oxide_builtins_core::object::object_proto_lookup_setter::<V> as *const ());
        BuiltinSpec::object_proto_method("toSource", 0, oxide_builtins_module::to_source::to_source_object::<V> as *const ());
    );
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
    // Object.prototype `__proto__` 访问器（getter/setter，表序安装）。
    specs.push(BuiltinSpec::proto_accessor_getset(
        "__proto__",
        BuiltinCtorSlot::ObjectConstructor,
        oxide_builtins_core::object::object_proto_dunder_proto_get::<V> as *const (),
        oxide_builtins_core::object::object_proto_dunder_proto_set::<V> as *const (),
    ));
    // Object 静态方法（kernel ObjectMethods 表按名读指针）。
    define_specs!(specs,
        BuiltinSpec::ctor_method("keys", BuiltinCtorSlot::ObjectConstructor, 1, oxide_builtins_core::object::object_keys::<V> as *const ());
        BuiltinSpec::ctor_method("values", BuiltinCtorSlot::ObjectConstructor, 1, oxide_builtins_core::object::object_values::<V> as *const ());
        BuiltinSpec::ctor_method("entries", BuiltinCtorSlot::ObjectConstructor, 1, oxide_builtins_core::object::object_entries::<V> as *const ());
        BuiltinSpec::ctor_method("create", BuiltinCtorSlot::ObjectConstructor, 2, oxide_builtins_core::object::object_create::<V> as *const ());
        BuiltinSpec::ctor_method("assign", BuiltinCtorSlot::ObjectConstructor, 2, oxide_builtins_core::object::object_assign::<V> as *const ());
        BuiltinSpec::ctor_method("is", BuiltinCtorSlot::ObjectConstructor, 2, oxide_builtins_core::object::object_is::<V> as *const ());
        BuiltinSpec::ctor_method("defineProperty", BuiltinCtorSlot::ObjectConstructor, 3, oxide_builtins_core::object::object_define_property::<V> as *const ());
        BuiltinSpec::ctor_method("defineProperties", BuiltinCtorSlot::ObjectConstructor, 2, oxide_builtins_core::object::object_define_properties::<V> as *const ());
        BuiltinSpec::ctor_method("getOwnPropertyDescriptor", BuiltinCtorSlot::ObjectConstructor, 2, oxide_builtins_core::object::object_get_own_property_descriptor::<V> as *const ());
        BuiltinSpec::ctor_method("getOwnPropertyDescriptors", BuiltinCtorSlot::ObjectConstructor, 1, oxide_builtins_core::object::object_get_own_property_descriptors::<V> as *const ());
        BuiltinSpec::ctor_method("getOwnPropertyNames", BuiltinCtorSlot::ObjectConstructor, 1, oxide_builtins_core::object::object_get_own_property_names::<V> as *const ());
        BuiltinSpec::ctor_method("getOwnPropertySymbols", BuiltinCtorSlot::ObjectConstructor, 1, oxide_builtins_core::object::object_get_own_property_symbols::<V> as *const ());
        BuiltinSpec::ctor_method("freeze", BuiltinCtorSlot::ObjectConstructor, 1, oxide_builtins_core::object::object_freeze::<V> as *const ());
        BuiltinSpec::ctor_method("seal", BuiltinCtorSlot::ObjectConstructor, 1, oxide_builtins_core::object::object_seal::<V> as *const ());
        BuiltinSpec::ctor_method("preventExtensions", BuiltinCtorSlot::ObjectConstructor, 1, oxide_builtins_core::object::object_prevent_extensions::<V> as *const ());
        BuiltinSpec::ctor_method("isFrozen", BuiltinCtorSlot::ObjectConstructor, 1, oxide_builtins_core::object::object_is_frozen::<V> as *const ());
        BuiltinSpec::ctor_method("isSealed", BuiltinCtorSlot::ObjectConstructor, 1, oxide_builtins_core::object::object_is_sealed::<V> as *const ());
        BuiltinSpec::ctor_method("isExtensible", BuiltinCtorSlot::ObjectConstructor, 1, oxide_builtins_core::object::object_is_extensible::<V> as *const ());
        BuiltinSpec::ctor_method("getPrototypeOf", BuiltinCtorSlot::ObjectConstructor, 1, oxide_builtins_core::object::object_get_prototype_of::<V> as *const ());
        BuiltinSpec::ctor_method("setPrototypeOf", BuiltinCtorSlot::ObjectConstructor, 2, oxide_builtins_core::object::object_set_prototype_of::<V> as *const ());
        BuiltinSpec::ctor_method("hasOwn", BuiltinCtorSlot::ObjectConstructor, 2, oxide_builtins_core::object::object_has_own::<V> as *const ());
        BuiltinSpec::ctor_method("fromEntries", BuiltinCtorSlot::ObjectConstructor, 1, oxide_builtins_core::object::object_from_entries::<V> as *const ());
        BuiltinSpec::ctor_method("groupBy", BuiltinCtorSlot::ObjectConstructor, 2, oxide_builtins_core::object::object_group_by::<V> as *const ());
    );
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
    define_specs!(specs,
        BuiltinSpec::function_proto_method("call", 1, oxide_builtins_core::function::function_call::<V> as *const ());
        BuiltinSpec::function_proto_method("apply", 2, oxide_builtins_core::function::function_apply::<V> as *const ());
        BuiltinSpec::function_proto_method("bind", 1, oxide_builtins_core::function::function_bind::<V> as *const ());
        BuiltinSpec::function_proto_method("toString", 0, oxide_builtins_core::function::function_to_string::<V> as *const ());
        BuiltinSpec::function_proto_method("[Symbol.hasInstance]", 1, oxide_builtins_core::function::function_symbol_has_instance::<V> as *const ());
    );
    // Error 核心构造器（global 槽 + 构造器面，length=1）。
    specs.push(BuiltinSpec::global_constructor(
        "Error",
        BuiltinCtorSlot::ErrorConstructor,
        1,
        1,
        oxide_builtins_core::error::error_constructor::<V> as *const (),
    ));
    // Error 子类型构造器（global 槽 + Box 构造器面；SuppressedError 为三参构造器）。
    define_specs!(specs,
        BuiltinSpec::global_constructor("TypeError", BuiltinCtorSlot::TypeErrorConstructor, 1, 1, oxide_builtins_core::error::type_error_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("ReferenceError", BuiltinCtorSlot::ReferenceErrorConstructor, 1, 1, oxide_builtins_core::error::reference_error_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("RangeError", BuiltinCtorSlot::RangeErrorConstructor, 1, 1, oxide_builtins_core::error::range_error_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("SyntaxError", BuiltinCtorSlot::SyntaxErrorConstructor, 1, 1, oxide_builtins_core::error::syntax_error_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("URIError", BuiltinCtorSlot::URIErrorConstructor, 1, 1, oxide_builtins_core::error::uri_error_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("EvalError", BuiltinCtorSlot::EvalErrorConstructor, 1, 1, oxide_builtins_core::error::eval_error_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("SuppressedError", BuiltinCtorSlot::SuppressedErrorConstructor, 3, 3, oxide_builtins_core::error::suppressed_error_constructor::<V> as *const ());
    );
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
    define_specs!(specs,
        BuiltinSpec::reflect_method("apply", 3, oxide_builtins_core::reflect::reflect_apply::<V> as *const ());
        BuiltinSpec::reflect_method("construct", 2, oxide_builtins_core::reflect::reflect_construct::<V> as *const ());
        BuiltinSpec::reflect_method("defineProperty", 3, oxide_builtins_core::reflect::reflect_define_property::<V> as *const ());
        BuiltinSpec::reflect_method("deleteProperty", 2, oxide_builtins_core::reflect::reflect_delete_property::<V> as *const ());
        BuiltinSpec::reflect_method("get", 2, oxide_builtins_core::reflect::reflect_get::<V> as *const ());
        BuiltinSpec::reflect_method("getOwnPropertyDescriptor", 2, oxide_builtins_core::reflect::reflect_get_own_property_descriptor::<V> as *const ());
        BuiltinSpec::reflect_method("getPrototypeOf", 1, oxide_builtins_core::reflect::reflect_get_prototype_of::<V> as *const ());
        BuiltinSpec::reflect_method("has", 2, oxide_builtins_core::reflect::reflect_has::<V> as *const ());
        BuiltinSpec::reflect_method("isExtensible", 1, oxide_builtins_core::reflect::reflect_is_extensible::<V> as *const ());
        BuiltinSpec::reflect_method("ownKeys", 1, oxide_builtins_core::reflect::reflect_own_keys::<V> as *const ());
        BuiltinSpec::reflect_method("preventExtensions", 1, oxide_builtins_core::reflect::reflect_prevent_extensions::<V> as *const ());
        BuiltinSpec::reflect_method("set", 3, oxide_builtins_core::reflect::reflect_set::<V> as *const ());
        BuiltinSpec::reflect_method("setPrototypeOf", 2, oxide_builtins_core::reflect::reflect_set_prototype_of::<V> as *const ());
    );
    // console 方法（console 对象占 BuiltinWorld P 槽，方法表来自这里）。
    define_specs!(specs,
        BuiltinSpec::console_method("log", 1, oxide_builtins_core::console::log::<V> as *const ());
        BuiltinSpec::console_method("warn", 1, oxide_builtins_core::console::warn::<V> as *const ());
        BuiltinSpec::console_method("error", 1, oxide_builtins_core::console::error::<V> as *const ());
        BuiltinSpec::console_method("info", 1, oxide_builtins_core::console::info::<V> as *const ());
        BuiltinSpec::console_method("debug", 1, oxide_builtins_core::console::debug::<V> as *const ());
        BuiltinSpec::console_method("trace", 1, oxide_builtins_core::console::trace::<V> as *const ());
    );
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
    define_specs!(specs,
        BuiltinSpec::proto_method("toString", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_to_string::<V> as *const ());
        BuiltinSpec::proto_method("toSource", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_module::to_source::to_source_string::<V> as *const ());
        BuiltinSpec::proto_method("indexOf", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_index_of::<V> as *const ());
        BuiltinSpec::proto_method("includes", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_includes::<V> as *const ());
        BuiltinSpec::proto_method("charAt", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_char_at::<V> as *const ());
        BuiltinSpec::proto_method("charCodeAt", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_char_code_at::<V> as *const ());
        BuiltinSpec::proto_method("concat", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_concat::<V> as *const ());
        BuiltinSpec::proto_method("slice", BuiltinCtorSlot::StringConstructor, 2, oxide_builtins_string::string::string_slice::<V> as *const ());
        BuiltinSpec::proto_method("substring", BuiltinCtorSlot::StringConstructor, 2, oxide_builtins_string::string::string_substring::<V> as *const ());
        BuiltinSpec::proto_method("toUpperCase", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_to_upper_case::<V> as *const ());
        BuiltinSpec::proto_method("toLowerCase", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_to_lower_case::<V> as *const ());
        BuiltinSpec::proto_method("toLocaleUpperCase", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_to_locale_upper_case::<V> as *const ());
        BuiltinSpec::proto_method("toLocaleLowerCase", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_to_locale_lower_case::<V> as *const ());
        BuiltinSpec::proto_method("localeCompare", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_locale_compare::<V> as *const ());
        BuiltinSpec::proto_method("trim", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_trim::<V> as *const ());
        BuiltinSpec::proto_method("repeat", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_repeat::<V> as *const ());
        BuiltinSpec::proto_method("padStart", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_pad_start::<V> as *const ());
        BuiltinSpec::proto_method("padEnd", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_pad_end::<V> as *const ());
        BuiltinSpec::proto_method("startsWith", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_starts_with::<V> as *const ());
        BuiltinSpec::proto_method("endsWith", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_ends_with::<V> as *const ());
        BuiltinSpec::proto_method("split", BuiltinCtorSlot::StringConstructor, 2, oxide_builtins_string::string::string_split::<V> as *const ());
        BuiltinSpec::proto_method("replace", BuiltinCtorSlot::StringConstructor, 2, oxide_builtins_string::string::string_replace::<V> as *const ());
        BuiltinSpec::proto_method("match", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_match_fn::<V> as *const ());
        BuiltinSpec::proto_method("search", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_search::<V> as *const ());
        BuiltinSpec::proto_method("trimStart", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_trim_start::<V> as *const ());
        BuiltinSpec::proto_method("trimEnd", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_trim_end::<V> as *const ());
        BuiltinSpec::proto_method("codePointAt", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_code_point_at::<V> as *const ());
        BuiltinSpec::proto_method("normalize", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_normalize::<V> as *const ());
        BuiltinSpec::proto_method("matchAll", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_match_all::<V> as *const ());
        BuiltinSpec::proto_method("replaceAll", BuiltinCtorSlot::StringConstructor, 2, oxide_builtins_string::string::string_replace_all::<V> as *const ());
        BuiltinSpec::proto_method("valueOf", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_value_of::<V> as *const ());
        BuiltinSpec::proto_method("substr", BuiltinCtorSlot::StringConstructor, 2, oxide_builtins_string::string::string_substr::<V> as *const ());
        BuiltinSpec::proto_method("at", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_at::<V> as *const ());
        BuiltinSpec::proto_method("lastIndexOf", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_last_index_of::<V> as *const ());
        BuiltinSpec::proto_method("isWellFormed", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_is_well_formed::<V> as *const ());
        BuiltinSpec::proto_method("toWellFormed", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_to_well_formed::<V> as *const ());
        BuiltinSpec::proto_method("anchor", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_anchor::<V> as *const ());
        BuiltinSpec::proto_method("big", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_big::<V> as *const ());
        BuiltinSpec::proto_method("blink", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_blink::<V> as *const ());
        BuiltinSpec::proto_method("bold", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_bold::<V> as *const ());
        BuiltinSpec::proto_method("fixed", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_fixed::<V> as *const ());
        BuiltinSpec::proto_method("fontcolor", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_fontcolor::<V> as *const ());
        BuiltinSpec::proto_method("fontsize", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_fontsize::<V> as *const ());
        BuiltinSpec::proto_method("italics", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_italics::<V> as *const ());
        BuiltinSpec::proto_method("link", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_link::<V> as *const ());
        BuiltinSpec::proto_method("small", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_small::<V> as *const ());
        BuiltinSpec::proto_method("strike", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_strike::<V> as *const ());
        BuiltinSpec::proto_method("sub", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_sub::<V> as *const ());
        BuiltinSpec::proto_method("sup", BuiltinCtorSlot::StringConstructor, 0, oxide_builtins_string::string::string_sup::<V> as *const ());
    );
    // String 构造器静态方法（kernel StringMethods 表按名读指针）。
    define_specs!(specs,
        BuiltinSpec::ctor_method("fromCharCode", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_from_char_code::<V> as *const ());
        BuiltinSpec::ctor_method("fromCodePoint", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_from_code_point::<V> as *const ());
        BuiltinSpec::ctor_method("raw", BuiltinCtorSlot::StringConstructor, 1, oxide_builtins_string::string::string_raw::<V> as *const ());
    );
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
    define_specs!(specs,
        BuiltinSpec::ctor_method("isNaN", BuiltinCtorSlot::NumberConstructor, 1, crate::number::number_is_nan::<V> as *const ());
        BuiltinSpec::ctor_method("isFinite", BuiltinCtorSlot::NumberConstructor, 1, crate::number::number_is_finite::<V> as *const ());
        BuiltinSpec::ctor_method("isInteger", BuiltinCtorSlot::NumberConstructor, 1, crate::number::number_is_integer::<V> as *const ());
        BuiltinSpec::ctor_method("isSafeInteger", BuiltinCtorSlot::NumberConstructor, 1, crate::number::number_is_safe_integer::<V> as *const ());
        BuiltinSpec::ctor_method("parseInt", BuiltinCtorSlot::NumberConstructor, 2, crate::number::number_parse_int::<V> as *const ());
        BuiltinSpec::ctor_method("parseFloat", BuiltinCtorSlot::NumberConstructor, 1, crate::number::number_parse_float::<V> as *const ());
    );
    define_specs!(specs,
        BuiltinSpec::ctor_const("EPSILON", BuiltinCtorSlot::NumberConstructor, BuiltinConstValue::Float(2.220446049250313e-16));
        BuiltinSpec::ctor_const("MAX_SAFE_INTEGER", BuiltinCtorSlot::NumberConstructor, BuiltinConstValue::Float(9007199254740991f64));
        BuiltinSpec::ctor_const("MIN_SAFE_INTEGER", BuiltinCtorSlot::NumberConstructor, BuiltinConstValue::Float(-9007199254740991f64));
        BuiltinSpec::ctor_const("MAX_VALUE", BuiltinCtorSlot::NumberConstructor, BuiltinConstValue::Float(1.7976931348623157e308));
        BuiltinSpec::ctor_const("MIN_VALUE", BuiltinCtorSlot::NumberConstructor, BuiltinConstValue::Float(5e-324));
        BuiltinSpec::ctor_const("NaN", BuiltinCtorSlot::NumberConstructor, BuiltinConstValue::Float(f64::NAN));
        BuiltinSpec::ctor_const("NEGATIVE_INFINITY", BuiltinCtorSlot::NumberConstructor, BuiltinConstValue::Float(f64::NEG_INFINITY));
        BuiltinSpec::ctor_const("POSITIVE_INFINITY", BuiltinCtorSlot::NumberConstructor, BuiltinConstValue::Float(f64::INFINITY));
    );
    define_specs!(specs,
        BuiltinSpec::proto_method("toString", BuiltinCtorSlot::NumberConstructor, 1, crate::number::number_to_string::<V> as *const ());
        BuiltinSpec::proto_method("toFixed", BuiltinCtorSlot::NumberConstructor, 1, crate::number::number_to_fixed::<V> as *const ());
        BuiltinSpec::proto_method("toExponential", BuiltinCtorSlot::NumberConstructor, 1, crate::number::number_to_exponential::<V> as *const ());
        BuiltinSpec::proto_method("toPrecision", BuiltinCtorSlot::NumberConstructor, 1, crate::number::number_to_precision::<V> as *const ());
        BuiltinSpec::proto_method("toLocaleString", BuiltinCtorSlot::NumberConstructor, 0, crate::number::number_to_locale_string::<V> as *const ());
        BuiltinSpec::proto_method("valueOf", BuiltinCtorSlot::NumberConstructor, 0, crate::number::number_value_of::<V> as *const ());
        BuiltinSpec::proto_method("toSource", BuiltinCtorSlot::NumberConstructor, 0, oxide_builtins_module::to_source::to_source_number::<V> as *const ());
    );
    // Math 单例：全局槽、方法与常量。
    specs.push(BuiltinSpec::global_value("Math", BuiltinCtorSlot::MathObject));
    define_specs!(specs,
        BuiltinSpec::ctor_method("abs", BuiltinCtorSlot::MathObject, 1, crate::math::math_abs::<V> as *const ());
        BuiltinSpec::ctor_method("acos", BuiltinCtorSlot::MathObject, 1, crate::math::math_acos::<V> as *const ());
        BuiltinSpec::ctor_method("asin", BuiltinCtorSlot::MathObject, 1, crate::math::math_asin::<V> as *const ());
        BuiltinSpec::ctor_method("atan", BuiltinCtorSlot::MathObject, 1, crate::math::math_atan::<V> as *const ());
        BuiltinSpec::ctor_method("atan2", BuiltinCtorSlot::MathObject, 2, crate::math::math_atan2::<V> as *const ());
        BuiltinSpec::ctor_method("cbrt", BuiltinCtorSlot::MathObject, 1, crate::math::math_cbrt::<V> as *const ());
        BuiltinSpec::ctor_method("ceil", BuiltinCtorSlot::MathObject, 1, crate::math::math_ceil::<V> as *const ());
        BuiltinSpec::ctor_method("cos", BuiltinCtorSlot::MathObject, 1, crate::math::math_cos::<V> as *const ());
        BuiltinSpec::ctor_method("cosh", BuiltinCtorSlot::MathObject, 1, crate::math::math_cosh::<V> as *const ());
        BuiltinSpec::ctor_method("exp", BuiltinCtorSlot::MathObject, 1, crate::math::math_exp::<V> as *const ());
        BuiltinSpec::ctor_method("floor", BuiltinCtorSlot::MathObject, 1, crate::math::math_floor::<V> as *const ());
        BuiltinSpec::ctor_method("hypot", BuiltinCtorSlot::MathObject, 2, crate::math::math_hypot::<V> as *const ());
        BuiltinSpec::ctor_method("imul", BuiltinCtorSlot::MathObject, 2, crate::math::math_imul::<V> as *const ());
        BuiltinSpec::ctor_method("log", BuiltinCtorSlot::MathObject, 1, crate::math::math_log::<V> as *const ());
        BuiltinSpec::ctor_method("log10", BuiltinCtorSlot::MathObject, 1, crate::math::math_log10::<V> as *const ());
        BuiltinSpec::ctor_method("log2", BuiltinCtorSlot::MathObject, 1, crate::math::math_log2::<V> as *const ());
        BuiltinSpec::ctor_method("max", BuiltinCtorSlot::MathObject, 2, crate::math::math_max::<V> as *const ());
        BuiltinSpec::ctor_method("min", BuiltinCtorSlot::MathObject, 2, crate::math::math_min::<V> as *const ());
        BuiltinSpec::ctor_method("pow", BuiltinCtorSlot::MathObject, 2, crate::math::math_pow::<V> as *const ());
        BuiltinSpec::ctor_method("random", BuiltinCtorSlot::MathObject, 0, crate::math::math_random::<V> as *const ());
        BuiltinSpec::ctor_method("round", BuiltinCtorSlot::MathObject, 1, crate::math::math_round::<V> as *const ());
        BuiltinSpec::ctor_method("sign", BuiltinCtorSlot::MathObject, 1, crate::math::math_sign::<V> as *const ());
        BuiltinSpec::ctor_method("sin", BuiltinCtorSlot::MathObject, 1, crate::math::math_sin::<V> as *const ());
        BuiltinSpec::ctor_method("sinh", BuiltinCtorSlot::MathObject, 1, crate::math::math_sinh::<V> as *const ());
        BuiltinSpec::ctor_method("sqrt", BuiltinCtorSlot::MathObject, 1, crate::math::math_sqrt::<V> as *const ());
        BuiltinSpec::ctor_method("tan", BuiltinCtorSlot::MathObject, 1, crate::math::math_tan::<V> as *const ());
        BuiltinSpec::ctor_method("tanh", BuiltinCtorSlot::MathObject, 1, crate::math::math_tanh::<V> as *const ());
        BuiltinSpec::ctor_method("trunc", BuiltinCtorSlot::MathObject, 1, crate::math::math_trunc::<V> as *const ());
        BuiltinSpec::ctor_method("acosh", BuiltinCtorSlot::MathObject, 1, crate::math::math_acosh::<V> as *const ());
        BuiltinSpec::ctor_method("asinh", BuiltinCtorSlot::MathObject, 1, crate::math::math_asinh::<V> as *const ());
        BuiltinSpec::ctor_method("atanh", BuiltinCtorSlot::MathObject, 1, crate::math::math_atanh::<V> as *const ());
        BuiltinSpec::ctor_method("clz32", BuiltinCtorSlot::MathObject, 1, crate::math::math_clz32::<V> as *const ());
        BuiltinSpec::ctor_method("expm1", BuiltinCtorSlot::MathObject, 1, crate::math::math_expm1::<V> as *const ());
        BuiltinSpec::ctor_method("f16round", BuiltinCtorSlot::MathObject, 1, crate::math::math_f16round::<V> as *const ());
        BuiltinSpec::ctor_method("fround", BuiltinCtorSlot::MathObject, 1, crate::math::math_fround::<V> as *const ());
        BuiltinSpec::ctor_method("log1p", BuiltinCtorSlot::MathObject, 1, crate::math::math_log1p::<V> as *const ());
        BuiltinSpec::ctor_method("sumPrecise", BuiltinCtorSlot::MathObject, 1, crate::math::math_sum_precise::<V> as *const ());
    );
    define_specs!(specs,
        BuiltinSpec::ctor_const("PI", BuiltinCtorSlot::MathObject, BuiltinConstValue::Float(std::f64::consts::PI));
        BuiltinSpec::ctor_const("E", BuiltinCtorSlot::MathObject, BuiltinConstValue::Float(std::f64::consts::E));
        BuiltinSpec::ctor_const("LN10", BuiltinCtorSlot::MathObject, BuiltinConstValue::Float(std::f64::consts::LN_10));
        BuiltinSpec::ctor_const("LN2", BuiltinCtorSlot::MathObject, BuiltinConstValue::Float(std::f64::consts::LN_2));
        BuiltinSpec::ctor_const("LOG10E", BuiltinCtorSlot::MathObject, BuiltinConstValue::Float(std::f64::consts::LOG10_E));
        BuiltinSpec::ctor_const("LOG2E", BuiltinCtorSlot::MathObject, BuiltinConstValue::Float(std::f64::consts::LOG2_E));
        BuiltinSpec::ctor_const("SQRT1_2", BuiltinCtorSlot::MathObject, BuiltinConstValue::Float(std::f64::consts::FRAC_1_SQRT_2));
        BuiltinSpec::ctor_const("SQRT2", BuiltinCtorSlot::MathObject, BuiltinConstValue::Float(std::f64::consts::SQRT_2));
    );
    // JSON 单例：全局槽与方法。
    specs.push(BuiltinSpec::global_value("JSON", BuiltinCtorSlot::JsonObject));
    define_specs!(specs,
        BuiltinSpec::ctor_method("parse", BuiltinCtorSlot::JsonObject, 2, oxide_builtins_json::json::json_parse::<V> as *const ());
        BuiltinSpec::ctor_method("stringify", BuiltinCtorSlot::JsonObject, 3, oxide_builtins_json::json::json_stringify::<V> as *const ());
        BuiltinSpec::ctor_method("rawJSON", BuiltinCtorSlot::JsonObject, 1, oxide_builtins_json::json::json_raw_json::<V> as *const ());
        BuiltinSpec::ctor_method("isRawJSON", BuiltinCtorSlot::JsonObject, 1, oxide_builtins_json::json::json_is_raw_json::<V> as *const ());
    );
    // Boolean 构造器与原型方法。
    specs.push(BuiltinSpec::global_constructor(
        "Boolean",
        BuiltinCtorSlot::BooleanConstructor,
        1,
        1,
        crate::boolean::boolean_constructor::<V> as *const (),
    ));
    define_specs!(specs,
        BuiltinSpec::proto_method("valueOf", BuiltinCtorSlot::BooleanConstructor, 0, crate::boolean::boolean_prototype_value_of::<V> as *const ());
        BuiltinSpec::proto_method("toString", BuiltinCtorSlot::BooleanConstructor, 0, crate::boolean::boolean_prototype_to_string::<V> as *const ());
        BuiltinSpec::proto_method("toSource", BuiltinCtorSlot::BooleanConstructor, 0, oxide_builtins_module::to_source::to_source_boolean::<V> as *const ());
    );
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
    define_specs!(specs,
        BuiltinSpec::proto_method("exec", BuiltinCtorSlot::RegExpConstructor, 1, oxide_builtins_string::regexp::regexp_exec::<V> as *const ());
        BuiltinSpec::proto_method("test", BuiltinCtorSlot::RegExpConstructor, 1, oxide_builtins_string::regexp::regexp_test::<V> as *const ());
        BuiltinSpec::proto_method("toString", BuiltinCtorSlot::RegExpConstructor, 0, oxide_builtins_string::regexp::regexp_to_string::<V> as *const ());
        BuiltinSpec::proto_method("compile", BuiltinCtorSlot::RegExpConstructor, 2, oxide_builtins_string::regexp::regexp_compile::<V> as *const ());
        BuiltinSpec::proto_method("toSource", BuiltinCtorSlot::RegExpConstructor, 0, oxide_builtins_module::to_source::to_source_regexp::<V> as *const ());
    );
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
    define_specs!(specs,
        BuiltinSpec::ctor_accessor_getter("lastMatch", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_last_match::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("$&", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_last_match::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("lastParen", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_last_paren::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("$+", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_last_paren::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("leftContext", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_left_context::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("$`", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_left_context::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("rightContext", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_right_context::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("$'", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_right_context::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("index", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_index::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("$1", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_dollar_1::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("$2", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_dollar_2::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("$3", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_dollar_3::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("$4", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_dollar_4::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("$5", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_dollar_5::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("$6", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_dollar_6::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("$7", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_dollar_7::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("$8", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_dollar_8::<V> as *const ());
        BuiltinSpec::ctor_accessor_getter("$9", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_legacy_get_dollar_9::<V> as *const ());
    );
    // 原型只读访问器：source/flags 与 8 个单 flag 访问器（set 恒 undefined）。
    define_specs!(specs,
        BuiltinSpec::proto_accessor_getter("source", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_get_source::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("flags", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_get_flags::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("global", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_get_global::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("ignoreCase", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_get_ignore_case::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("multiline", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_get_multiline::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("dotAll", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_get_dot_all::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("sticky", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_get_sticky::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("unicode", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_get_unicode::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("hasIndices", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_get_has_indices::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("unicodeSets", BuiltinCtorSlot::RegExpConstructor, oxide_builtins_string::regexp::regexp_get_unicode_sets::<V> as *const ());
    );
    define_specs!(specs,
        BuiltinSpec::proto_symbol_method("[Symbol.match]", BuiltinCtorSlot::RegExpConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_MATCH, 1, oxide_builtins_string::regexp::regexp_symbol_match::<V> as *const (),);
        BuiltinSpec::proto_symbol_method("[Symbol.replace]", BuiltinCtorSlot::RegExpConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_REPLACE, 2, oxide_builtins_string::regexp::regexp_symbol_replace::<V> as *const (),);
        BuiltinSpec::proto_symbol_method("[Symbol.search]", BuiltinCtorSlot::RegExpConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_SEARCH, 1, oxide_builtins_string::regexp::regexp_symbol_search::<V> as *const (),);
        BuiltinSpec::proto_symbol_method("[Symbol.split]", BuiltinCtorSlot::RegExpConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_SPLIT, 2, oxide_builtins_string::regexp::regexp_symbol_split::<V> as *const (),);
        BuiltinSpec::proto_symbol_method("[Symbol.matchAll]", BuiltinCtorSlot::RegExpConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_MATCH_ALL, 1, oxide_builtins_string::regexp::regexp_symbol_match_all::<V> as *const (),);
    );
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
    define_specs!(specs,
        BuiltinSpec::ctor_method("for", BuiltinCtorSlot::SymbolConstructor, 1, crate::symbol::symbol_for::<V> as *const ());
        BuiltinSpec::ctor_method("keyFor", BuiltinCtorSlot::SymbolConstructor, 1, crate::symbol::symbol_key_for::<V> as *const ());
    );
    define_specs!(specs,
        BuiltinSpec::proto_method("toString", BuiltinCtorSlot::SymbolConstructor, 0, crate::symbol::symbol_to_string::<V> as *const ());
        BuiltinSpec::proto_method("valueOf", BuiltinCtorSlot::SymbolConstructor, 0, crate::symbol::symbol_value_of::<V> as *const ());
    );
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
    define_specs!(specs,
        BuiltinSpec::ctor_method("asIntN", BuiltinCtorSlot::BigIntConstructor, 2, oxide_runtime_api::bigint::bigint_as_int_n::<V> as *const ());
        BuiltinSpec::ctor_method("asUintN", BuiltinCtorSlot::BigIntConstructor, 2, oxide_runtime_api::bigint::bigint_as_uint_n::<V> as *const ());
    );
    define_specs!(specs,
        BuiltinSpec::proto_method("toString", BuiltinCtorSlot::BigIntConstructor, 0, oxide_runtime_api::bigint::bigint_to_string::<V> as *const ());
        BuiltinSpec::proto_method("toLocaleString", BuiltinCtorSlot::BigIntConstructor, 0, oxide_runtime_api::bigint::bigint_to_locale_string::<V> as *const ());
        BuiltinSpec::proto_method("valueOf", BuiltinCtorSlot::BigIntConstructor, 0, oxide_runtime_api::bigint::bigint_value_of::<V> as *const ());
    );
    // Array 构造器静态方法、原型方法（kernel bind_array_methods 表序）与
    // toString/toSource 补装项；@@iterator 与 values 共享函数对象由 kernel 路径处理。
    specs.push(BuiltinSpec::global_constructor(
        "Array",
        BuiltinCtorSlot::ArrayConstructor,
        1,
        1,
        oxide_builtins_array::array::array_constructor::<V> as *const (),
    ));
    define_specs!(specs,
        BuiltinSpec::ctor_method("isArray", BuiltinCtorSlot::ArrayConstructor, 1, oxide_builtins_array::array::array_is_array::<V> as *const ());
        BuiltinSpec::ctor_method("from", BuiltinCtorSlot::ArrayConstructor, 1, oxide_builtins_array::array::array_from::<V> as *const ());
        BuiltinSpec::ctor_method("of", BuiltinCtorSlot::ArrayConstructor, 0, oxide_builtins_array::array::array_of::<V> as *const ());
    );
    define_specs!(specs,
        BuiltinSpec::array_proto_method("push", 1, oxide_builtins_array::array::array_push::<V> as *const ());
        BuiltinSpec::array_proto_method("pop", 0, oxide_builtins_array::array::array_pop::<V> as *const ());
        BuiltinSpec::array_proto_method("slice", 2, oxide_builtins_array::array::array_slice::<V> as *const ());
        BuiltinSpec::array_proto_method("splice", 2, oxide_builtins_array::array::array_splice::<V> as *const ());
        BuiltinSpec::array_proto_method("concat", 1, oxide_builtins_array::array::array_concat::<V> as *const ());
        BuiltinSpec::array_proto_method("join", 1, oxide_builtins_array::array::array_join::<V> as *const ());
        BuiltinSpec::array_proto_method("indexOf", 1, oxide_builtins_array::array::array_index_of::<V> as *const ());
        BuiltinSpec::array_proto_method("includes", 1, oxide_builtins_array::array::array_includes::<V> as *const ());
        BuiltinSpec::array_proto_method("reverse", 0, oxide_builtins_array::array::array_reverse::<V> as *const ());
        BuiltinSpec::array_proto_method("forEach", 1, oxide_builtins_array::array::array_for_each::<V> as *const ());
        BuiltinSpec::array_proto_method("map", 1, oxide_builtins_array::array::array_map::<V> as *const ());
        BuiltinSpec::array_proto_method("filter", 1, oxide_builtins_array::array::array_filter::<V> as *const ());
        BuiltinSpec::array_proto_method("reduce", 1, oxide_builtins_array::array::array_reduce::<V> as *const ());
        BuiltinSpec::array_proto_method("find", 1, oxide_builtins_array::array::array_find::<V> as *const ());
        BuiltinSpec::array_proto_method("some", 1, oxide_builtins_array::array::array_some::<V> as *const ());
        BuiltinSpec::array_proto_method("every", 1, oxide_builtins_array::array::array_every::<V> as *const ());
        BuiltinSpec::array_proto_method("flat", 0, oxide_builtins_array::array::array_flat::<V> as *const ());
        BuiltinSpec::array_proto_method("flatMap", 1, oxide_builtins_array::array::array_flat_map::<V> as *const ());
        BuiltinSpec::array_proto_method("shift", 0, oxide_builtins_array::array::array_shift::<V> as *const ());
        BuiltinSpec::array_proto_method("unshift", 1, oxide_builtins_array::array::array_unshift::<V> as *const ());
        BuiltinSpec::array_proto_method("fill", 1, oxide_builtins_array::array::array_fill::<V> as *const ());
        BuiltinSpec::array_proto_method("copyWithin", 2, oxide_builtins_array::array::array_copy_within::<V> as *const ());
        BuiltinSpec::array_proto_method("at", 1, oxide_builtins_array::array::array_at::<V> as *const ());
        BuiltinSpec::array_proto_method("lastIndexOf", 1, oxide_builtins_array::array::array_last_index_of::<V> as *const ());
        BuiltinSpec::array_proto_method("findIndex", 1, oxide_builtins_array::array::array_find_index::<V> as *const ());
        BuiltinSpec::array_proto_method("findLast", 1, oxide_builtins_array::array::array_find_last::<V> as *const ());
        BuiltinSpec::array_proto_method("reduceRight", 1, oxide_builtins_array::array::array_reduce_right::<V> as *const ());
        BuiltinSpec::array_proto_method("sort", 0, oxide_builtins_array::array::array_sort::<V> as *const ());
        BuiltinSpec::array_proto_method("values", 0, oxide_builtins_array::array::array_values::<V> as *const ());
        BuiltinSpec::array_proto_method("entries", 0, oxide_builtins_array::array::array_entries::<V> as *const ());
        BuiltinSpec::array_proto_method("keys", 0, oxide_builtins_array::array::array_keys::<V> as *const ());
        BuiltinSpec::array_proto_method("findLastIndex", 1, oxide_builtins_array::array::array_find_last_index::<V> as *const ());
        BuiltinSpec::array_proto_method("toSorted", 1, oxide_builtins_array::array::array_to_sorted::<V> as *const ());
        BuiltinSpec::array_proto_method("toReversed", 0, oxide_builtins_array::array::array_to_reversed::<V> as *const ());
        BuiltinSpec::array_proto_method("toSpliced", 2, oxide_builtins_array::array::array_to_spliced::<V> as *const ());
        BuiltinSpec::array_proto_method("with", 2, oxide_builtins_array::array::array_with::<V> as *const ());
        BuiltinSpec::array_proto_method("toString", 0, oxide_builtins_array::array::array_to_string::<V> as *const ());
        BuiltinSpec::array_proto_method("toLocaleString", 0, oxide_builtins_array::array::array_to_locale_string::<V> as *const ());
        BuiltinSpec::array_proto_method("toSource", 0, oxide_builtins_module::to_source::to_source_array::<V> as *const ());
    );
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
    define_specs!(specs,
        BuiltinSpec::map_proto_method("set", 2, oxide_builtins_collections::map::map_set::<V> as *const ());
        BuiltinSpec::map_proto_method("get", 1, oxide_builtins_collections::map::map_get::<V> as *const ());
        BuiltinSpec::map_proto_method("getOrInsert", 2, oxide_builtins_collections::map::map_get_or_insert::<V> as *const ());
        BuiltinSpec::map_proto_method("getOrInsertComputed", 2, oxide_builtins_collections::map::map_get_or_insert_computed::<V> as *const ());
        BuiltinSpec::map_proto_method("has", 1, oxide_builtins_collections::map::map_has::<V> as *const ());
        BuiltinSpec::map_proto_method("delete", 1, oxide_builtins_collections::map::map_delete::<V> as *const ());
        BuiltinSpec::map_proto_method("clear", 0, oxide_builtins_collections::map::map_clear::<V> as *const ());
        BuiltinSpec::map_proto_method("forEach", 1, oxide_builtins_collections::map::map_for_each::<V> as *const ());
        BuiltinSpec::map_proto_method("entries", 0, oxide_builtins_collections::map::map_entries::<V> as *const ());
        BuiltinSpec::map_proto_method("values", 0, oxide_builtins_collections::map::map_values::<V> as *const ());
        BuiltinSpec::map_proto_method("keys", 0, oxide_builtins_collections::map::map_keys::<V> as *const ());
    );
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
    define_specs!(specs,
        BuiltinSpec::set_proto_method("add", 1, oxide_builtins_collections::set::set_add::<V> as *const ()).with_alias("");
        BuiltinSpec::set_proto_method("has", 1, oxide_builtins_collections::set::set_has::<V> as *const ()).with_alias("");
        BuiltinSpec::set_proto_method("delete", 1, oxide_builtins_collections::set::set_delete::<V> as *const ()).with_alias("");
        BuiltinSpec::set_proto_method("clear", 0, oxide_builtins_collections::set::set_clear::<V> as *const ()).with_alias("");
        BuiltinSpec::set_proto_method("forEach", 1, oxide_builtins_collections::set::set_for_each::<V> as *const ()).with_alias("");
        BuiltinSpec::set_proto_method("entries", 0, oxide_builtins_collections::set::set_entries::<V> as *const ()).with_alias("");
        BuiltinSpec::set_proto_method("values", 0, oxide_builtins_collections::set::set_values::<V> as *const ()).with_alias("");
        BuiltinSpec::set_proto_method("union", 1, oxide_builtins_collections::set::set_union::<V> as *const ()).with_alias("");
        BuiltinSpec::set_proto_method("intersection", 1, oxide_builtins_collections::set::set_intersection::<V> as *const ()).with_alias("");
        BuiltinSpec::set_proto_method("difference", 1, oxide_builtins_collections::set::set_difference::<V> as *const ()).with_alias("");
        BuiltinSpec::set_proto_method("symmetricDifference", 1, oxide_builtins_collections::set::set_symmetric_difference::<V> as *const ()).with_alias("");
        BuiltinSpec::set_proto_method("isSubsetOf", 1, oxide_builtins_collections::set::set_is_subset_of::<V> as *const ()).with_alias("");
        BuiltinSpec::set_proto_method("isSupersetOf", 1, oxide_builtins_collections::set::set_is_superset_of::<V> as *const ()).with_alias("");
        BuiltinSpec::set_proto_method("isDisjointFrom", 1, oxide_builtins_collections::set::set_is_disjoint_from::<V> as *const ()).with_alias("");
        BuiltinSpec::set_proto_method("keys", 0, oxide_builtins_collections::set::set_values::<V> as *const ()).with_alias("values");
    );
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
    define_specs!(specs,
        BuiltinSpec::iterator_static_method("from", 1, oxide_builtins_iterators::iterator::iterator_from::<V> as *const ());
        BuiltinSpec::iterator_static_method("zip", 1, oxide_builtins_iterators::iterator::iterator_zip::<V> as *const ());
        BuiltinSpec::iterator_static_method("zipKeyed", 1, oxide_builtins_iterators::iterator::iterator_zip_keyed::<V> as *const ());
        BuiltinSpec::iterator_static_method("concat", 0, oxide_builtins_iterators::iterator::iterator_concat::<V> as *const ());
    );
    define_specs!(specs,
        BuiltinSpec::proto_method("forEach", BuiltinCtorSlot::IteratorConstructor, 1, oxide_builtins_iterators::iterator::iterator_for_each::<V> as *const ());
        BuiltinSpec::proto_method("every", BuiltinCtorSlot::IteratorConstructor, 1, oxide_builtins_iterators::iterator::iterator_every::<V> as *const ());
        BuiltinSpec::proto_method("some", BuiltinCtorSlot::IteratorConstructor, 1, oxide_builtins_iterators::iterator::iterator_some::<V> as *const ());
        BuiltinSpec::proto_method("find", BuiltinCtorSlot::IteratorConstructor, 1, oxide_builtins_iterators::iterator::iterator_find::<V> as *const ());
        BuiltinSpec::proto_method("reduce", BuiltinCtorSlot::IteratorConstructor, 1, oxide_builtins_iterators::iterator::iterator_reduce::<V> as *const ());
        BuiltinSpec::proto_method("toArray", BuiltinCtorSlot::IteratorConstructor, 0, oxide_builtins_iterators::iterator::iterator_to_array::<V> as *const ());
        BuiltinSpec::proto_method("map", BuiltinCtorSlot::IteratorConstructor, 1, oxide_builtins_iterators::iterator::iterator_map::<V> as *const ());
        BuiltinSpec::proto_method("filter", BuiltinCtorSlot::IteratorConstructor, 1, oxide_builtins_iterators::iterator::iterator_filter::<V> as *const ());
        BuiltinSpec::proto_method("take", BuiltinCtorSlot::IteratorConstructor, 1, oxide_builtins_iterators::iterator::iterator_take::<V> as *const ());
        BuiltinSpec::proto_method("drop", BuiltinCtorSlot::IteratorConstructor, 1, oxide_builtins_iterators::iterator::iterator_drop::<V> as *const ());
        BuiltinSpec::proto_method("flatMap", BuiltinCtorSlot::IteratorConstructor, 1, oxide_builtins_iterators::iterator::iterator_flat_map::<V> as *const ());
    );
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
    define_specs!(specs,
        BuiltinSpec::proto_method("resize", BuiltinCtorSlot::ArrayBufferConstructor, 1, oxide_builtins_typed_arrays::array_buffer::array_buffer_resize::<V> as *const ());
        BuiltinSpec::proto_method("slice", BuiltinCtorSlot::ArrayBufferConstructor, 2, oxide_builtins_typed_arrays::array_buffer::array_buffer_slice::<V> as *const ());
        BuiltinSpec::proto_method("sliceToImmutable", BuiltinCtorSlot::ArrayBufferConstructor, 2, oxide_builtins_typed_arrays::array_buffer::array_buffer_slice_to_immutable::<V> as *const ());
        BuiltinSpec::proto_method("toString", BuiltinCtorSlot::ArrayBufferConstructor, 0, oxide_builtins_typed_arrays::array_buffer::array_buffer_to_string::<V> as *const ());
        BuiltinSpec::proto_method("markImmutable", BuiltinCtorSlot::ArrayBufferConstructor, 0, oxide_builtins_typed_arrays::array_buffer::array_buffer_mark_immutable::<V> as *const ());
        BuiltinSpec::proto_method("transfer", BuiltinCtorSlot::ArrayBufferConstructor, 0, oxide_builtins_typed_arrays::array_buffer::array_buffer_transfer::<V> as *const ());
        BuiltinSpec::proto_method("transferToFixedLength", BuiltinCtorSlot::ArrayBufferConstructor, 0, oxide_builtins_typed_arrays::array_buffer::array_buffer_transfer_to_fixed_length::<V> as *const ());
        BuiltinSpec::proto_method("transferToImmutable", BuiltinCtorSlot::ArrayBufferConstructor, 0, oxide_builtins_typed_arrays::array_buffer::array_buffer_transfer_to_immutable::<V> as *const ());
    );
    define_specs!(specs,
        BuiltinSpec::proto_accessor_getter("byteLength", BuiltinCtorSlot::ArrayBufferConstructor, oxide_builtins_typed_arrays::array_buffer::array_buffer_byte_length::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("resizable", BuiltinCtorSlot::ArrayBufferConstructor, oxide_builtins_typed_arrays::array_buffer::array_buffer_resizable::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("maxByteLength", BuiltinCtorSlot::ArrayBufferConstructor, oxide_builtins_typed_arrays::array_buffer::array_buffer_max_byte_length::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("immutable", BuiltinCtorSlot::ArrayBufferConstructor, oxide_builtins_typed_arrays::array_buffer::array_buffer_immutable::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("detached", BuiltinCtorSlot::ArrayBufferConstructor, oxide_builtins_typed_arrays::array_buffer::array_buffer_detached::<V> as *const ());
    );
    // SharedArrayBuffer 构造器、原型 grow/slice 与三枚只读访问器。
    specs.push(BuiltinSpec::global_constructor(
        "SharedArrayBuffer",
        BuiltinCtorSlot::SharedArrayBufferConstructor,
        1,
        1,
        oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_constructor::<V> as *const (),
    ));
    define_specs!(specs,
        BuiltinSpec::proto_method("grow", BuiltinCtorSlot::SharedArrayBufferConstructor, 1, oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_grow::<V> as *const (),);
        BuiltinSpec::proto_method("slice", BuiltinCtorSlot::SharedArrayBufferConstructor, 2, oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_slice::<V> as *const (),);
    );
    define_specs!(specs,
        BuiltinSpec::proto_accessor_getter("byteLength", BuiltinCtorSlot::SharedArrayBufferConstructor, oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_byte_length::<V> as *const (),);
        BuiltinSpec::proto_accessor_getter("maxByteLength", BuiltinCtorSlot::SharedArrayBufferConstructor, oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_max_byte_length::<V> as *const (),);
        BuiltinSpec::proto_accessor_getter("growable", BuiltinCtorSlot::SharedArrayBufferConstructor, oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_growable::<V> as *const (),);
    );
    // DataView 构造器、原型 21 个读写方法与 toString、三枚只读访问器。
    specs.push(BuiltinSpec::global_constructor(
        "DataView",
        BuiltinCtorSlot::DataViewConstructor,
        1,
        1,
        oxide_builtins_typed_arrays::data_view::data_view_constructor::<V> as *const (),
    ));
    define_specs!(specs,
        BuiltinSpec::proto_method("getInt8", BuiltinCtorSlot::DataViewConstructor, 1, oxide_builtins_typed_arrays::data_view::data_view_get_int8::<V> as *const ());
        BuiltinSpec::proto_method("getUint8", BuiltinCtorSlot::DataViewConstructor, 1, oxide_builtins_typed_arrays::data_view::data_view_get_uint8::<V> as *const ());
        BuiltinSpec::proto_method("getInt16", BuiltinCtorSlot::DataViewConstructor, 1, oxide_builtins_typed_arrays::data_view::data_view_get_int16::<V> as *const ());
        BuiltinSpec::proto_method("getUint16", BuiltinCtorSlot::DataViewConstructor, 1, oxide_builtins_typed_arrays::data_view::data_view_get_uint16::<V> as *const ());
        BuiltinSpec::proto_method("getInt32", BuiltinCtorSlot::DataViewConstructor, 1, oxide_builtins_typed_arrays::data_view::data_view_get_int32::<V> as *const ());
        BuiltinSpec::proto_method("getUint32", BuiltinCtorSlot::DataViewConstructor, 1, oxide_builtins_typed_arrays::data_view::data_view_get_uint32::<V> as *const ());
        BuiltinSpec::proto_method("getFloat32", BuiltinCtorSlot::DataViewConstructor, 1, oxide_builtins_typed_arrays::data_view::data_view_get_float32::<V> as *const ());
        BuiltinSpec::proto_method("getFloat16", BuiltinCtorSlot::DataViewConstructor, 1, oxide_builtins_typed_arrays::data_view::data_view_get_float16::<V> as *const ());
        BuiltinSpec::proto_method("getFloat64", BuiltinCtorSlot::DataViewConstructor, 1, oxide_builtins_typed_arrays::data_view::data_view_get_float64::<V> as *const ());
        BuiltinSpec::proto_method("getBigInt64", BuiltinCtorSlot::DataViewConstructor, 1, oxide_builtins_typed_arrays::data_view::data_view_get_big_int64::<V> as *const ());
        BuiltinSpec::proto_method("getBigUint64", BuiltinCtorSlot::DataViewConstructor, 1, oxide_builtins_typed_arrays::data_view::data_view_get_big_uint64::<V> as *const ());
        BuiltinSpec::proto_method("setInt8", BuiltinCtorSlot::DataViewConstructor, 2, oxide_builtins_typed_arrays::data_view::data_view_set_int8::<V> as *const ());
        BuiltinSpec::proto_method("setUint8", BuiltinCtorSlot::DataViewConstructor, 2, oxide_builtins_typed_arrays::data_view::data_view_set_uint8::<V> as *const ());
        BuiltinSpec::proto_method("setInt16", BuiltinCtorSlot::DataViewConstructor, 2, oxide_builtins_typed_arrays::data_view::data_view_set_int16::<V> as *const ());
        BuiltinSpec::proto_method("setUint16", BuiltinCtorSlot::DataViewConstructor, 2, oxide_builtins_typed_arrays::data_view::data_view_set_uint16::<V> as *const ());
        BuiltinSpec::proto_method("setInt32", BuiltinCtorSlot::DataViewConstructor, 2, oxide_builtins_typed_arrays::data_view::data_view_set_int32::<V> as *const ());
        BuiltinSpec::proto_method("setUint32", BuiltinCtorSlot::DataViewConstructor, 2, oxide_builtins_typed_arrays::data_view::data_view_set_uint32::<V> as *const ());
        BuiltinSpec::proto_method("setFloat32", BuiltinCtorSlot::DataViewConstructor, 2, oxide_builtins_typed_arrays::data_view::data_view_set_float32::<V> as *const ());
        BuiltinSpec::proto_method("setFloat16", BuiltinCtorSlot::DataViewConstructor, 2, oxide_builtins_typed_arrays::data_view::data_view_set_float16::<V> as *const ());
        BuiltinSpec::proto_method("setFloat64", BuiltinCtorSlot::DataViewConstructor, 2, oxide_builtins_typed_arrays::data_view::data_view_set_float64::<V> as *const ());
        BuiltinSpec::proto_method("setBigInt64", BuiltinCtorSlot::DataViewConstructor, 2, oxide_builtins_typed_arrays::data_view::data_view_set_big_int64::<V> as *const ());
        BuiltinSpec::proto_method("setBigUint64", BuiltinCtorSlot::DataViewConstructor, 2, oxide_builtins_typed_arrays::data_view::data_view_set_big_uint64::<V> as *const ());
        BuiltinSpec::proto_method("toString", BuiltinCtorSlot::DataViewConstructor, 0, oxide_builtins_typed_arrays::data_view::data_view_to_string::<V> as *const ());
    );
    define_specs!(specs,
        BuiltinSpec::proto_accessor_getter("buffer", BuiltinCtorSlot::DataViewConstructor, oxide_builtins_typed_arrays::data_view::data_view_buffer_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("byteOffset", BuiltinCtorSlot::DataViewConstructor, oxide_builtins_typed_arrays::data_view::data_view_byte_offset_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("byteLength", BuiltinCtorSlot::DataViewConstructor, oxide_builtins_typed_arrays::data_view::data_view_byte_length_getter::<V> as *const ());
    );
    // TypedArray 家族：抽象构造器 of/from、共享原型 30 方法、四枚只读访问器、
    // @@toStringTag 符号访问器与 Uint8Array base64/hex 特置；11 个具体构造器
    // （configure 与 global 名、BYTES_PER_ELEMENT 由 VM 侧安装）。
    define_specs!(specs,
        BuiltinSpec::ctor_method("of", BuiltinCtorSlot::TypedArrayAbstractConstructor, 0, oxide_builtins_typed_arrays::typed_array::typed_array_of::<V> as *const (),);
        BuiltinSpec::ctor_method("from", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_from::<V> as *const (),);
    );
    define_specs!(specs,
        BuiltinSpec::proto_method("at", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_at::<V> as *const (),);
        BuiltinSpec::proto_method("fill", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_fill::<V> as *const (),);
        BuiltinSpec::proto_method("set", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_set::<V> as *const (),);
        BuiltinSpec::proto_method("slice", BuiltinCtorSlot::TypedArrayAbstractConstructor, 2, oxide_builtins_typed_arrays::typed_array::typed_array_slice::<V> as *const (),);
        BuiltinSpec::proto_method("subarray", BuiltinCtorSlot::TypedArrayAbstractConstructor, 2, oxide_builtins_typed_arrays::typed_array::typed_array_subarray::<V> as *const (),);
        BuiltinSpec::proto_method("map", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_map::<V> as *const (),);
        BuiltinSpec::proto_method("filter", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_filter::<V> as *const (),);
        BuiltinSpec::proto_method("reduce", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_reduce::<V> as *const (),);
        BuiltinSpec::proto_method("reduceRight", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_reduce_right::<V> as *const (),);
        BuiltinSpec::proto_method("forEach", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_for_each::<V> as *const (),);
        BuiltinSpec::proto_method("every", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_every::<V> as *const (),);
        BuiltinSpec::proto_method("some", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_some::<V> as *const (),);
        BuiltinSpec::proto_method("find", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_find::<V> as *const (),);
        BuiltinSpec::proto_method("findIndex", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_find_index::<V> as *const (),);
        BuiltinSpec::proto_method("findLast", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_find_last::<V> as *const (),);
        BuiltinSpec::proto_method("findLastIndex", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_find_last_index::<V> as *const (),);
        BuiltinSpec::proto_method("indexOf", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_index_of::<V> as *const (),);
        BuiltinSpec::proto_method("lastIndexOf", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_last_index_of::<V> as *const (),);
        BuiltinSpec::proto_method("includes", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_includes::<V> as *const (),);
        BuiltinSpec::proto_method("join", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_join::<V> as *const (),);
        BuiltinSpec::proto_method("values", BuiltinCtorSlot::TypedArrayAbstractConstructor, 0, oxide_builtins_typed_arrays::typed_array::typed_array_values::<V> as *const (),);
        BuiltinSpec::proto_method("keys", BuiltinCtorSlot::TypedArrayAbstractConstructor, 0, oxide_builtins_typed_arrays::typed_array::typed_array_keys::<V> as *const (),);
        BuiltinSpec::proto_method("entries", BuiltinCtorSlot::TypedArrayAbstractConstructor, 0, oxide_builtins_typed_arrays::typed_array::typed_array_entries::<V> as *const (),);
        BuiltinSpec::proto_method("sort", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_sort::<V> as *const (),);
        BuiltinSpec::proto_method("reverse", BuiltinCtorSlot::TypedArrayAbstractConstructor, 0, oxide_builtins_typed_arrays::typed_array::typed_array_reverse::<V> as *const (),);
        BuiltinSpec::proto_method("copyWithin", BuiltinCtorSlot::TypedArrayAbstractConstructor, 2, oxide_builtins_typed_arrays::typed_array::typed_array_copy_within::<V> as *const (),);
        BuiltinSpec::proto_method("toLocaleString", BuiltinCtorSlot::TypedArrayAbstractConstructor, 0, oxide_builtins_typed_arrays::typed_array::typed_array_to_locale_string::<V> as *const (),);
        BuiltinSpec::proto_method("toReversed", BuiltinCtorSlot::TypedArrayAbstractConstructor, 0, oxide_builtins_typed_arrays::typed_array::typed_array_to_reversed::<V> as *const (),);
        BuiltinSpec::proto_method("toSorted", BuiltinCtorSlot::TypedArrayAbstractConstructor, 1, oxide_builtins_typed_arrays::typed_array::typed_array_to_sorted::<V> as *const (),);
        BuiltinSpec::proto_method("with", BuiltinCtorSlot::TypedArrayAbstractConstructor, 2, oxide_builtins_typed_arrays::typed_array::typed_array_with::<V> as *const (),);
    );
    define_specs!(specs,
        BuiltinSpec::proto_accessor_getter("buffer", BuiltinCtorSlot::TypedArrayAbstractConstructor, oxide_builtins_typed_arrays::typed_array::typed_array_buffer_getter::<V> as *const (),);
        BuiltinSpec::proto_accessor_getter("byteOffset", BuiltinCtorSlot::TypedArrayAbstractConstructor, oxide_builtins_typed_arrays::typed_array::typed_array_byte_offset_getter::<V> as *const (),);
        BuiltinSpec::proto_accessor_getter("byteLength", BuiltinCtorSlot::TypedArrayAbstractConstructor, oxide_builtins_typed_arrays::typed_array::typed_array_byte_length_getter::<V> as *const (),);
        BuiltinSpec::proto_accessor_getter("length", BuiltinCtorSlot::TypedArrayAbstractConstructor, oxide_builtins_typed_arrays::typed_array::typed_array_length_getter::<V> as *const (),);
    );
    specs.push(BuiltinSpec::proto_symbol_getter(
        "get [Symbol.toStringTag]",
        BuiltinCtorSlot::TypedArrayAbstractConstructor,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
        oxide_builtins_typed_arrays::typed_array::typed_array_to_string_tag_getter::<V> as *const (),
    ));
    define_specs!(specs,
        BuiltinSpec::proto_method("toBase64", BuiltinCtorSlot::Uint8ArrayConstructor, 0, oxide_builtins_typed_arrays::typed_array::uint8array_to_base64::<V> as *const ());
        BuiltinSpec::proto_method("toHex", BuiltinCtorSlot::Uint8ArrayConstructor, 0, oxide_builtins_typed_arrays::typed_array::uint8array_to_hex::<V> as *const ());
        BuiltinSpec::proto_method("setFromBase64", BuiltinCtorSlot::Uint8ArrayConstructor, 1, oxide_builtins_typed_arrays::typed_array::uint8array_set_from_base64::<V> as *const ());
        BuiltinSpec::proto_method("setFromHex", BuiltinCtorSlot::Uint8ArrayConstructor, 1, oxide_builtins_typed_arrays::typed_array::uint8array_set_from_hex::<V> as *const ());
    );
    define_specs!(specs,
        BuiltinSpec::ctor_method("fromBase64", BuiltinCtorSlot::Uint8ArrayConstructor, 1, oxide_builtins_typed_arrays::typed_array::uint8array_from_base64::<V> as *const ());
        BuiltinSpec::ctor_method("fromHex", BuiltinCtorSlot::Uint8ArrayConstructor, 1, oxide_builtins_typed_arrays::typed_array::uint8array_from_hex::<V> as *const ());
    );
    define_specs!(specs,
        BuiltinSpec::global_constructor("Int8Array", BuiltinCtorSlot::Int8ArrayConstructor, 3, 3, oxide_builtins_typed_arrays::typed_array::int8array_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("Uint8Array", BuiltinCtorSlot::Uint8ArrayConstructor, 3, 3, oxide_builtins_typed_arrays::typed_array::uint8array_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("Uint8ClampedArray", BuiltinCtorSlot::Uint8ClampedArrayConstructor, 3, 3, oxide_builtins_typed_arrays::typed_array::uint8clampedarray_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("Int16Array", BuiltinCtorSlot::Int16ArrayConstructor, 3, 3, oxide_builtins_typed_arrays::typed_array::int16array_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("Uint16Array", BuiltinCtorSlot::Uint16ArrayConstructor, 3, 3, oxide_builtins_typed_arrays::typed_array::uint16array_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("Int32Array", BuiltinCtorSlot::Int32ArrayConstructor, 3, 3, oxide_builtins_typed_arrays::typed_array::int32array_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("Uint32Array", BuiltinCtorSlot::Uint32ArrayConstructor, 3, 3, oxide_builtins_typed_arrays::typed_array::uint32array_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("Float32Array", BuiltinCtorSlot::Float32ArrayConstructor, 3, 3, oxide_builtins_typed_arrays::typed_array::float32array_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("Float64Array", BuiltinCtorSlot::Float64ArrayConstructor, 3, 3, oxide_builtins_typed_arrays::typed_array::float64array_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("BigInt64Array", BuiltinCtorSlot::BigInt64ArrayConstructor, 3, 3, oxide_builtins_typed_arrays::typed_array::bigint64array_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("BigUint64Array", BuiltinCtorSlot::BigUint64ArrayConstructor, 3, 3, oxide_builtins_typed_arrays::typed_array::biguint64array_constructor::<V> as *const ());
    );
    // Atomics 单例纯对象：全局槽与 14 个原子方法。
    specs.push(BuiltinSpec::global_value("Atomics", BuiltinCtorSlot::AtomicsObject));
    define_specs!(specs,
        BuiltinSpec::ctor_method("load", BuiltinCtorSlot::AtomicsObject, 2, oxide_builtins_typed_arrays::atomics::atomics_load::<V> as *const ());
        BuiltinSpec::ctor_method("store", BuiltinCtorSlot::AtomicsObject, 3, oxide_builtins_typed_arrays::atomics::atomics_store::<V> as *const ());
        BuiltinSpec::ctor_method("exchange", BuiltinCtorSlot::AtomicsObject, 3, oxide_builtins_typed_arrays::atomics::atomics_exchange::<V> as *const ());
        BuiltinSpec::ctor_method("add", BuiltinCtorSlot::AtomicsObject, 3, oxide_builtins_typed_arrays::atomics::atomics_add::<V> as *const ());
        BuiltinSpec::ctor_method("sub", BuiltinCtorSlot::AtomicsObject, 3, oxide_builtins_typed_arrays::atomics::atomics_sub::<V> as *const ());
        BuiltinSpec::ctor_method("and", BuiltinCtorSlot::AtomicsObject, 3, oxide_builtins_typed_arrays::atomics::atomics_and::<V> as *const ());
        BuiltinSpec::ctor_method("or", BuiltinCtorSlot::AtomicsObject, 3, oxide_builtins_typed_arrays::atomics::atomics_or::<V> as *const ());
        BuiltinSpec::ctor_method("xor", BuiltinCtorSlot::AtomicsObject, 3, oxide_builtins_typed_arrays::atomics::atomics_xor::<V> as *const ());
        BuiltinSpec::ctor_method("compareExchange", BuiltinCtorSlot::AtomicsObject, 4, oxide_builtins_typed_arrays::atomics::atomics_compare_exchange::<V> as *const ());
        BuiltinSpec::ctor_method("isLockFree", BuiltinCtorSlot::AtomicsObject, 1, oxide_builtins_typed_arrays::atomics::atomics_is_lock_free::<V> as *const ());
        BuiltinSpec::ctor_method("wait", BuiltinCtorSlot::AtomicsObject, 4, oxide_builtins_typed_arrays::atomics::atomics_wait::<V> as *const ());
        BuiltinSpec::ctor_method("notify", BuiltinCtorSlot::AtomicsObject, 3, oxide_builtins_typed_arrays::atomics::atomics_notify::<V> as *const ());
        BuiltinSpec::ctor_method("waitAsync", BuiltinCtorSlot::AtomicsObject, 4, oxide_builtins_typed_arrays::atomics::atomics_wait_async::<V> as *const ());
        BuiltinSpec::ctor_method("pause", BuiltinCtorSlot::AtomicsObject, 0, oxide_builtins_typed_arrays::atomics::atomics_pause::<V> as *const ());
    );
    // Date 构造器（length 7）、3 个静态方法、48 个原型方法、@@toPrimitive 与 global 槽。
    specs.push(BuiltinSpec::global_constructor(
        "Date",
        BuiltinCtorSlot::DateConstructor,
        7,
        7,
        crate::date::date_constructor::<V> as *const (),
    ));
    define_specs!(specs,
        BuiltinSpec::ctor_method("now", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_now::<V> as *const ());
        BuiltinSpec::ctor_method("parse", BuiltinCtorSlot::DateConstructor, 1, crate::date::date_parse::<V> as *const ());
        BuiltinSpec::ctor_method("UTC", BuiltinCtorSlot::DateConstructor, 7, crate::date::date_utc::<V> as *const ());
    );
    define_specs!(specs,
        BuiltinSpec::proto_method("getTime", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_time::<V> as *const ());
        BuiltinSpec::proto_method("getFullYear", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_full_year::<V> as *const ());
        BuiltinSpec::proto_method("getMonth", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_month::<V> as *const ());
        BuiltinSpec::proto_method("getDate", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_date::<V> as *const ());
        BuiltinSpec::proto_method("getDay", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_day::<V> as *const ());
        BuiltinSpec::proto_method("getHours", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_hours::<V> as *const ());
        BuiltinSpec::proto_method("getMinutes", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_minutes::<V> as *const ());
        BuiltinSpec::proto_method("getSeconds", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_seconds::<V> as *const ());
        BuiltinSpec::proto_method("getMilliseconds", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_milliseconds::<V> as *const ());
        BuiltinSpec::proto_method("getUTCFullYear", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_utc_full_year::<V> as *const ());
        BuiltinSpec::proto_method("getUTCMonth", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_utc_month::<V> as *const ());
        BuiltinSpec::proto_method("getUTCDate", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_utc_date::<V> as *const ());
        BuiltinSpec::proto_method("getUTCDay", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_utc_day::<V> as *const ());
        BuiltinSpec::proto_method("getUTCHours", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_utc_hours::<V> as *const ());
        BuiltinSpec::proto_method("getUTCMinutes", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_utc_minutes::<V> as *const ());
        BuiltinSpec::proto_method("getUTCSeconds", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_utc_seconds::<V> as *const ());
        BuiltinSpec::proto_method("getUTCMilliseconds", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_utc_milliseconds::<V> as *const ());
        BuiltinSpec::proto_method("getTimezoneOffset", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_timezone_offset::<V> as *const ());
        BuiltinSpec::proto_method("setTime", BuiltinCtorSlot::DateConstructor, 1, crate::date::date_set_time::<V> as *const ());
        BuiltinSpec::proto_method("setFullYear", BuiltinCtorSlot::DateConstructor, 3, crate::date::date_set_full_year::<V> as *const ());
        BuiltinSpec::proto_method("setMonth", BuiltinCtorSlot::DateConstructor, 2, crate::date::date_set_month::<V> as *const ());
        BuiltinSpec::proto_method("setDate", BuiltinCtorSlot::DateConstructor, 1, crate::date::date_set_date::<V> as *const ());
        BuiltinSpec::proto_method("setHours", BuiltinCtorSlot::DateConstructor, 4, crate::date::date_set_hours::<V> as *const ());
        BuiltinSpec::proto_method("setMinutes", BuiltinCtorSlot::DateConstructor, 3, crate::date::date_set_minutes::<V> as *const ());
        BuiltinSpec::proto_method("setSeconds", BuiltinCtorSlot::DateConstructor, 2, crate::date::date_set_seconds::<V> as *const ());
        BuiltinSpec::proto_method("setMilliseconds", BuiltinCtorSlot::DateConstructor, 1, crate::date::date_set_milliseconds::<V> as *const ());
        BuiltinSpec::proto_method("setUTCFullYear", BuiltinCtorSlot::DateConstructor, 3, crate::date::date_set_utc_full_year::<V> as *const ());
        BuiltinSpec::proto_method("setUTCMonth", BuiltinCtorSlot::DateConstructor, 2, crate::date::date_set_utc_month::<V> as *const ());
        BuiltinSpec::proto_method("setUTCDate", BuiltinCtorSlot::DateConstructor, 1, crate::date::date_set_utc_date::<V> as *const ());
        BuiltinSpec::proto_method("setUTCHours", BuiltinCtorSlot::DateConstructor, 4, crate::date::date_set_utc_hours::<V> as *const ());
        BuiltinSpec::proto_method("setUTCMinutes", BuiltinCtorSlot::DateConstructor, 3, crate::date::date_set_utc_minutes::<V> as *const ());
        BuiltinSpec::proto_method("setUTCSeconds", BuiltinCtorSlot::DateConstructor, 2, crate::date::date_set_utc_seconds::<V> as *const ());
        BuiltinSpec::proto_method("setUTCMilliseconds", BuiltinCtorSlot::DateConstructor, 1, crate::date::date_set_utc_milliseconds::<V> as *const ());
        BuiltinSpec::proto_method("getYear", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_get_year::<V> as *const ());
        BuiltinSpec::proto_method("setYear", BuiltinCtorSlot::DateConstructor, 1, crate::date::date_set_year::<V> as *const ());
        BuiltinSpec::proto_method("toISOString", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_to_iso_string::<V> as *const ());
        BuiltinSpec::proto_method("toJSON", BuiltinCtorSlot::DateConstructor, 1, crate::date::date_to_json::<V> as *const ());
        BuiltinSpec::proto_method("toString", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_to_string::<V> as *const ());
        BuiltinSpec::proto_method("toDateString", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_to_date_string::<V> as *const ());
        BuiltinSpec::proto_method("toTimeString", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_to_time_string::<V> as *const ());
        BuiltinSpec::proto_method("toUTCString", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_to_utc_string::<V> as *const ());
        BuiltinSpec::proto_method("toGMTString", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_to_gmt_string::<V> as *const ());
        BuiltinSpec::proto_method("toLocaleDateString", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_to_locale_date_string::<V> as *const ());
        BuiltinSpec::proto_method("toLocaleString", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_to_locale_string::<V> as *const ());
        BuiltinSpec::proto_method("toLocaleTimeString", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_to_locale_time_string::<V> as *const ());
        BuiltinSpec::proto_method("valueOf", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_value_of::<V> as *const ());
        BuiltinSpec::proto_method("toTemporalInstant", BuiltinCtorSlot::DateConstructor, 0, crate::date::date_to_temporal_instant::<V> as *const ());
        BuiltinSpec::proto_method("toSource", BuiltinCtorSlot::DateConstructor, 0, oxide_builtins_module::to_source::to_source_date::<V> as *const ());
    );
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
    define_specs!(specs,
        BuiltinSpec::global_constructor("NumberFormat", BuiltinCtorSlot::IntlNumberFormatConstructor, 0, 0, oxide_builtins_intl::intl::number_format_constructor::<V> as *const ());
        BuiltinSpec::ctor_method("supportedLocalesOf", BuiltinCtorSlot::IntlNumberFormatConstructor, 1, oxide_builtins_intl::intl::supported_locales_of::<V> as *const (),);
        BuiltinSpec::symbol_data_prop("Intl.NumberFormat", BuiltinCtorSlot::IntlNumberFormatConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,);
        BuiltinSpec::namespace_member("NumberFormat", BuiltinCtorSlot::IntlNumberFormatConstructor);
        BuiltinSpec::global_constructor("DateTimeFormat", BuiltinCtorSlot::IntlDateTimeFormatConstructor, 0, 0, oxide_builtins_intl::intl::date_time_format_constructor::<V> as *const ());
        BuiltinSpec::ctor_method("supportedLocalesOf", BuiltinCtorSlot::IntlDateTimeFormatConstructor, 1, oxide_builtins_intl::intl::supported_locales_of::<V> as *const (),);
        BuiltinSpec::symbol_data_prop("Intl.DateTimeFormat", BuiltinCtorSlot::IntlDateTimeFormatConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,);
        BuiltinSpec::namespace_member("DateTimeFormat", BuiltinCtorSlot::IntlDateTimeFormatConstructor);
        BuiltinSpec::global_constructor("Collator", BuiltinCtorSlot::IntlCollatorConstructor, 0, 0, oxide_builtins_intl::intl::collator_constructor::<V> as *const ());
        BuiltinSpec::ctor_method("supportedLocalesOf", BuiltinCtorSlot::IntlCollatorConstructor, 1, oxide_builtins_intl::intl::supported_locales_of::<V> as *const (),);
        BuiltinSpec::symbol_data_prop("Intl.Collator", BuiltinCtorSlot::IntlCollatorConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,);
        BuiltinSpec::namespace_member("Collator", BuiltinCtorSlot::IntlCollatorConstructor);
        BuiltinSpec::global_constructor("PluralRules", BuiltinCtorSlot::IntlPluralRulesConstructor, 0, 0, oxide_builtins_intl::intl::plural_rules_constructor::<V> as *const ());
        BuiltinSpec::ctor_method("supportedLocalesOf", BuiltinCtorSlot::IntlPluralRulesConstructor, 1, oxide_builtins_intl::intl::supported_locales_of::<V> as *const (),);
        BuiltinSpec::symbol_data_prop("Intl.PluralRules", BuiltinCtorSlot::IntlPluralRulesConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,);
        BuiltinSpec::namespace_member("PluralRules", BuiltinCtorSlot::IntlPluralRulesConstructor);
        BuiltinSpec::global_constructor("ListFormat", BuiltinCtorSlot::IntlListFormatConstructor, 0, 0, oxide_builtins_intl::intl::list_format_constructor::<V> as *const ());
        BuiltinSpec::ctor_method("supportedLocalesOf", BuiltinCtorSlot::IntlListFormatConstructor, 1, oxide_builtins_intl::intl::supported_locales_of::<V> as *const (),);
        BuiltinSpec::symbol_data_prop("Intl.ListFormat", BuiltinCtorSlot::IntlListFormatConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,);
        BuiltinSpec::namespace_member("ListFormat", BuiltinCtorSlot::IntlListFormatConstructor);
        BuiltinSpec::global_constructor("RelativeTimeFormat", BuiltinCtorSlot::IntlRelativeTimeFormatConstructor, 0, 0, oxide_builtins_intl::intl::relative_time_format_constructor::<V> as *const ());
        BuiltinSpec::ctor_method("supportedLocalesOf", BuiltinCtorSlot::IntlRelativeTimeFormatConstructor, 1, oxide_builtins_intl::intl::supported_locales_of::<V> as *const (),);
        BuiltinSpec::symbol_data_prop("Intl.RelativeTimeFormat", BuiltinCtorSlot::IntlRelativeTimeFormatConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,);
        BuiltinSpec::namespace_member("RelativeTimeFormat", BuiltinCtorSlot::IntlRelativeTimeFormatConstructor);
        BuiltinSpec::global_constructor("DisplayNames", BuiltinCtorSlot::IntlDisplayNamesConstructor, 2, 0, oxide_builtins_intl::intl::display_names_constructor::<V> as *const ());
        BuiltinSpec::ctor_method("supportedLocalesOf", BuiltinCtorSlot::IntlDisplayNamesConstructor, 1, oxide_builtins_intl::intl::supported_locales_of::<V> as *const (),);
        BuiltinSpec::symbol_data_prop("Intl.DisplayNames", BuiltinCtorSlot::IntlDisplayNamesConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,);
        BuiltinSpec::namespace_member("DisplayNames", BuiltinCtorSlot::IntlDisplayNamesConstructor);
        BuiltinSpec::global_constructor("Segmenter", BuiltinCtorSlot::IntlSegmenterConstructor, 0, 0, oxide_builtins_intl::intl::segmenter_constructor::<V> as *const ());
        BuiltinSpec::ctor_method("supportedLocalesOf", BuiltinCtorSlot::IntlSegmenterConstructor, 1, oxide_builtins_intl::intl::supported_locales_of::<V> as *const (),);
        BuiltinSpec::symbol_data_prop("Intl.Segmenter", BuiltinCtorSlot::IntlSegmenterConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,);
        BuiltinSpec::namespace_member("Segmenter", BuiltinCtorSlot::IntlSegmenterConstructor);
        BuiltinSpec::global_constructor("Locale", BuiltinCtorSlot::IntlLocaleConstructor, 1, 0, oxide_builtins_intl::intl::locale_constructor::<V> as *const ());
        BuiltinSpec::ctor_method("supportedLocalesOf", BuiltinCtorSlot::IntlLocaleConstructor, 1, oxide_builtins_intl::intl::supported_locales_of::<V> as *const (),);
        BuiltinSpec::symbol_data_prop("Intl.Locale", BuiltinCtorSlot::IntlLocaleConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,);
        BuiltinSpec::namespace_member("Locale", BuiltinCtorSlot::IntlLocaleConstructor);
        BuiltinSpec::global_constructor("DurationFormat", BuiltinCtorSlot::IntlDurationFormatConstructor, 0, 0, oxide_builtins_intl::intl::duration_format_constructor::<V> as *const ());
        BuiltinSpec::ctor_method("supportedLocalesOf", BuiltinCtorSlot::IntlDurationFormatConstructor, 1, oxide_builtins_intl::intl::supported_locales_of::<V> as *const (),);
        BuiltinSpec::symbol_data_prop("Intl.DurationFormat", BuiltinCtorSlot::IntlDurationFormatConstructor, oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,);
        BuiltinSpec::namespace_member("DurationFormat", BuiltinCtorSlot::IntlDurationFormatConstructor);
    );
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
    define_specs!(specs,
        BuiltinSpec::global_constructor("Event", BuiltinCtorSlot::EventConstructor, 2, 2, oxide_builtins_host::event::event_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("MessageEvent", BuiltinCtorSlot::MessageEventConstructor, 2, 2, oxide_builtins_host::event::message_event_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("ErrorEvent", BuiltinCtorSlot::ErrorEventConstructor, 2, 2, oxide_builtins_host::event::error_event_constructor::<V> as *const ());
        BuiltinSpec::global_constructor("CustomEvent", BuiltinCtorSlot::CustomEventConstructor, 2, 2, oxide_builtins_host::event::custom_event_constructor::<V> as *const ());
    );
    // Event.prototype 方法与 getter（表序即安装顺序）。
    define_specs!(specs,
        BuiltinSpec::proto_method("preventDefault", BuiltinCtorSlot::EventConstructor, 0, oxide_builtins_host::event::event_prevent_default::<V> as *const ());
        BuiltinSpec::proto_method("stopPropagation", BuiltinCtorSlot::EventConstructor, 0, oxide_builtins_host::event::event_stop_propagation::<V> as *const ());
        BuiltinSpec::proto_method("stopImmediatePropagation", BuiltinCtorSlot::EventConstructor, 0, oxide_builtins_host::event::event_stop_immediate_propagation::<V> as *const ());
        BuiltinSpec::proto_method("composedPath", BuiltinCtorSlot::EventConstructor, 0, oxide_builtins_host::event::event_composed_path::<V> as *const ());
    );
    define_specs!(specs,
        BuiltinSpec::proto_accessor_getter("type", BuiltinCtorSlot::EventConstructor, oxide_builtins_host::event::event_type_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("target", BuiltinCtorSlot::EventConstructor, oxide_builtins_host::event::event_target_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("currentTarget", BuiltinCtorSlot::EventConstructor, oxide_builtins_host::event::event_current_target_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("eventPhase", BuiltinCtorSlot::EventConstructor, oxide_builtins_host::event::event_phase_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("isTrusted", BuiltinCtorSlot::EventConstructor, oxide_builtins_host::event::event_is_trusted_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("bubbles", BuiltinCtorSlot::EventConstructor, oxide_builtins_host::event::event_bubbles_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("cancelable", BuiltinCtorSlot::EventConstructor, oxide_builtins_host::event::event_cancelable_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("defaultPrevented", BuiltinCtorSlot::EventConstructor, oxide_builtins_host::event::event_default_prevented_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("composed", BuiltinCtorSlot::EventConstructor, oxide_builtins_host::event::event_composed_getter::<V> as *const ());
    );
    // MessageEvent.prototype getter。
    define_specs!(specs,
        BuiltinSpec::proto_accessor_getter("data", BuiltinCtorSlot::MessageEventConstructor, oxide_builtins_host::event::message_event_data_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("origin", BuiltinCtorSlot::MessageEventConstructor, oxide_builtins_host::event::message_event_origin_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("lastEpoch", BuiltinCtorSlot::MessageEventConstructor, oxide_builtins_host::event::message_event_last_epoch_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("source", BuiltinCtorSlot::MessageEventConstructor, oxide_builtins_host::event::message_event_source_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("ports", BuiltinCtorSlot::MessageEventConstructor, oxide_builtins_host::event::message_event_ports_getter::<V> as *const ());
    );
    // ErrorEvent.prototype getter。
    define_specs!(specs,
        BuiltinSpec::proto_accessor_getter("message", BuiltinCtorSlot::ErrorEventConstructor, oxide_builtins_host::event::error_event_message_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("filename", BuiltinCtorSlot::ErrorEventConstructor, oxide_builtins_host::event::error_event_filename_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("lineno", BuiltinCtorSlot::ErrorEventConstructor, oxide_builtins_host::event::error_event_lineno_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("colno", BuiltinCtorSlot::ErrorEventConstructor, oxide_builtins_host::event::error_event_colno_getter::<V> as *const ());
        BuiltinSpec::proto_accessor_getter("error", BuiltinCtorSlot::ErrorEventConstructor, oxide_builtins_host::event::error_event_error_getter::<V> as *const ());
    );
    // CustomEvent.prototype getter。
    specs.push(BuiltinSpec::proto_accessor_getter(
        "detail",
        BuiltinCtorSlot::CustomEventConstructor,
        oxide_builtins_host::event::custom_event_detail_getter::<V> as *const (),
    ));
    // EventTarget.prototype 三方法（无构造器，仅原型）。
    define_specs!(specs,
        BuiltinSpec::proto_method("addEventListener", BuiltinCtorSlot::EventTargetProto, 3, oxide_builtins_host::event_target::event_target_add_event_listener::<V> as *const ());
        BuiltinSpec::proto_method("removeEventListener", BuiltinCtorSlot::EventTargetProto, 3, oxide_builtins_host::event_target::event_target_remove_event_listener::<V> as *const ());
        BuiltinSpec::proto_method("dispatchEvent", BuiltinCtorSlot::EventTargetProto, 1, oxide_builtins_host::event_target::event_target_dispatch_event::<V> as *const ());
    );
    // MessageChannel 域：构造器、原型方法与 readyState。
    specs.push(BuiltinSpec::global_constructor(
        "MessageChannel",
        BuiltinCtorSlot::MessageChannelConstructor,
        0,
        0,
        oxide_builtins_host::message_channel::message_channel_constructor::<V> as *const (),
    ));
    define_specs!(specs,
        BuiltinSpec::proto_method("postMessage", BuiltinCtorSlot::MessageChannelConstructor, 2, oxide_builtins_host::message_channel::message_port_post_message::<V> as *const ());
        BuiltinSpec::proto_method("close", BuiltinCtorSlot::MessageChannelConstructor, 0, oxide_builtins_host::message_channel::message_port_close::<V> as *const ());
        BuiltinSpec::proto_method("start", BuiltinCtorSlot::MessageChannelConstructor, 0, oxide_builtins_host::message_channel::message_port_start::<V> as *const ());
    );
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
    define_specs!(specs,
        BuiltinSpec::proto_method("postMessage", BuiltinCtorSlot::BroadcastChannelConstructor, 1, oxide_builtins_host::broadcast_channel::broadcast_channel_post_message::<V> as *const (),);
        BuiltinSpec::proto_method("close", BuiltinCtorSlot::BroadcastChannelConstructor, 0, oxide_builtins_host::broadcast_channel::broadcast_channel_close::<V> as *const (),);
    );
    define_specs!(specs,
        BuiltinSpec::proto_accessor_getter("name", BuiltinCtorSlot::BroadcastChannelConstructor, oxide_builtins_host::broadcast_channel::broadcast_channel_name::<V> as *const (),);
        BuiltinSpec::proto_accessor_getter("readyState", BuiltinCtorSlot::BroadcastChannelConstructor, oxide_builtins_host::broadcast_channel::broadcast_channel_ready_state::<V> as *const (),);
    );
    // DisposableStack 原型方法、disposed getter 与 @@toStringTag（构造器 Box 自建）。
    define_specs!(specs,
        BuiltinSpec::proto_method("use", BuiltinCtorSlot::DisposableStackProto, 1, oxide_builtins_host::disposable_stack::disposable_stack_use::<V> as *const ());
        BuiltinSpec::proto_method("adopt", BuiltinCtorSlot::DisposableStackProto, 2, oxide_builtins_host::disposable_stack::disposable_stack_adopt::<V> as *const ());
        BuiltinSpec::proto_method("defer", BuiltinCtorSlot::DisposableStackProto, 1, oxide_builtins_host::disposable_stack::disposable_stack_defer::<V> as *const ());
        BuiltinSpec::proto_method("dispose", BuiltinCtorSlot::DisposableStackProto, 0, oxide_builtins_host::disposable_stack::disposable_stack_dispose::<V> as *const ());
        BuiltinSpec::proto_method("move", BuiltinCtorSlot::DisposableStackProto, 0, oxide_builtins_host::disposable_stack::disposable_stack_move::<V> as *const ());
    );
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
