use crate::bindings::builtin_registry::install_reflect_global;
use crate::bindings::BindEnv;
use oxide_types::object::JsObject;

/// 把 Reflect 单例对象及其方法（get/set/construct/defineProperty 等）绑定到 global。
/// 方法表来自进程级注册表，对象 Box 自建并登记 world 释放表。
pub fn bind_reflect(env: BindEnv<'_>, global: &mut JsObject) {
    install_reflect_global(env, global);
}
