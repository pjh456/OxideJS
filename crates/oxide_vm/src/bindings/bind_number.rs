use oxide_runtime_api::BuiltinCtorSlot;
use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{
    install_ctor_consts, install_ctor_global_name, install_ctor_length, install_ctor_methods,
    install_global_functions_by_name, install_proto_methods, BindEnv,
};
use crate::bindings::configure_native_constructor;

/// 把 Number 构造器与原型方法绑定到 global（含 NaN/POSITIVE_INFINITY 等常量）。
///
/// 静态方法、常量、原型方法与全局槽经进程级注册表安装；parseInt/parseFloat
/// 写回依赖 global 先装同名函数（注册表幂等，缺失才装）。
pub fn bind_number(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::NumberConstructor;
    let ctor_ptr = env.world().number_constructor.as_ptr() as *mut JsObject;
    let ctor = unsafe { &mut *ctor_ptr };
    let proto_ptr = env.world().number_proto.as_ptr() as *mut JsObject;
    let proto = unsafe { &mut *proto_ptr };

    configure_native_constructor(
        ctor,
        oxide_builtins_primitives::number::number_constructor::<crate::vm::Vm> as *const (),
        1,
    );
    install_ctor_methods(env, ctor, slot);
    install_ctor_consts(env, ctor, slot);
    install_ctor_length(env, ctor, 1);
    install_proto_methods(env, proto, slot);
    install_ctor_global_name(env, global, slot);

    // 规范（21.7.3 / 20.1.3 注）：Number.parseInt/parseFloat 与全局同名函数
    // 是同一函数对象（SameValue）。ctor 侧绑定先执行、产生独立 wrapper，
    // 此处把 global 侧 wrapper 值原位写回 ctor 同名槽，描述符形态不变。
    install_global_functions_by_name(env, global, &["parseInt", "parseFloat", "isNaN", "isFinite"]);
    for name in ["parseInt", "parseFloat"] {
        let si = env.string_forge().intern(name).0;
        if let Some(global_pos) = env.shape_forge().lookup_position(global.shape_id(), si) {
            let val = global.get_prop_at(global_pos);
            if let Some(ctor_pos) = env.shape_forge().lookup_position(ctor.shape_id(), si) {
                ctor.set_prop_at(ctor_pos, val);
            }
        }
    }
}
