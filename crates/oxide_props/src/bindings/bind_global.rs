use crate::bindings::builtin_registry::install_global_function_specs;
use crate::bindings::BindEnv;
use oxide_types::object::JsObject;

/// 把模块求值辅助（`__module*`）绑定到 global。安装器按名幂等，与
/// `bind_global_functions` 重复经过不产生双份属性。
pub fn bind_global_module_helpers(env: BindEnv<'_>, global: &mut JsObject) {
    install_global_function_specs(env, global);
}

/// 把普通全局函数与模块辅助绑定到 global（新建 Vm 路径）。spec 表来自进程级
/// 注册表，表序即安装顺序。
pub fn bind_global(env: BindEnv<'_>, global: &mut JsObject) {
    install_global_function_specs(env, global);
}
