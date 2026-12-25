//! 内置 spec 的单一安装路径：global 函数幂等安装、Object 核心构造器安装与
//! Object 原型方法幂等安装。进程级注册表经 runtime_api 静态钩子注入；未注册
//! 时由 builtins 按 `Vm` 单态化兜底建表并注册，全部 session 创建路径
//! （`Vm::new`、`with_kernel_core`、VM 池与 worker）读到同一份表。

use oxide_runtime_api::{
    builtin_registry, register_builtin_registry, BuiltinCtorSlot, BuiltinRegistry, BuiltinSpec, BuiltinTarget,
    NativeResult,
};
use oxide_types::object::{JsObject, PropAttributes};
use oxide_types::value::JsValue;

use crate::bindings::{apply_binding_table, configure_native_constructor, BindEnv};
use crate::vm::Vm;

/// `__moduleWaitAll` 原生入口：委托 `Vm::module_wait_all`（聚合 gate，见 promise 模块）。
fn module_wait_all(vm: &mut Vm, args: &[u8]) -> NativeResult {
    vm.module_wait_all(args)
}

/// 进程级内置注册表：builtins spec 表追加 VM 本地模块求值辅助后注入静态钩子。
pub fn vm_builtin_registry() -> &'static BuiltinRegistry {
    if let Some(registry) = builtin_registry() {
        return registry;
    }
    let mut specs = oxide_builtins::builtin_specs::build_builtin_specs::<Vm>().into_specs();
    specs.push(BuiltinSpec::global_function("__moduleWaitAll", 0, module_wait_all as *const ()));
    let registry: &'static BuiltinRegistry = Box::leak(Box::new(BuiltinRegistry::new(specs)));
    register_builtin_registry(registry);
    registry
}

/// 入口侧显式注册（`Engine::new` 调用；惰性路径同样生效）。
pub fn register_builtin_specs() {
    let _ = vm_builtin_registry();
}

/// global 普通函数 spec 幂等安装：名槽已存在则跳过，重复经过不产生双份属性。
pub fn install_global_function_specs(env: BindEnv<'_>, global: &mut JsObject) {
    let mut bindings: Vec<(&'static str, *const (), u8)> = Vec::new();
    for spec in vm_builtin_registry().by_target(BuiltinTarget::GlobalFunction) {
        let si = env.string_forge().intern(spec.name).0;
        if env.shape_forge().lookup_position(global.shape_id(), si).is_some() {
            continue;
        }
        bindings.push((spec.name, spec.fn_ptr, spec.nargs));
    }
    apply_binding_table(env, global, &bindings);
}

/// Object 原型方法 spec 幂等安装：名槽已存在则跳过。
pub fn install_object_proto_specs(env: BindEnv<'_>, proto: &mut JsObject) {
    let mut bindings: Vec<(&'static str, *const (), u8)> = Vec::new();
    for spec in vm_builtin_registry().by_target(BuiltinTarget::ObjectProtoMethod) {
        let si = env.string_forge().intern(spec.name).0;
        if env.shape_forge().lookup_position(proto.shape_id(), si).is_some() {
            continue;
        }
        bindings.push((spec.name, spec.fn_ptr, spec.nargs));
    }
    apply_binding_table(env, proto, &bindings);
}

/// 核心构造器 spec 安装：global 槽既有原位更新、无槽新开（描述符
/// { writable:true, enumerable:false, configurable:true }），构造器面装 native
/// 函数项、形参个数与 `length`（描述符 {f,f,t}）。
pub fn install_core_ctor_specs(env: BindEnv<'_>, global: &mut JsObject) {
    let world = env.world();
    for spec in vm_builtin_registry().by_target(BuiltinTarget::GlobalConstructor) {
        let ctor_ptr = match spec.ctor_slot {
            BuiltinCtorSlot::ObjectConstructor => world.object_constructor.as_ptr() as *mut JsObject,
        };
        let si = env.string_forge().intern(spec.name).0;
        let val = JsValue::from_js_object(ctor_ptr);
        if let Some(pos) = env.shape_forge().lookup_position(global.shape_id(), si) {
            global.set_prop_at(pos, val);
        } else {
            let shape = env.shape_forge().make_shape(global.shape_id(), si);
            global.set_shape_id(shape);
            global.push_prop(val);
            let global_pos = global.prop_vec_len().saturating_sub(1) as u32;
            global.set_data_meta(global_pos, PropAttributes::new(true, false, true));
            global.bump_generation();
        }
        let ctor = unsafe { &mut *ctor_ptr };
        configure_native_constructor(ctor, spec.fn_ptr, spec.nargs);
        let length_si = env.string_forge().intern("length").0;
        let length_shape = env.shape_forge().make_shape(ctor.shape_id(), length_si);
        ctor.set_shape_id(length_shape);
        ctor.ensure_hash_props().push(JsValue::int(spec.nargs as i32));
        let length_pos = ctor.hash_props_vec().map_or(0, |v| v.len() as u32).saturating_sub(1);
        ctor.set_data_meta(length_pos, PropAttributes::new(false, false, true));
    }
}
