use oxide_kernel::builtin::ObjectMethods;

use oxide_runtime_api::{BuiltinCtorSlot, BuiltinTarget};
use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{
    install_core_ctor_slot, install_object_proto_specs, install_proto_accessors, spec_fn_ptr,
};
use crate::bindings::{kernel_env, BindEnv};

/// 把 Object 构造器与原型方法绑定到 global：原型方法表与构造器经进程级
/// 注册表幂等安装（名槽已存在跳过 / 原位更新），Object 静态方法仍走 kernel
/// 绑定环境。
pub fn bind_object(env: BindEnv<'_>, global: &mut JsObject) {
    let methods = ObjectMethods {
        keys: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "keys"),
        create: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "create"),
        assign: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "assign"),
        is: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "is"),
        define_property: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "defineProperty"),
        get_own_property_descriptor: spec_fn_ptr(
            BuiltinTarget::CtorMethod,
            BuiltinCtorSlot::ObjectConstructor,
            "getOwnPropertyDescriptor",
        ),
        get_own_property_descriptors: spec_fn_ptr(
            BuiltinTarget::CtorMethod,
            BuiltinCtorSlot::ObjectConstructor,
            "getOwnPropertyDescriptors",
        ),
        freeze: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "freeze"),
        seal: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "seal"),
        prevent_extensions: spec_fn_ptr(
            BuiltinTarget::CtorMethod,
            BuiltinCtorSlot::ObjectConstructor,
            "preventExtensions",
        ),
        is_frozen: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "isFrozen"),
        is_sealed: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "isSealed"),
        is_extensible: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "isExtensible"),
        get_own_property_names: spec_fn_ptr(
            BuiltinTarget::CtorMethod,
            BuiltinCtorSlot::ObjectConstructor,
            "getOwnPropertyNames",
        ),
        get_own_property_symbols: spec_fn_ptr(
            BuiltinTarget::CtorMethod,
            BuiltinCtorSlot::ObjectConstructor,
            "getOwnPropertySymbols",
        ),
        define_properties: spec_fn_ptr(
            BuiltinTarget::CtorMethod,
            BuiltinCtorSlot::ObjectConstructor,
            "defineProperties",
        ),
        from_entries: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "fromEntries"),
        get_prototype_of: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "getPrototypeOf"),
        set_prototype_of: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "setPrototypeOf"),
        has_own: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "hasOwn"),
        entries: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "entries"),
        values: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "values"),
        has_own_property: spec_fn_ptr(
            BuiltinTarget::ObjectProtoMethod,
            BuiltinCtorSlot::ObjectConstructor,
            "hasOwnProperty",
        ),
        property_is_enumerable: spec_fn_ptr(
            BuiltinTarget::ObjectProtoMethod,
            BuiltinCtorSlot::ObjectConstructor,
            "propertyIsEnumerable",
        ),
        group_by: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::ObjectConstructor, "groupBy"),
    };
    oxide_kernel::builtin::BuiltinWorld::bind_object_methods(kernel_env(env), &methods);

    let object_proto_ptr = env.world().object_proto.as_ptr() as *mut JsObject;
    let object_proto = unsafe { &mut *object_proto_ptr };
    install_object_proto_specs(env, object_proto);
    install_proto_accessors(env, object_proto, BuiltinCtorSlot::ObjectConstructor);
    install_core_ctor_slot(env, global, BuiltinCtorSlot::ObjectConstructor);
}
