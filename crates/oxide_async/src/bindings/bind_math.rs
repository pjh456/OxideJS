use oxide_runtime_api::BuiltinCtorSlot;
use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{
    install_ctor_consts, install_ctor_methods, install_global_value_specs, BindEnv,
};

/// 把 Math 单例对象及其方法（abs/floor/max/random 等）绑定到 global：方法、
/// 常量与全局槽经进程级注册表安装，表序即原手工安装顺序。
pub fn bind_math(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::MathObject;
    let math_ptr = env.world().math_object.as_ptr() as *mut JsObject;
    let math = unsafe { &mut *math_ptr };
    install_ctor_methods(env, math, slot);
    install_ctor_consts(env, math, slot);
    install_global_value_specs(env, global, slot);
}
