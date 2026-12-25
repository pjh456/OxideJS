use oxide_kernel::builtin::ObjectMethods;

use oxide_runtime_api::BuiltinCtorSlot;
use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{install_core_ctor_slot, install_object_proto_specs};
use crate::bindings::{kernel_env, BindEnv};

/// 把 Object 构造器与原型方法绑定到 global：原型方法表与构造器经进程级
/// 注册表幂等安装（名槽已存在跳过 / 原位更新），Object 静态方法仍走 kernel
/// 绑定环境。
pub fn bind_object(env: BindEnv<'_>, global: &mut JsObject) {
    let methods = ObjectMethods {
        keys: oxide_builtins::object::object_keys::<crate::vm::Vm> as *const (),
        create: oxide_builtins::object::object_create::<crate::vm::Vm> as *const (),
        assign: oxide_builtins::object::object_assign::<crate::vm::Vm> as *const (),
        is: oxide_builtins::object::object_is::<crate::vm::Vm> as *const (),
        define_property: oxide_builtins::object::object_define_property::<crate::vm::Vm> as *const (),
        get_own_property_descriptor: oxide_builtins::object::object_get_own_property_descriptor::<crate::vm::Vm>
            as *const (),
        get_own_property_descriptors: oxide_builtins::object::object_get_own_property_descriptors::<crate::vm::Vm>
            as *const (),
        freeze: oxide_builtins::object::object_freeze::<crate::vm::Vm> as *const (),
        seal: oxide_builtins::object::object_seal::<crate::vm::Vm> as *const (),
        prevent_extensions: oxide_builtins::object::object_prevent_extensions::<crate::vm::Vm> as *const (),
        is_frozen: oxide_builtins::object::object_is_frozen::<crate::vm::Vm> as *const (),
        is_sealed: oxide_builtins::object::object_is_sealed::<crate::vm::Vm> as *const (),
        is_extensible: oxide_builtins::object::object_is_extensible::<crate::vm::Vm> as *const (),
        get_own_property_names: oxide_builtins::object::object_get_own_property_names::<crate::vm::Vm> as *const (),
        get_own_property_symbols: oxide_builtins::object::object_get_own_property_symbols::<crate::vm::Vm> as *const (),
        define_properties: oxide_builtins::object::object_define_properties::<crate::vm::Vm> as *const (),
        from_entries: oxide_builtins::object::object_from_entries::<crate::vm::Vm> as *const (),
        get_prototype_of: oxide_builtins::object::object_get_prototype_of::<crate::vm::Vm> as *const (),
        set_prototype_of: oxide_builtins::object::object_set_prototype_of::<crate::vm::Vm> as *const (),
        has_own: oxide_builtins::object::object_has_own::<crate::vm::Vm> as *const (),
        entries: oxide_builtins::object::object_entries::<crate::vm::Vm> as *const (),
        values: oxide_builtins::object::object_values::<crate::vm::Vm> as *const (),
        has_own_property: oxide_builtins::object::object_proto_has_own_property::<crate::vm::Vm> as *const (),
        property_is_enumerable: oxide_builtins::object::object_proto_property_is_enumerable::<crate::vm::Vm>
            as *const (),
        group_by: oxide_builtins::object::object_group_by::<crate::vm::Vm> as *const (),
    };
    oxide_kernel::builtin::BuiltinWorld::bind_object_methods(kernel_env(env), &methods);

    let object_proto_ptr = env.world().object_proto.as_ptr() as *mut JsObject;
    let object_proto = unsafe { &mut *object_proto_ptr };
    install_object_proto_specs(env, object_proto);
    install_core_ctor_slot(env, global, BuiltinCtorSlot::ObjectConstructor);
}
