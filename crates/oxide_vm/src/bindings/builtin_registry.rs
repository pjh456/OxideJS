//! 内置 spec 的单一安装路径：global 函数幂等安装、核心构造器（Object/Function/
//! Error）安装、Error 子类型 Box 构造器安装与 Object/Function/Error 原型方法、
//! Reflect 单例、console 方法、ShadowRealm 构造器安装。进程级注册表经
//! runtime_api 静态钩子注入；未注册时由 builtins 按 `Vm` 单态化兜底建表并注册，
//! 全部 session 创建路径（`Vm::new`、`with_kernel_core`、VM 池与 worker）
//! 读到同一份表。

use oxide_kernel::builtin::FnWrapperKey;
use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_runtime_api::{
    builtin_registry, register_builtin_registry, BuiltinCtorSlot, BuiltinRegistry, BuiltinSpec, BuiltinTarget,
    NativeResult,
};
use oxide_types::object::{JsObject, NativeFnPtr, PropAttributes};
use oxide_types::value::JsValue;

use crate::bindings::{apply_binding_table, bind_global_value, configure_native_constructor, BindEnv};
use crate::vm::Vm;

/// `__moduleWaitAll` 原生入口：委托 `Vm::module_wait_all`（聚合 gate，见 promise 模块）。
fn module_wait_all(vm: &mut Vm, args: &[u8]) -> NativeResult {
    vm.module_wait_all(args)
}

/// 进程级内置注册表：builtins spec 表追加 VM 本地模块求值辅助与 ShadowRealm
/// 构造器/原型方法后注入静态钩子。
pub fn vm_builtin_registry() -> &'static BuiltinRegistry {
    if let Some(registry) = builtin_registry() {
        return registry;
    }
    let mut specs = oxide_builtins::builtin_specs::build_builtin_specs::<Vm>().into_specs();
    specs.push(BuiltinSpec::global_function("__moduleWaitAll", 0, module_wait_all as *const ()));
    // ShadowRealm 为 VM 原生实现（构造器 Box 自建，不占 BuiltinWorld 槽）。
    specs.push(BuiltinSpec::global_constructor(
        "ShadowRealm",
        BuiltinCtorSlot::ShadowRealm,
        0,
        crate::shadow_realm::shadow_realm_constructor as *const (),
    ));
    specs.push(BuiltinSpec::shadow_realm_proto_method(
        "evaluate",
        1,
        crate::shadow_realm::evaluate as *const (),
    ));
    specs.push(BuiltinSpec::shadow_realm_proto_method(
        "importValue",
        2,
        crate::shadow_realm::import_value as *const (),
    ));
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

/// Function.prototype 遗留扩展 spec 安装（toSource；描述符非枚举由 bind_method
/// 统一设置，重复经过由 wrapper 复用键收敛）。
pub fn install_function_proto_specs(env: BindEnv<'_>, proto: &mut JsObject) {
    let mut bindings: Vec<(&'static str, *const (), u8)> = Vec::new();
    for spec in vm_builtin_registry().by_target(BuiltinTarget::FunctionProtoMethod) {
        bindings.push((spec.name, spec.fn_ptr, spec.nargs));
    }
    apply_binding_table(env, proto, &bindings);
}

/// Error.prototype 遗留扩展 spec 安装（toSource）。
pub fn install_error_proto_specs(env: BindEnv<'_>, proto: &mut JsObject) {
    let mut bindings: Vec<(&'static str, *const (), u8)> = Vec::new();
    for spec in vm_builtin_registry().by_target(BuiltinTarget::ErrorProtoMethod) {
        bindings.push((spec.name, spec.fn_ptr, spec.nargs));
    }
    apply_binding_table(env, proto, &bindings);
}

/// 核心构造器 spec 安装（`BuiltinWorld` P 字段槽位）：global 槽既有原位更新、
/// 无槽新开（描述符 { writable:true, enumerable:false, configurable:true }），
/// 构造器面装 native 函数项、形参个数与 `length`（描述符 {f,f,t}）。
pub fn install_core_ctor_slot(env: BindEnv<'_>, global: &mut JsObject, slot: BuiltinCtorSlot) {
    let world = env.world();
    for spec in vm_builtin_registry().by_target(BuiltinTarget::GlobalConstructor) {
        if spec.ctor_slot != slot {
            continue;
        }
        let ctor_ptr = match spec.ctor_slot {
            BuiltinCtorSlot::ObjectConstructor => world.object_constructor.as_ptr() as *mut JsObject,
            BuiltinCtorSlot::FunctionConstructor => world.function_constructor.as_ptr() as *mut JsObject,
            BuiltinCtorSlot::ErrorConstructor => world.error_constructor.as_ptr() as *mut JsObject,
            _ => continue,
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

/// Error 子类型构造器 spec 安装（TypeError/ReferenceError/.../SuppressedError）：
/// 构造器 Box 自建（选择性重建按复用键迁移旧构造器），`[[Prototype]]` 指向 Error
/// 构造器；原型 `constructor` 回指构造器；global 槽既有原位更新、无槽新开
/// （描述符 { writable:true, enumerable:false, configurable:true }）。
///
/// 原型 `constructor` 槽已存在且为对象时直接复用（global-dirty 路径：世界未重建，
/// 原型保留前轮构造器）。
pub fn install_error_subtype_ctor_specs(env: BindEnv<'_>, global: &mut JsObject) {
    let world = env.world();
    let sf = env.string_forge();
    let sh = env.shape_forge();
    for spec in vm_builtin_registry().by_target(BuiltinTarget::GlobalConstructor) {
        let proto_ptr: *mut JsObject = match spec.ctor_slot {
            BuiltinCtorSlot::TypeErrorConstructor => world.type_error_proto.as_ptr() as *mut JsObject,
            BuiltinCtorSlot::ReferenceErrorConstructor => world.reference_error_proto.as_ptr() as *mut JsObject,
            BuiltinCtorSlot::RangeErrorConstructor => world.range_error_proto.as_ptr() as *mut JsObject,
            BuiltinCtorSlot::SyntaxErrorConstructor => world.syntax_error_proto.as_ptr() as *mut JsObject,
            BuiltinCtorSlot::URIErrorConstructor => world.uri_error_proto.as_ptr() as *mut JsObject,
            BuiltinCtorSlot::EvalErrorConstructor => world.eval_error_proto.as_ptr() as *mut JsObject,
            BuiltinCtorSlot::SuppressedErrorConstructor => world.suppressed_error_proto.as_ptr() as *mut JsObject,
            _ => continue,
        };
        let name_si = sf.intern(spec.name).0;
        let si_prototype = sf.intern("prototype").0;
        let si_constructor = sf.intern("constructor").0;
        // 快速路径：原型 constructor 槽保留前轮构造器（global-dirty 路径），
        // 直接复用并只更新 global 槽。
        let proto_shape = unsafe { &*proto_ptr }.shape_id();
        if let Some(pos) = sh.lookup_position(proto_shape, si_constructor) {
            let existing = unsafe { &*proto_ptr }.get_prop_at(pos);
            if existing.is_object() {
                bind_global_value(env.core, global, spec.name, existing);
                continue;
            }
        }
        // SAFETY: ctor_fn 是注册表里转成 *const () 的 NativeFn 函数项指针。
        let ctor_fn_ptr = unsafe { NativeFnPtr::from_raw(spec.fn_ptr) };
        let reuse_key = FnWrapperKey::new(0, 0, name_si, name_si);
        let ctor_ptr = match world.find_fn_wrapper(reuse_key, ctor_fn_ptr, spec.nargs) {
            Some(ptr) => {
                // 迁移内引用：prototype 槽改指新子类型原型（旧原型已被重建替换释放）。
                let ctor = unsafe { &mut *ptr };
                if let Some(pos) = sh.lookup_position(ctor.shape_id(), si_prototype) {
                    ctor.set_prop_at(pos, JsValue::from_js_object(proto_ptr));
                }
                ptr
            }
            None => {
                let error_ctor_ptr = world.error_constructor.as_ptr() as *mut JsObject;
                let mut ctor = Box::new(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(error_ctor_ptr)));
                ctor.set_function(true);
                // Error 子类型须标记可构造：new TypeError(...) 走 NEW_EXPRESSION 校验。
                ctor.type_tag = JsObject::OBJ_TYPE_CONSTRUCTOR;
                ctor.set_native_fn(Some(ctor_fn_ptr));
                ctor.set_native_arg_count(spec.nargs);
                let si_name = sf.intern("name").0;
                let si_length = sf.intern("length").0;
                let ctor_shape1 = sh.make_shape(EMPTY_SHAPE_ID, si_prototype);
                let ctor_shape2 = sh.make_shape(ctor_shape1, si_name);
                let ctor_shape3 = sh.make_shape(ctor_shape2, si_length);
                ctor.set_shape_id(ctor_shape3);
                ctor.ensure_hash_props().push(JsValue::from_js_object(proto_ptr));
                ctor.ensure_hash_props().push(JsValue::perm_string(sf.string_ptr(name_si)));
                ctor.ensure_hash_props().push(JsValue::int(spec.nargs as i32));
                // prototype/name/length 描述符 {f,f,f} / {f,f,t} / {f,f,t}。
                ctor.set_data_meta(0u32, PropAttributes::new(false, false, false));
                ctor.set_data_meta(1u32, PropAttributes::new(false, false, true));
                ctor.set_data_meta(2u32, PropAttributes::new(false, false, true));
                let ctor_ptr = Box::into_raw(ctor);
                world.track_fn_wrapper(ctor_ptr, reuse_key);
                ctor_ptr
            }
        };
        let ctor_val = JsValue::from_js_object(ctor_ptr);
        // 原型上的 constructor 既有槽原位更新，无槽时开新槽（重建原型无既有槽）。
        let proto = unsafe { &mut *proto_ptr };
        if let Some(pos) = sh.lookup_position(proto.shape_id(), si_constructor) {
            proto.set_prop_at(pos, ctor_val);
        } else {
            let proto_ctor_shape = sh.make_shape(proto.shape_id(), si_constructor);
            proto.set_shape_id(proto_ctor_shape);
            proto.ensure_hash_props().push(ctor_val);
            let ctor_pos = proto.hash_props_vec().map_or(0, |v| v.len() as u32).saturating_sub(1);
            proto.set_data_meta(ctor_pos, PropAttributes::new(true, false, true));
        }
        // 全局子类型构造器槽位既有槽原位更新，无槽时开新槽；描述符非枚举。
        if let Some(pos) = sh.lookup_position(global.shape_id(), name_si) {
            global.set_prop_at(pos, ctor_val);
        } else {
            let global_shape = sh.make_shape(global.shape_id(), name_si);
            global.set_shape_id(global_shape);
            global.ensure_hash_props().push(ctor_val);
            let global_pos = global.prop_vec_len().saturating_sub(1) as u32;
            global.set_data_meta(global_pos, PropAttributes::new(true, false, true));
            global.bump_generation();
        }
    }
}

/// Reflect 单例安装：对象 Box 自建（原型 Object.prototype），方法来自注册表，
/// 对象登记 world 释放表，global 槽既有原位更新、无槽新开。
pub fn install_reflect_global(env: BindEnv<'_>, global: &mut JsObject) {
    let mut reflect = Box::new(JsObject::new_empty(
        EMPTY_SHAPE_ID,
        JsValue::from_js_object(env.world().object_proto.as_ptr() as *mut JsObject),
    ));
    let mut bindings: Vec<(&'static str, *const (), u8)> = Vec::new();
    for spec in vm_builtin_registry().by_target(BuiltinTarget::ReflectMethod) {
        bindings.push((spec.name, spec.fn_ptr, spec.nargs));
    }
    apply_binding_table(env, &mut reflect, &bindings);
    let reflect_ptr = Box::into_raw(reflect);
    // 登记进 world 释放表：session 收尾统一释放对象本体与属性区。
    env.world().track_leaked_object(reflect_ptr);
    bind_global_value(env.core, global, "Reflect", JsValue::from_js_object(reflect_ptr));
}

/// console 方法 spec 安装（log/warn/error/info/debug/trace，表序即安装顺序）。
pub fn install_console_methods(env: BindEnv<'_>, console: &mut JsObject) {
    let mut bindings: Vec<(&'static str, *const (), u8)> = Vec::new();
    for spec in vm_builtin_registry().by_target(BuiltinTarget::ConsoleMethod) {
        bindings.push((spec.name, spec.fn_ptr, spec.nargs));
    }
    apply_binding_table(env, console, &bindings);
}
