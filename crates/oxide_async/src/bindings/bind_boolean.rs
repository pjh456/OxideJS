use oxide_runtime_api::BuiltinCtorSlot;
use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{
    install_ctor_global_name, install_ctor_length, install_proto_methods, BindEnv,
};
use crate::bindings::configure_native_constructor;

/// 把 Boolean 构造器与原型方法绑定到 global：原型方法、全局槽与 length 经
/// 进程级注册表安装。
pub fn bind_boolean(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::BooleanConstructor;
    let ctor_ptr = env.world().boolean_constructor.as_ptr() as *mut JsObject;
    let ctor = unsafe { &mut *ctor_ptr };
    let proto_ptr = env.world().boolean_proto.as_ptr() as *mut JsObject;
    let proto = unsafe { &mut *proto_ptr };

    configure_native_constructor(
        ctor,
        oxide_builtins_primitives::boolean::boolean_constructor::<crate::vm::Vm> as *const (),
        1,
    );
    install_proto_methods(env, proto, slot);
    install_ctor_global_name(env, global, slot);
    install_ctor_length(env, ctor, 1);
}
