use oxide_runtime_api::BuiltinCtorSlot;
use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{install_ctor_methods, install_global_value_specs, BindEnv};

/// 把 Atomics 全局纯对象及其 14 个原子方法绑定到 global。
///
/// 方法与全局槽经进程级注册表安装，表序即原手工安装顺序。
///
/// Atomics 非函数对象：原型链落 Object.prototype（`wire_builtin_world_links`），
/// `@@toStringTag` 由 `install_to_string_tags` 统一补装；此处只装方法与全局槽。
pub fn bind_atomics(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::AtomicsObject;
    let atomics_ptr = env.world().atomics_object.as_ptr() as *mut JsObject;
    let atomics = unsafe { &mut *atomics_ptr };

    install_ctor_methods(env, atomics, slot);
    install_global_value_specs(env, global, slot);
}
