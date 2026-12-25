use oxide_runtime_api::BuiltinCtorSlot;
use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{install_ctor_methods, install_global_value_specs, BindEnv};

/// 把 JSON 单例对象及其方法（parse/stringify 等）绑定到 global：方法与全局槽
/// 经进程级注册表安装。
pub fn bind_json(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::JsonObject;
    let json_ptr = env.world().json_object.as_ptr() as *mut JsObject;
    let json = unsafe { &mut *json_ptr };

    install_ctor_methods(env, json, slot);
    install_global_value_specs(env, global, slot);
}
