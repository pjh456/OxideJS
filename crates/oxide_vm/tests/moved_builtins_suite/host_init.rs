//! moved_builtins_suite 共享宿主初始化：Worker 族 spec（含 MessageChannel /
//! BroadcastChannel on* 访问器）注入进程级注册表、宿主对象钩子注册。
//! 先于任何 Vm 构造调用（构造器内的注册表注入幂等，首注生效）。

use oxide_vm::vm::Vm;

pub fn init_host_once() {
    static INIT: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    INIT.get_or_init(|| {
        oxide_host::register_host_hooks();
        if oxide_runtime_api::builtin_registry().is_none() {
            let mut specs = oxide_builtins_primitives::builtin_specs::build_builtin_specs::<Vm>().into_specs();
            specs.extend(oxide_vm::bindings::builtin_registry::vm_local_builtin_specs());
            specs.extend(oxide_host::worker_builtin_specs());
            let registry: &'static oxide_runtime_api::BuiltinRegistry =
                Box::leak(Box::new(oxide_runtime_api::BuiltinRegistry::new(specs)));
            oxide_runtime_api::register_builtin_registry(registry);
            oxide_builtins_primitives::register_ta_vtable::<Vm>();
        }
    });
}
