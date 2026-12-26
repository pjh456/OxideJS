use crate::bindings::builtin_registry::install_console_methods;
use crate::bindings::{bind_global_value, BindEnv};
use oxide_types::object::JsObject;
use oxide_types::value::JsValue;

/// 把 Console 单例对象及其方法（log/warn/error/info/debug/trace）绑定到 global。
/// 方法表来自进程级注册表，console 对象占 `BuiltinWorld` P 槽，global 槽既有
/// 原位更新、无槽新开。
pub fn bind_console(env: BindEnv<'_>, global: &mut JsObject) {
    let console_ptr = env.world().console_object.as_ptr() as *mut JsObject;
    let console = unsafe { &mut *console_ptr };
    install_console_methods(env, console);

    bind_global_value(
        env.core,
        global,
        "console",
        JsValue::from_js_object(env.world().console_object.as_ptr() as *mut JsObject),
    );
}
