//! 内置 spec 的单一安装路径：global 函数幂等安装、核心构造器（Object/Function/
//! Error）安装、Error 子类型 Box 构造器安装与 Object/Function/Error 原型方法、
//! Reflect 单例、console 方法、ShadowRealm 与 Worker 构造器安装，以及 math、
//! number、bigint、boolean、symbol、string、regexp、json、date、temporal、intl
//! 各域与 array_buffer、shared_array_buffer、data_view、typed_array 家族、
//! atomics、event 族、message_channel、broadcast_channel、disposable_stack 的
//! 构造器、原型、常量、访问器与全局槽安装。进程级注册表经 runtime_api 静态钩子
//! 注入（`Engine::new` 或 `register_builtin_specs`）；未注册时直接 panic 报明确
//! 错误，不静默建表。全部 session 创建路径（`Vm::new`、`with_kernel_core`、
//! VM 池与 worker）读到同一份表。

use oxide_kernel::builtin::FnWrapperKey;
use oxide_kernel::shape_forge::{ShapeForge, EMPTY_SHAPE_ID};
use oxide_runtime_api::{
    builtin_registry, register_builtin_registry, BuiltinConstValue, BuiltinCtorSlot, BuiltinRegistry, BuiltinSpec,
    BuiltinTarget, NativeResult,
};
use oxide_types::object::{JsObject, NativeFnPtr, PropAttributes};
use oxide_types::private_key::encode_symbol_key;
use oxide_types::value::JsValue;

pub use crate::bindings::BindEnv;
use crate::bindings::{
    apply_binding_table, bind_accessor_getset, bind_accessor_getter, bind_accessor_getter_key, bind_global_value,
    bind_iterator_ctor_identity, bind_iterator_function_prototype, bind_method_alias, bind_well_known_data_property,
    bind_well_known_method, bind_well_known_method_alias, configure_native_constructor, kernel_env,
};
use crate::vm::Vm;

/// 数据属性追加：扩展 shape、写值入属性区并设描述符，返回槽位。
/// `hash` 选属性区：true 写 hash_props（构造器 length/常量区），
/// false 写 shape 属性区（global/原型命名属性区）。
pub(crate) fn append_data_prop(
    obj: &mut JsObject, shape_forge: &ShapeForge, si: u32, value: JsValue, attrs: PropAttributes, hash: bool,
) -> u32 {
    let shape = shape_forge.make_shape(obj.shape_id(), si);
    obj.set_shape_id(shape);
    let pos = if hash {
        obj.ensure_hash_props().push(value);
        obj.hash_props_vec().map_or(0, |v| v.len() as u32).saturating_sub(1)
    } else {
        obj.push_prop(value);
        obj.prop_vec_len().saturating_sub(1) as u32
    };
    obj.set_data_meta(pos, attrs);
    pos
}

/// 命名槽 upsert：既有槽原位更新，无槽追加新槽。返回是否新开槽
/// （global 区新开槽后须 bump_generation，原型 constructor 区不需要）。
pub(crate) fn upsert_named_value(
    obj: &mut JsObject, shape_forge: &ShapeForge, si: u32, value: JsValue, attrs: PropAttributes, hash: bool,
) -> bool {
    if let Some(pos) = shape_forge.lookup_position(obj.shape_id(), si) {
        obj.set_prop_at(pos, value);
        return false;
    }
    append_data_prop(obj, shape_forge, si, value, attrs, hash);
    true
}

/// `__moduleWaitAll` 原生入口：委托 `Vm::module_wait_all`（聚合 gate，见 promise 模块）。
fn module_wait_all(vm: &mut Vm, args: &[u8]) -> NativeResult {
    vm.module_wait_all(args)
}

/// 进程级内置注册表：入口侧注入一份表后全部安装路径读它；未注册直接 panic，
/// 防静默缺装内置。
pub fn vm_builtin_registry() -> &'static BuiltinRegistry {
    builtin_registry().unwrap_or_else(|| {
        panic!(
            "内置 spec 注册表未注入：先调用 oxide_vm::bindings::builtin_registry::register_builtin_specs() 或经 Engine::new 建引擎"
        )
    })
}

/// VM 本地 spec 追加集（表序即安装顺序）：模块求值辅助、eval（VM 本地实现）、
/// ShadowRealm 与 AsyncDisposableStack 原型方法。Worker 族 spec 见
/// `bind_host_worker::worker_builtin_specs`（`host` 特性开时由
/// `register_builtin_specs` 追加）。
pub fn vm_local_builtin_specs() -> Vec<BuiltinSpec> {
    let mut specs: Vec<BuiltinSpec> =
        vec![BuiltinSpec::global_function("__moduleWaitAll", 0, module_wait_all as *const ())];
    // eval 实现在 `oxide_builtins_module::eval`，由本表注册（动态编译经
    // VmHost::create_dynamic_script），builtin_specs 表不含 eval，直接调用
    // 形态的 marker 比对读本表指针。
    specs.push(BuiltinSpec::global_function(
        "eval",
        1,
        oxide_builtins_module::eval::eval::<Vm> as *const (),
    ));
    // ShadowRealm 为 VM 原生实现（构造器 Box 自建，不占 BuiltinWorld 槽）。
    specs.push(BuiltinSpec::global_constructor(
        "ShadowRealm",
        BuiltinCtorSlot::ShadowRealm,
        0,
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
    // Worker 族 spec 见 bind_host_worker::worker_builtin_specs（host 特性门控，
    // register_builtin_specs 追加）。
    // AsyncDisposableStack 原型方法（disposeAsync 为 VM 本地实现）。
    for (name, fn_ptr, nargs) in [
        (
            "use",
            oxide_builtins_host::disposable_stack::async_disposable_stack_use::<Vm> as *const (),
            1,
        ),
        (
            "adopt",
            oxide_builtins_host::disposable_stack::async_disposable_stack_adopt::<Vm> as *const (),
            2,
        ),
        (
            "defer",
            oxide_builtins_host::disposable_stack::async_disposable_stack_defer::<Vm> as *const (),
            1,
        ),
        (
            "move",
            oxide_builtins_host::disposable_stack::async_disposable_stack_move::<Vm> as *const (),
            0,
        ),
        ("disposeAsync", crate::async_disposable::dispose_async as *const (), 0),
    ] {
        specs.push(BuiltinSpec::proto_method(name, BuiltinCtorSlot::AsyncDisposableStackProto, nargs, fn_ptr));
    }
    specs.push(BuiltinSpec::proto_accessor_getter(
        "disposed",
        BuiltinCtorSlot::AsyncDisposableStackProto,
        oxide_builtins_host::disposable_stack::async_disposable_stack_disposed_getter::<Vm> as *const (),
    ));
    specs.push(BuiltinSpec::symbol_data_prop(
        "AsyncDisposableStack",
        BuiltinCtorSlot::AsyncDisposableStackProto,
        oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG,
    ));
    specs
}

/// 幂等注册进程级内置注册表：builtins spec 表追加 VM 本地集（`host` 特性开时
/// 再追加 Worker 族 spec）后经静态钩子注入；已注册即 no-op。`Engine::new` 与
/// `Vm::new` 路径都经此，两条路径得到同一份表。
pub fn register_builtin_specs() {
    if builtin_registry().is_some() {
        return;
    }
    let mut specs = oxide_builtins_primitives::builtin_specs::build_builtin_specs::<Vm>().into_specs();
    specs.extend(vm_local_builtin_specs());
    #[cfg(feature = "host")]
    specs.extend(crate::bindings::bind_host_worker::worker_builtin_specs());
    let registry: &'static BuiltinRegistry = Box::leak(Box::new(BuiltinRegistry::new(specs)));
    register_builtin_registry(registry);
    oxide_builtins_primitives::register_ta_vtable::<Vm>();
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
/// 统一设置，重复经过由 wrapper 复用键收敛）：名槽已存在则跳过（kernel 方法表
/// 先行的域防重复槽）。`[Symbol.x]` 标签名由 kernel 表按符号键安装，此处跳过
/// 防字符串键误装。
pub fn install_function_proto_specs(env: BindEnv<'_>, proto: &mut JsObject) {
    let mut bindings: Vec<(&'static str, *const (), u8)> = Vec::new();
    for spec in vm_builtin_registry().by_target(BuiltinTarget::FunctionProtoMethod) {
        if spec.name.starts_with('[') {
            continue;
        }
        let si = env.string_forge().intern(spec.name).0;
        if env.shape_forge().lookup_position(proto.shape_id(), si).is_some() {
            continue;
        }
        bindings.push((spec.name, spec.fn_ptr, spec.nargs));
    }
    apply_binding_table(env, proto, &bindings);
}

/// Error.prototype 遗留扩展 spec 安装（toSource/toString/toJSON）：名槽已存在
/// 则跳过（kernel 方法表先行的域防重复槽）。
pub fn install_error_proto_specs(env: BindEnv<'_>, proto: &mut JsObject) {
    let mut bindings: Vec<(&'static str, *const (), u8)> = Vec::new();
    for spec in vm_builtin_registry().by_target(BuiltinTarget::ErrorProtoMethod) {
        let si = env.string_forge().intern(spec.name).0;
        if env.shape_forge().lookup_position(proto.shape_id(), si).is_some() {
            continue;
        }
        bindings.push((spec.name, spec.fn_ptr, spec.nargs));
    }
    apply_binding_table(env, proto, &bindings);
}

/// 核心构造器 spec 安装（`BuiltinWorld` P 字段槽位）：global 槽既有原位更新、
/// 无槽新开（描述符 { writable:true, enumerable:false, configurable:true }），
/// 构造器面装 native 函数项、形参个数与 `length`（描述符 {f,f,t}）。
pub fn install_core_ctor_slot(env: BindEnv<'_>, global: &mut JsObject, slot: BuiltinCtorSlot) {
    for spec in vm_builtin_registry().by_target(BuiltinTarget::GlobalConstructor) {
        if spec.ctor_slot != slot {
            continue;
        }
        if !CORE_CTOR_SLOTS.contains(&spec.ctor_slot) {
            continue;
        }
        let ctor_ptr = domain_ptrs(env, spec.ctor_slot).0;
        let si = env.string_forge().intern(spec.name).0;
        let val = JsValue::from_js_object(ctor_ptr);
        if upsert_named_value(global, env.shape_forge(), si, val, PropAttributes::new(true, false, true), false) {
            global.bump_generation();
        }
        let ctor = unsafe { &mut *ctor_ptr };
        configure_native_constructor(ctor, spec.fn_ptr, spec.nargs);
        let length_si = env.string_forge().intern("length").0;
        append_data_prop(
            ctor,
            env.shape_forge(),
            length_si,
            JsValue::int(spec.nargs as i32),
            PropAttributes::new(false, false, true),
            true,
        );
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
        if !ERROR_SUBTYPE_SLOTS.contains(&spec.ctor_slot) {
            continue;
        }
        let proto_ptr = domain_ptrs(env, spec.ctor_slot).1;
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
        upsert_named_value(proto, sh, si_constructor, ctor_val, PropAttributes::new(true, false, true), true);
        // 全局子类型构造器槽位既有槽原位更新，无槽时开新槽；描述符非枚举。
        if upsert_named_value(global, sh, name_si, ctor_val, PropAttributes::new(true, false, true), true) {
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

/// 核心构造器槽位名单（install_core_ctor_slot 消费；其余 GlobalConstructor
/// spec 槽位不在本表，跳过）。
const CORE_CTOR_SLOTS: [BuiltinCtorSlot; 13] = [
    BuiltinCtorSlot::ObjectConstructor,
    BuiltinCtorSlot::FunctionConstructor,
    BuiltinCtorSlot::ErrorConstructor,
    BuiltinCtorSlot::ArrayConstructor,
    BuiltinCtorSlot::MapConstructor,
    BuiltinCtorSlot::SetConstructor,
    BuiltinCtorSlot::DateConstructor,
    BuiltinCtorSlot::EventConstructor,
    BuiltinCtorSlot::MessageEventConstructor,
    BuiltinCtorSlot::ErrorEventConstructor,
    BuiltinCtorSlot::CustomEventConstructor,
    BuiltinCtorSlot::MessageChannelConstructor,
    BuiltinCtorSlot::BroadcastChannelConstructor,
];

/// Error 子类型槽位名单（install_error_subtype_ctor_specs 消费，原型槽经
/// ctor_domain_rows 查询）。
const ERROR_SUBTYPE_SLOTS: [BuiltinCtorSlot; 7] = [
    BuiltinCtorSlot::TypeErrorConstructor,
    BuiltinCtorSlot::ReferenceErrorConstructor,
    BuiltinCtorSlot::RangeErrorConstructor,
    BuiltinCtorSlot::SyntaxErrorConstructor,
    BuiltinCtorSlot::URIErrorConstructor,
    BuiltinCtorSlot::EvalErrorConstructor,
    BuiltinCtorSlot::SuppressedErrorConstructor,
];

/// 构造器域单表：(槽位, 构造器/对象槽, 原型槽, global 名)。域指针、global 名、
/// 核心构造器与 Error 子类型槽位查询都从本表生成；不在表内的槽位不属于
/// 构造器/原型域。单例（Math/JSON/Atomics/Temporal/Intl）无原型面，原型槽置 null。
macro_rules! ctor_domain_rows {
    ($world:expr) => {
        [
            (
                BuiltinCtorSlot::ObjectConstructor,
                $world.object_constructor.as_ptr() as *mut JsObject,
                $world.object_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::FunctionConstructor,
                $world.function_constructor.as_ptr() as *mut JsObject,
                $world.function_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::ErrorConstructor,
                $world.error_constructor.as_ptr() as *mut JsObject,
                $world.error_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::TypeErrorConstructor,
                std::ptr::null_mut(),
                $world.type_error_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::ReferenceErrorConstructor,
                std::ptr::null_mut(),
                $world.reference_error_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::RangeErrorConstructor,
                std::ptr::null_mut(),
                $world.range_error_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::SyntaxErrorConstructor,
                std::ptr::null_mut(),
                $world.syntax_error_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::URIErrorConstructor,
                std::ptr::null_mut(),
                $world.uri_error_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::EvalErrorConstructor,
                std::ptr::null_mut(),
                $world.eval_error_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::SuppressedErrorConstructor,
                std::ptr::null_mut(),
                $world.suppressed_error_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::ArrayConstructor,
                $world.array_constructor.as_ptr() as *mut JsObject,
                $world.array_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::MapConstructor,
                $world.map_constructor.as_ptr() as *mut JsObject,
                $world.map_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::SetConstructor,
                $world.set_constructor.as_ptr() as *mut JsObject,
                $world.set_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::NumberConstructor,
                $world.number_constructor.as_ptr() as *mut JsObject,
                $world.number_proto.as_ptr() as *mut JsObject,
                Some("Number"),
            ),
            (
                BuiltinCtorSlot::BigIntConstructor,
                $world.bigint_constructor.as_ptr() as *mut JsObject,
                $world.bigint_proto.as_ptr() as *mut JsObject,
                Some("BigInt"),
            ),
            (
                BuiltinCtorSlot::BooleanConstructor,
                $world.boolean_constructor.as_ptr() as *mut JsObject,
                $world.boolean_proto.as_ptr() as *mut JsObject,
                Some("Boolean"),
            ),
            (
                BuiltinCtorSlot::SymbolConstructor,
                $world.symbol_constructor.as_ptr() as *mut JsObject,
                $world.symbol_proto.as_ptr() as *mut JsObject,
                Some("Symbol"),
            ),
            (
                BuiltinCtorSlot::StringConstructor,
                $world.string_constructor.as_ptr() as *mut JsObject,
                $world.string_proto.as_ptr() as *mut JsObject,
                Some("String"),
            ),
            (
                BuiltinCtorSlot::RegExpConstructor,
                $world.regexp_constructor.as_ptr() as *mut JsObject,
                $world.regexp_proto.as_ptr() as *mut JsObject,
                Some("RegExp"),
            ),
            (
                BuiltinCtorSlot::DateConstructor,
                $world.date_constructor.as_ptr() as *mut JsObject,
                $world.date_proto.as_ptr() as *mut JsObject,
                Some("Date"),
            ),
            (
                BuiltinCtorSlot::ArrayBufferConstructor,
                $world.array_buffer_constructor.as_ptr() as *mut JsObject,
                $world.array_buffer_proto.as_ptr() as *mut JsObject,
                Some("ArrayBuffer"),
            ),
            (
                BuiltinCtorSlot::SharedArrayBufferConstructor,
                $world.shared_array_buffer_constructor.as_ptr() as *mut JsObject,
                $world.shared_array_buffer_proto.as_ptr() as *mut JsObject,
                Some("SharedArrayBuffer"),
            ),
            (
                BuiltinCtorSlot::DataViewConstructor,
                $world.data_view_constructor.as_ptr() as *mut JsObject,
                $world.data_view_proto.as_ptr() as *mut JsObject,
                Some("DataView"),
            ),
            (
                BuiltinCtorSlot::TypedArrayAbstractConstructor,
                $world.typed_array_constructor.as_ptr() as *mut JsObject,
                $world.typed_array_proto.as_ptr() as *mut JsObject,
                Some("TypedArray"),
            ),
            (
                BuiltinCtorSlot::Int8ArrayConstructor,
                $world.int8array_constructor.as_ptr() as *mut JsObject,
                $world.int8array_proto.as_ptr() as *mut JsObject,
                Some("Int8Array"),
            ),
            (
                BuiltinCtorSlot::Uint8ArrayConstructor,
                $world.uint8array_constructor.as_ptr() as *mut JsObject,
                $world.uint8array_proto.as_ptr() as *mut JsObject,
                Some("Uint8Array"),
            ),
            (
                BuiltinCtorSlot::Uint8ClampedArrayConstructor,
                $world.uint8clampedarray_constructor.as_ptr() as *mut JsObject,
                $world.uint8clampedarray_proto.as_ptr() as *mut JsObject,
                Some("Uint8ClampedArray"),
            ),
            (
                BuiltinCtorSlot::Int16ArrayConstructor,
                $world.int16array_constructor.as_ptr() as *mut JsObject,
                $world.int16array_proto.as_ptr() as *mut JsObject,
                Some("Int16Array"),
            ),
            (
                BuiltinCtorSlot::Uint16ArrayConstructor,
                $world.uint16array_constructor.as_ptr() as *mut JsObject,
                $world.uint16array_proto.as_ptr() as *mut JsObject,
                Some("Uint16Array"),
            ),
            (
                BuiltinCtorSlot::Int32ArrayConstructor,
                $world.int32array_constructor.as_ptr() as *mut JsObject,
                $world.int32array_proto.as_ptr() as *mut JsObject,
                Some("Int32Array"),
            ),
            (
                BuiltinCtorSlot::Uint32ArrayConstructor,
                $world.uint32array_constructor.as_ptr() as *mut JsObject,
                $world.uint32array_proto.as_ptr() as *mut JsObject,
                Some("Uint32Array"),
            ),
            (
                BuiltinCtorSlot::Float32ArrayConstructor,
                $world.float32array_constructor.as_ptr() as *mut JsObject,
                $world.float32array_proto.as_ptr() as *mut JsObject,
                Some("Float32Array"),
            ),
            (
                BuiltinCtorSlot::Float64ArrayConstructor,
                $world.float64array_constructor.as_ptr() as *mut JsObject,
                $world.float64array_proto.as_ptr() as *mut JsObject,
                Some("Float64Array"),
            ),
            (
                BuiltinCtorSlot::BigInt64ArrayConstructor,
                $world.bigint64array_constructor.as_ptr() as *mut JsObject,
                $world.bigint64array_proto.as_ptr() as *mut JsObject,
                Some("BigInt64Array"),
            ),
            (
                BuiltinCtorSlot::BigUint64ArrayConstructor,
                $world.biguint64array_constructor.as_ptr() as *mut JsObject,
                $world.biguint64array_proto.as_ptr() as *mut JsObject,
                Some("BigUint64Array"),
            ),
            (
                BuiltinCtorSlot::MathObject,
                $world.math_object.as_ptr() as *mut JsObject,
                std::ptr::null_mut(),
                None,
            ),
            (
                BuiltinCtorSlot::JsonObject,
                $world.json_object.as_ptr() as *mut JsObject,
                std::ptr::null_mut(),
                None,
            ),
            (
                BuiltinCtorSlot::AtomicsObject,
                $world.atomics_object.as_ptr() as *mut JsObject,
                std::ptr::null_mut(),
                None,
            ),
            (
                BuiltinCtorSlot::TemporalObject,
                $world.temporal_object.as_ptr() as *mut JsObject,
                std::ptr::null_mut(),
                None,
            ),
            (
                BuiltinCtorSlot::TemporalNowObject,
                $world.temporal_now_object.as_ptr() as *mut JsObject,
                std::ptr::null_mut(),
                None,
            ),
            (
                BuiltinCtorSlot::TemporalInstantConstructor,
                $world.instant_constructor.as_ptr() as *mut JsObject,
                $world.instant_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::TemporalZonedDateTimeConstructor,
                $world.zoned_date_time_constructor.as_ptr() as *mut JsObject,
                $world.zoned_date_time_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::TemporalPlainDateConstructor,
                $world.plain_date_constructor.as_ptr() as *mut JsObject,
                $world.plain_date_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::TemporalPlainTimeConstructor,
                $world.plain_time_constructor.as_ptr() as *mut JsObject,
                $world.plain_time_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::TemporalPlainDateTimeConstructor,
                $world.plain_date_time_constructor.as_ptr() as *mut JsObject,
                $world.plain_date_time_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::TemporalDurationConstructor,
                $world.duration_constructor.as_ptr() as *mut JsObject,
                $world.duration_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::TemporalPlainMonthDayConstructor,
                $world.plain_month_day_constructor.as_ptr() as *mut JsObject,
                $world.plain_month_day_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::TemporalPlainYearMonthConstructor,
                $world.plain_year_month_constructor.as_ptr() as *mut JsObject,
                $world.plain_year_month_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::IntlObject,
                $world.intl_object.as_ptr() as *mut JsObject,
                std::ptr::null_mut(),
                None,
            ),
            (
                BuiltinCtorSlot::IntlNumberFormatConstructor,
                $world.number_format_constructor.as_ptr() as *mut JsObject,
                $world.number_format_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::IntlDateTimeFormatConstructor,
                $world.date_time_format_constructor.as_ptr() as *mut JsObject,
                $world.date_time_format_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::IntlCollatorConstructor,
                $world.collator_constructor.as_ptr() as *mut JsObject,
                $world.collator_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::IntlPluralRulesConstructor,
                $world.plural_rules_constructor.as_ptr() as *mut JsObject,
                $world.plural_rules_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::IntlListFormatConstructor,
                $world.list_format_constructor.as_ptr() as *mut JsObject,
                $world.list_format_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::IntlRelativeTimeFormatConstructor,
                $world.relative_time_format_constructor.as_ptr() as *mut JsObject,
                $world.relative_time_format_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::IntlDisplayNamesConstructor,
                $world.display_names_constructor.as_ptr() as *mut JsObject,
                $world.display_names_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::IntlSegmenterConstructor,
                $world.segmenter_constructor.as_ptr() as *mut JsObject,
                $world.segmenter_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::IntlLocaleConstructor,
                $world.locale_constructor.as_ptr() as *mut JsObject,
                $world.locale_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::IntlDurationFormatConstructor,
                $world.duration_format_constructor.as_ptr() as *mut JsObject,
                $world.duration_format_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::EventConstructor,
                $world.event_constructor.as_ptr() as *mut JsObject,
                $world.event_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::MessageEventConstructor,
                $world.message_event_constructor.as_ptr() as *mut JsObject,
                $world.message_event_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::ErrorEventConstructor,
                $world.error_event_constructor.as_ptr() as *mut JsObject,
                $world.error_event_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::CustomEventConstructor,
                $world.custom_event_constructor.as_ptr() as *mut JsObject,
                $world.custom_event_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::EventTargetProto,
                $world.event_target_proto.as_ptr() as *mut JsObject,
                $world.event_target_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::MessageChannelConstructor,
                $world.message_channel_constructor.as_ptr() as *mut JsObject,
                $world.message_port_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::BroadcastChannelConstructor,
                $world.broadcast_channel_constructor.as_ptr() as *mut JsObject,
                $world.broadcast_channel_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::DisposableStackProto,
                $world.disposable_stack_proto.as_ptr() as *mut JsObject,
                $world.disposable_stack_proto.as_ptr() as *mut JsObject,
                None,
            ),
            (
                BuiltinCtorSlot::AsyncDisposableStackProto,
                $world.async_disposable_stack_proto.as_ptr() as *mut JsObject,
                $world.async_disposable_stack_proto.as_ptr() as *mut JsObject,
                None,
            ),
        ]
    };
}

/// 构造器/原型/单例槽位的对象指针（Math/JSON/Atomics 单例无原型面，返回 null）。
fn domain_ptrs(env: BindEnv<'_>, slot: BuiltinCtorSlot) -> (*mut JsObject, *mut JsObject) {
    let world = env.world();
    for (s, ctor_ptr, proto_ptr, _) in ctor_domain_rows!(world) {
        if s == slot {
            return (ctor_ptr, proto_ptr);
        }
    }
    panic!("domain_ptrs: 槽位不属于构造器/原型域表");
}

/// 构造器域的 global 名槽安装：既有槽原位更新、无槽新开，描述符
/// { writable:true, enumerable:false, configurable:true }。
pub fn install_ctor_global_name(env: BindEnv<'_>, global: &mut JsObject, slot: BuiltinCtorSlot) {
    let world = env.world();
    let (ctor_ptr, name) = ctor_domain_rows!(world)
        .into_iter()
        .find(|(s, _, _, _)| *s == slot)
        .and_then(|(_, ctor_ptr, _, name)| name.map(|name| (ctor_ptr, name)))
        .unwrap_or_else(|| panic!("install_ctor_global_name: 槽位无构造器 global 名"));
    bind_global_value(env.core, global, name, JsValue::from_js_object(ctor_ptr));
}

/// 构造器 `length` 属性安装：值 `nargs`，描述符 { writable:false,
/// enumerable:false, configurable:true }。
pub fn install_ctor_length(env: BindEnv<'_>, ctor: &mut JsObject, nargs: u8) {
    let length_si = env.string_forge().intern("length").0;
    append_data_prop(
        ctor,
        env.shape_forge(),
        length_si,
        JsValue::int(nargs as i32),
        PropAttributes::new(false, false, true),
        true,
    );
}

/// 构造器/单例命名方法 spec 安装（表序即安装顺序）。
pub fn install_ctor_methods(env: BindEnv<'_>, target: &mut JsObject, slot: BuiltinCtorSlot) {
    let mut bindings: Vec<(&'static str, *const (), u8)> = Vec::new();
    for spec in vm_builtin_registry().specs_for(BuiltinTarget::CtorMethod, slot) {
        bindings.push((spec.name, spec.fn_ptr, spec.nargs));
    }
    apply_binding_table(env, target, &bindings);
}

/// 原型命名方法 spec 安装（表序即安装顺序）：名槽已存在则跳过（kernel 方法表
/// 先行的域防重复槽），重复经过由 wrapper 复用键收敛。
pub fn install_proto_methods(env: BindEnv<'_>, proto: &mut JsObject, slot: BuiltinCtorSlot) {
    let mut bindings: Vec<(&'static str, *const (), u8)> = Vec::new();
    for spec in vm_builtin_registry().specs_for(BuiltinTarget::ProtoMethod, slot) {
        let si = env.string_forge().intern(spec.name).0;
        if env.shape_forge().lookup_position(proto.shape_id(), si).is_some() {
            continue;
        }
        bindings.push((spec.name, spec.fn_ptr, spec.nargs));
    }
    apply_binding_table(env, proto, &bindings);
}

/// 构造器/单例常量数据属性 spec 安装：描述符 { writable:false,
/// enumerable:false, configurable:false }，值按类型标签取 f64/i32。
pub fn install_ctor_consts(env: BindEnv<'_>, target: &mut JsObject, slot: BuiltinCtorSlot) {
    for spec in vm_builtin_registry().specs_for(BuiltinTarget::CtorConst, slot) {
        let value = match spec.const_value {
            BuiltinConstValue::Float(v) => JsValue::float(v),
            BuiltinConstValue::Int(v) => JsValue::int(v),
            BuiltinConstValue::None => continue,
        };
        let si = env.string_forge().intern(spec.name).0;
        append_data_prop(target, env.shape_forge(), si, value, PropAttributes::new(false, false, false), true);
    }
}

/// 原型 well-known 符号方法 spec 安装（键按 realm 编号与符号 id 编码）。
pub fn install_proto_symbol_methods(env: BindEnv<'_>, proto: &mut JsObject, slot: BuiltinCtorSlot) {
    for spec in vm_builtin_registry().specs_for(BuiltinTarget::ProtoSymbolMethod, slot) {
        bind_well_known_method(env, proto, spec.symbol_id, spec.name, spec.fn_ptr, spec.nargs);
    }
}

/// 原型字符串键访问器 spec 安装：字符串键 getter（set 恒 undefined）→ get+set
/// 对（表序即安装顺序）。
pub fn install_proto_accessors(env: BindEnv<'_>, proto: &mut JsObject, slot: BuiltinCtorSlot) {
    for spec in vm_builtin_registry().specs_for(BuiltinTarget::ProtoAccessorGetter, slot) {
        bind_accessor_getter(env, proto, spec.name, spec.fn_ptr);
    }
    for spec in vm_builtin_registry().specs_for(BuiltinTarget::ProtoAccessorGetset, slot) {
        let key = env.string_forge().intern(spec.name).0;
        bind_accessor_getset(
            env,
            proto,
            key,
            &format!("get {}", spec.name),
            &format!("set {}", spec.name),
            spec.fn_ptr,
            spec.fn_ptr2,
        );
    }
}

/// 原型 well-known 符号访问器 getter spec 安装（键按 realm 编号与符号 id 编码，
/// set 恒 undefined）。
pub fn install_proto_symbol_getters(env: BindEnv<'_>, proto: &mut JsObject, slot: BuiltinCtorSlot) {
    for spec in vm_builtin_registry().specs_for(BuiltinTarget::ProtoSymbolGetter, slot) {
        let key = encode_symbol_key(env.realm_id, spec.symbol_id);
        bind_accessor_getter_key(env, proto, key, spec.name, spec.fn_ptr);
    }
}

/// 构造器访问器 spec 安装：get+set 对（表序）→ 字符串键 getter → well-known
/// 符号 getter（表序即安装顺序）。
pub fn install_ctor_accessors(env: BindEnv<'_>, ctor: &mut JsObject, slot: BuiltinCtorSlot) {
    let sf = env.string_forge();
    for spec in vm_builtin_registry().specs_for(BuiltinTarget::CtorAccessorGetset, slot) {
        let key = sf.intern(spec.name).0;
        bind_accessor_getset(
            env,
            ctor,
            key,
            &format!("get {}", spec.name),
            &format!("set {}", spec.name),
            spec.fn_ptr,
            spec.fn_ptr2,
        );
    }
    for spec in vm_builtin_registry().specs_for(BuiltinTarget::CtorAccessorGetter, slot) {
        bind_accessor_getter(env, ctor, spec.name, spec.fn_ptr);
    }
    for spec in vm_builtin_registry().specs_for(BuiltinTarget::CtorSymbolGetter, slot) {
        let key = encode_symbol_key(env.realm_id, spec.symbol_id);
        bind_accessor_getter_key(env, ctor, key, spec.name, spec.fn_ptr);
    }
}

/// global 单例对象槽位 spec 安装（Math/JSON）。
pub fn install_global_value_specs(env: BindEnv<'_>, global: &mut JsObject, slot: BuiltinCtorSlot) {
    for spec in vm_builtin_registry().specs_for(BuiltinTarget::GlobalValue, slot) {
        let (obj_ptr, _) = domain_ptrs(env, slot);
        bind_global_value(env.core, global, spec.name, JsValue::from_js_object(obj_ptr));
    }
}

/// global 普通函数按名幂等安装（名槽已存在则跳过）：供 Number 写回等局部依赖
/// 使用，不铺全表。
pub fn install_global_functions_by_name(env: BindEnv<'_>, global: &mut JsObject, names: &[&str]) {
    let mut bindings: Vec<(&'static str, *const (), u8)> = Vec::new();
    for name in names {
        let Some(spec) = vm_builtin_registry()
            .by_target(BuiltinTarget::GlobalFunction)
            .find(|s| s.name == *name)
        else {
            continue;
        };
        let si = env.string_forge().intern(spec.name).0;
        if env.shape_forge().lookup_position(global.shape_id(), si).is_some() {
            continue;
        }
        bindings.push((spec.name, spec.fn_ptr, spec.nargs));
    }
    apply_binding_table(env, global, &bindings);
}

/// 按 (target, ctor_slot) 收集 `(name, fn_ptr, nargs)` 安装表（表序即注册表序）。
pub fn table_for(target: BuiltinTarget, slot: BuiltinCtorSlot) -> Vec<(&'static str, *const (), u8)> {
    vm_builtin_registry()
        .by_target(target)
        .filter(|s| s.ctor_slot == slot)
        .map(|s| (s.name, s.fn_ptr, s.nargs))
        .collect()
}

/// 取某槽位 global 构造器 spec 的 native 函数项指针（无则 null）。
pub fn ctor_fn_for(slot: BuiltinCtorSlot) -> *const () {
    vm_builtin_registry()
        .specs_for(BuiltinTarget::GlobalConstructor, slot)
        .next()
        .map_or(std::ptr::null(), |s| s.fn_ptr)
}

/// 按 (target, ctor_slot, 名称) 取 spec 的 native 函数项指针：kernel 方法表
/// 填表用；注册表缺名直接 panic，防静默空指针。
pub fn spec_fn_ptr(target: BuiltinTarget, slot: BuiltinCtorSlot, name: &str) -> *const () {
    vm_builtin_registry()
        .specs()
        .iter()
        .find(|s| s.target == target && s.ctor_slot == slot && s.name == name)
        .map_or_else(|| panic!("spec_fn_ptr: 注册表无 {name:?} spec（target {target:?}）"), |s| s.fn_ptr)
}

/// Array 方法 39 项字段名单表：(spec 名, 字段赋值)。构造器静态方法
/// （isArray/from/of）与原型方法共用；表外名不填。
macro_rules! array_method_field {
    ($m:ident, $name:expr, $ptr:expr) => {
        match $name {
            "isArray" => $m.is_array = $ptr,
            "from" => $m.from = $ptr,
            "of" => $m.of = $ptr,
            "push" => $m.push = $ptr,
            "pop" => $m.pop = $ptr,
            "slice" => $m.slice = $ptr,
            "splice" => $m.splice = $ptr,
            "concat" => $m.concat = $ptr,
            "join" => $m.join = $ptr,
            "indexOf" => $m.index_of = $ptr,
            "includes" => $m.includes = $ptr,
            "reverse" => $m.reverse = $ptr,
            "forEach" => $m.for_each = $ptr,
            "map" => $m.map = $ptr,
            "filter" => $m.filter = $ptr,
            "reduce" => $m.reduce = $ptr,
            "find" => $m.find = $ptr,
            "some" => $m.some = $ptr,
            "every" => $m.every = $ptr,
            "flat" => $m.flat = $ptr,
            "flatMap" => $m.flat_map = $ptr,
            "shift" => $m.shift = $ptr,
            "unshift" => $m.unshift = $ptr,
            "fill" => $m.fill = $ptr,
            "copyWithin" => $m.copy_within = $ptr,
            "at" => $m.at = $ptr,
            "lastIndexOf" => $m.last_index_of = $ptr,
            "findIndex" => $m.find_index = $ptr,
            "findLast" => $m.find_last = $ptr,
            "reduceRight" => $m.reduce_right = $ptr,
            "sort" => $m.sort = $ptr,
            "values" => $m.values = $ptr,
            "entries" => $m.entries = $ptr,
            "keys" => $m.keys = $ptr,
            "findLastIndex" => $m.find_last_index = $ptr,
            "toSorted" => $m.to_sorted = $ptr,
            "toReversed" => $m.to_reversed = $ptr,
            "toSpliced" => $m.to_spliced = $ptr,
            "with" => $m.with_method = $ptr,
            _ => {}
        }
    };
}

/// 从注册表 spec 组装 kernel `ArrayMethods`：构造器静态方法按名填 `is_array`/
/// `from`/`of`，原型方法按名填其余 36 字段；`toString`/`toSource` 不进表。
fn array_methods_from_specs() -> oxide_kernel::builtin::ArrayMethods {
    use oxide_kernel::builtin::ArrayMethods;
    let mut m = ArrayMethods {
        is_array: std::ptr::null(),
        from: std::ptr::null(),
        of: std::ptr::null(),
        push: std::ptr::null(),
        pop: std::ptr::null(),
        slice: std::ptr::null(),
        splice: std::ptr::null(),
        concat: std::ptr::null(),
        join: std::ptr::null(),
        index_of: std::ptr::null(),
        includes: std::ptr::null(),
        reverse: std::ptr::null(),
        for_each: std::ptr::null(),
        map: std::ptr::null(),
        filter: std::ptr::null(),
        reduce: std::ptr::null(),
        find: std::ptr::null(),
        some: std::ptr::null(),
        every: std::ptr::null(),
        flat: std::ptr::null(),
        flat_map: std::ptr::null(),
        shift: std::ptr::null(),
        unshift: std::ptr::null(),
        fill: std::ptr::null(),
        copy_within: std::ptr::null(),
        at: std::ptr::null(),
        last_index_of: std::ptr::null(),
        find_index: std::ptr::null(),
        find_last: std::ptr::null(),
        reduce_right: std::ptr::null(),
        sort: std::ptr::null(),
        values: std::ptr::null(),
        entries: std::ptr::null(),
        keys: std::ptr::null(),
        find_last_index: std::ptr::null(),
        to_sorted: std::ptr::null(),
        to_reversed: std::ptr::null(),
        to_spliced: std::ptr::null(),
        with_method: std::ptr::null(),
    };
    let slot = BuiltinCtorSlot::ArrayConstructor;
    for spec in vm_builtin_registry().specs_for(BuiltinTarget::CtorMethod, slot) {
        array_method_field!(m, spec.name, spec.fn_ptr);
    }
    for spec in vm_builtin_registry().specs_for(BuiltinTarget::ArrayProtoMethod, slot) {
        array_method_field!(m, spec.name, spec.fn_ptr);
    }
    m
}

/// Array 构造器、原型方法、@@iterator 别名、global 槽与 species 访问器安装。
///
/// kernel `bind_array_methods` 路径保留（36 原型方法 + 3 静态方法 + @@iterator）；
/// toString/toSource 补装后把 toString 描述符改可写；global 槽经
/// `install_core_ctor_slot`（length 1）。
pub fn install_array(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::ArrayConstructor;
    let world = env.world();
    let ctor_ptr = world.array_constructor.as_ptr() as *mut JsObject;
    let proto_ptr = world.array_proto.as_ptr() as *mut JsObject;
    let proto = unsafe { &mut *proto_ptr };

    let methods = array_methods_from_specs();
    oxide_kernel::builtin::BuiltinWorld::bind_array_methods(kernel_env(env), &methods, env.realm_id);

    // toString/toSource/toLocaleString 补装（kernel 表外）。
    let mut bindings: Vec<(&'static str, *const (), u8)> = Vec::new();
    for spec in vm_builtin_registry().by_target(BuiltinTarget::ArrayProtoMethod) {
        if matches!(spec.name, "toString" | "toSource" | "toLocaleString") {
            bindings.push((spec.name, spec.fn_ptr, spec.nargs));
        }
    }
    apply_binding_table(env, proto, &bindings);
    // 内置原型方法不可枚举：toString 改可写描述符 {w:true, f:false, t:true}。
    let si = env.string_forge().intern("toString").0;
    if let Some(pos) = env.shape_forge().lookup_position(proto.shape_id(), si) {
        proto.set_data_meta(pos, PropAttributes::new(true, false, true));
    }
    // Array.prototype[@@iterator] 与 values 共享同一函数对象（kernel 已绑，原位更新）。
    bind_well_known_method_alias(env.core, proto, "values", 0, env.realm_id);
    // global 槽 + 构造器面（length 1）。
    install_core_ctor_slot(env, global, slot);
    // Array[Symbol.species] 访问器（getter 返回 receiver）。
    install_ctor_accessors(env, unsafe { &mut *ctor_ptr }, slot);
}

/// Map 构造器、原型方法、@@iterator 别名、size、species、groupBy 与 global 槽安装。
///
/// 最终 length 0：`configure_native_constructor(…, 1)` 先行，`install_core_ctor_slot`
/// 以 global 构造器 spec（nargs 0）收尾覆盖。
pub fn install_map(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::MapConstructor;
    let world = env.world();
    let ctor_ptr = world.map_constructor.as_ptr() as *mut JsObject;
    let ctor = unsafe { &mut *ctor_ptr };
    let proto_ptr = world.map_proto.as_ptr() as *mut JsObject;
    let proto = unsafe { &mut *proto_ptr };

    configure_native_constructor(ctor, ctor_fn_for(slot), 1);
    apply_binding_table(env, proto, &table_for(BuiltinTarget::MapProtoMethod, slot));
    // Map 的 @@iterator 是 entries 的同一函数对象。
    bind_well_known_method_alias(env.core, proto, "entries", 0, env.realm_id);
    // size 访问器 getter。
    let size_fn = vm_builtin_registry()
        .specs_for(BuiltinTarget::ProtoAccessorGetter, slot)
        .next()
        .map_or(std::ptr::null(), |s| s.fn_ptr);
    bind_accessor_getter(env, proto, "size", size_fn);
    // Map[Symbol.species] 访问器（复用 array_species_get）。
    let species_fn = vm_builtin_registry()
        .specs_for(BuiltinTarget::CtorSymbolGetter, slot)
        .next()
        .map_or(std::ptr::null(), |s| s.fn_ptr);
    bind_accessor_getter_key(
        env,
        ctor,
        encode_symbol_key(env.realm_id, oxide_types::private_key::WELL_KNOWN_SYMBOL_SPECIES),
        "get [Symbol.species]",
        species_fn,
    );
    // Map.groupBy 静态方法。
    apply_binding_table(env, ctor, &table_for(BuiltinTarget::CtorMethod, slot));
    // global 槽 + 构造器面（length 0）。
    install_core_ctor_slot(env, global, slot);
}

/// Set 构造器、原型方法、keys/@@iterator 别名、size、species 与 global 槽安装。
///
/// 最终 length 0：同 Map，`install_core_ctor_slot` 以 nargs 0 收尾。
pub fn install_set(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::SetConstructor;
    let world = env.world();
    let ctor_ptr = world.set_constructor.as_ptr() as *mut JsObject;
    let ctor = unsafe { &mut *ctor_ptr };
    let proto_ptr = world.set_proto.as_ptr() as *mut JsObject;
    let proto = unsafe { &mut *proto_ptr };

    configure_native_constructor(ctor, ctor_fn_for(slot), 1);
    apply_binding_table(env, proto, &table_for(BuiltinTarget::SetProtoMethod, slot));
    // keys 与 @@iterator 均复制 values 的函数对象。
    bind_method_alias(env.core, proto, "values", "keys");
    bind_well_known_method_alias(env.core, proto, "values", 0, env.realm_id);
    // size 访问器 getter。
    let size_fn = vm_builtin_registry()
        .specs_for(BuiltinTarget::ProtoAccessorGetter, slot)
        .next()
        .map_or(std::ptr::null(), |s| s.fn_ptr);
    bind_accessor_getter(env, proto, "size", size_fn);
    // Set[Symbol.species] 访问器（复用 array_species_get）。
    let species_fn = vm_builtin_registry()
        .specs_for(BuiltinTarget::CtorSymbolGetter, slot)
        .next()
        .map_or(std::ptr::null(), |s| s.fn_ptr);
    bind_accessor_getter_key(
        env,
        ctor,
        encode_symbol_key(env.realm_id, oxide_types::private_key::WELL_KNOWN_SYMBOL_SPECIES),
        "get [Symbol.species]",
        species_fn,
    );
    // global 槽 + 构造器面（length 0）。
    install_core_ctor_slot(env, global, slot);
}

/// Iterator 构造器（Box 自建）与静态方法安装：`bind_iterator`（初始化）与
/// `bind_iterator_global`（dirty reset）共用，防两处漂移。
pub fn install_iterator_ctor(env: BindEnv<'_>, global: &mut JsObject) {
    use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
    let function_proto = env.world().function_proto.as_ptr() as *mut JsObject;
    let mut iterator = Box::new(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(function_proto)));
    iterator.set_function(true);
    configure_native_constructor(&mut iterator, ctor_fn_for(BuiltinCtorSlot::IteratorConstructor), 0);
    bind_iterator_ctor_identity(env.core, &mut iterator);
    bind_iterator_function_prototype(env, &mut iterator);
    apply_binding_table(
        env,
        &mut iterator,
        &table_for(BuiltinTarget::IteratorStaticMethod, BuiltinCtorSlot::IteratorConstructor),
    );
    let iterator_ptr = Box::into_raw(iterator);
    env.world().track_leaked_object(iterator_ptr);
    bind_global_value(env.core, global, "Iterator", JsValue::from_js_object(iterator_ptr));
}

/// 取 %IteratorPrototype% 某命名方法的注册表函数项指针（无则 null）。
pub fn iterator_proto_method_fn(name: &str) -> *const () {
    vm_builtin_registry()
        .by_target(BuiltinTarget::ProtoMethod)
        .find(|s| s.ctor_slot == BuiltinCtorSlot::IteratorConstructor && s.name == name)
        .map_or(std::ptr::null(), |s| s.fn_ptr)
}

/// 取 %IteratorPrototype% 某 well-known 符号方法的注册表函数项指针（无则 null）。
pub fn iterator_proto_symbol_fn(well_known_id: u32) -> *const () {
    vm_builtin_registry()
        .by_target(BuiltinTarget::ProtoSymbolMethod)
        .find(|s| s.ctor_slot == BuiltinCtorSlot::IteratorConstructor && s.symbol_id == well_known_id)
        .map_or(std::ptr::null(), |s| s.fn_ptr)
}

/// 构造器 native 函数面与 `length` 安装：按 GlobalConstructor spec 的
/// `native_nargs` configure，`length` 值取 `nargs`（描述符 {f,f,t}）。
pub fn install_ctor_fn_length(env: BindEnv<'_>, ctor: &mut JsObject, slot: BuiltinCtorSlot) {
    let spec = vm_builtin_registry()
        .by_target(BuiltinTarget::GlobalConstructor)
        .find(|s| s.ctor_slot == slot)
        .expect("install_ctor_fn_length: 槽位无构造器 spec");
    configure_native_constructor(ctor, spec.fn_ptr, spec.native_nargs);
    install_ctor_length(env, ctor, spec.nargs);
}

/// well-known 符号数据属性安装：值为 `name` 内串的 perm_string，描述符
/// {f,f,t}；重复经过持续追加符号槽（与手写 bind_well_known_data_property 路径一致）。
pub fn install_symbol_tags(env: BindEnv<'_>, target: &mut JsObject, slot: BuiltinCtorSlot) {
    for spec in vm_builtin_registry().by_target(BuiltinTarget::SymbolDataProp) {
        if spec.ctor_slot != slot {
            continue;
        }
        let si = env.string_forge().intern(spec.name).0;
        let value = JsValue::perm_string(env.string_forge().string_ptr(si));
        bind_well_known_data_property(
            env.core,
            target,
            spec.symbol_id,
            value,
            PropAttributes::new(false, false, true),
            env.realm_id,
        );
    }
}

/// 命名空间成员槽安装：成员对象取 `domain_ptrs(slot)` 的构造器/对象槽，
/// 既有槽原位更新、无槽新开（描述符 {w:true, f:false, t:true}）。
pub fn install_namespace_member(env: BindEnv<'_>, ns: &mut JsObject, slot: BuiltinCtorSlot) {
    for spec in vm_builtin_registry().by_target(BuiltinTarget::NamespaceMember) {
        if spec.ctor_slot != slot {
            continue;
        }
        let (obj_ptr, _) = domain_ptrs(env, slot);
        bind_global_value(env.core, ns, spec.name, JsValue::from_js_object(obj_ptr));
    }
}

/// Date 构造器、3 个静态方法、48 个原型方法、@@toPrimitive 与 global 槽安装。
///
/// global 槽与构造器面（length 7）经 `install_core_ctor_slot`；@@toPrimitive
/// 绑定后把描述符改不可写（bind 默认描述符可写，规范为不可写）。
pub fn install_date(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::DateConstructor;
    let ctor_ptr = env.world().date_constructor.as_ptr() as *mut JsObject;
    let ctor = unsafe { &mut *ctor_ptr };
    let proto_ptr = env.world().date_proto.as_ptr() as *mut JsObject;
    let proto = unsafe { &mut *proto_ptr };

    install_core_ctor_slot(env, global, slot);
    install_ctor_methods(env, ctor, slot);
    install_proto_methods(env, proto, slot);
    install_proto_symbol_methods(env, proto, slot);
    let to_prim_key = encode_symbol_key(env.realm_id, oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_PRIMITIVE);
    if let Some(pos) = env.shape_forge().lookup_position(proto.shape_id(), to_prim_key) {
        proto.set_data_meta(pos, PropAttributes::new(false, false, true));
        proto.bump_generation();
    }
}

/// Temporal 命名空间、Temporal.Now 与 8 个构造器域安装（表序即原手工顺序）。
pub fn install_temporal(env: BindEnv<'_>, global: &mut JsObject) {
    let world = env.world();
    let temporal_ptr = world.temporal_object.as_ptr() as *mut JsObject;
    let temporal = unsafe { &mut *temporal_ptr };

    // Temporal.Now：8 个方法与 @@toStringTag。
    let now_ptr = world.temporal_now_object.as_ptr() as *mut JsObject;
    let now = unsafe { &mut *now_ptr };
    install_ctor_methods(env, now, BuiltinCtorSlot::TemporalNowObject);
    install_symbol_tags(env, now, BuiltinCtorSlot::TemporalNowObject);

    install_temporal_ctor(env, BuiltinCtorSlot::TemporalInstantConstructor);
    install_temporal_ctor(env, BuiltinCtorSlot::TemporalZonedDateTimeConstructor);
    install_temporal_ctor(env, BuiltinCtorSlot::TemporalPlainDateConstructor);
    install_temporal_ctor(env, BuiltinCtorSlot::TemporalPlainTimeConstructor);
    install_temporal_ctor(env, BuiltinCtorSlot::TemporalPlainDateTimeConstructor);
    install_temporal_ctor(env, BuiltinCtorSlot::TemporalDurationConstructor);
    install_temporal_ctor(env, BuiltinCtorSlot::TemporalPlainMonthDayConstructor);
    install_temporal_ctor(env, BuiltinCtorSlot::TemporalPlainYearMonthConstructor);

    // Temporal 命名空间 @@toStringTag、成员槽与 global 槽。
    install_symbol_tags(env, temporal, BuiltinCtorSlot::TemporalObject);
    for member in [
        BuiltinCtorSlot::TemporalNowObject,
        BuiltinCtorSlot::TemporalInstantConstructor,
        BuiltinCtorSlot::TemporalPlainDateConstructor,
        BuiltinCtorSlot::TemporalPlainTimeConstructor,
        BuiltinCtorSlot::TemporalPlainDateTimeConstructor,
        BuiltinCtorSlot::TemporalDurationConstructor,
        BuiltinCtorSlot::TemporalZonedDateTimeConstructor,
        BuiltinCtorSlot::TemporalPlainMonthDayConstructor,
        BuiltinCtorSlot::TemporalPlainYearMonthConstructor,
    ] {
        install_namespace_member(env, temporal, member);
    }
    install_global_value_specs(env, global, BuiltinCtorSlot::TemporalObject);
}

/// 一个 Temporal 构造器域安装：构造器面与 length、静态方法、原型访问器、
/// 原型方法与原型 @@toStringTag。@@toStringTag 在原型方法之后安装
/// （ZonedDateTime 例外，在原型方法之前）。
fn install_temporal_ctor(env: BindEnv<'_>, slot: BuiltinCtorSlot) {
    let (ctor_ptr, proto_ptr) = domain_ptrs(env, slot);
    let ctor = unsafe { &mut *ctor_ptr };
    let proto = unsafe { &mut *proto_ptr };
    install_ctor_fn_length(env, ctor, slot);
    install_ctor_methods(env, ctor, slot);
    install_proto_accessors(env, proto, slot);
    if matches!(slot, BuiltinCtorSlot::TemporalZonedDateTimeConstructor) {
        install_symbol_tags(env, proto, slot);
        install_proto_methods(env, proto, slot);
    } else {
        install_proto_methods(env, proto, slot);
        install_symbol_tags(env, proto, slot);
    }
}

/// Intl 命名空间、10 组构造器/原型对与 global 槽安装（表序即原手工顺序）。
pub fn install_intl(env: BindEnv<'_>, global: &mut JsObject) {
    let world = env.world();
    let intl_ptr = world.intl_object.as_ptr() as *mut JsObject;
    let intl = unsafe { &mut *intl_ptr };

    // Intl 命名空间静态方法与 @@toStringTag。
    install_ctor_methods(env, intl, BuiltinCtorSlot::IntlObject);
    install_symbol_tags(env, intl, BuiltinCtorSlot::IntlObject);

    for slot in [
        BuiltinCtorSlot::IntlNumberFormatConstructor,
        BuiltinCtorSlot::IntlDateTimeFormatConstructor,
        BuiltinCtorSlot::IntlCollatorConstructor,
        BuiltinCtorSlot::IntlPluralRulesConstructor,
        BuiltinCtorSlot::IntlListFormatConstructor,
        BuiltinCtorSlot::IntlRelativeTimeFormatConstructor,
        BuiltinCtorSlot::IntlDisplayNamesConstructor,
        BuiltinCtorSlot::IntlSegmenterConstructor,
        BuiltinCtorSlot::IntlLocaleConstructor,
        BuiltinCtorSlot::IntlDurationFormatConstructor,
    ] {
        install_intl_ctor(env, intl, slot);
    }
    install_global_value_specs(env, global, BuiltinCtorSlot::IntlObject);
}

/// 一组 Intl 构造器/原型对安装：构造器面与 length、supportedLocalesOf、
/// 原型 @@toStringTag 与命名空间成员槽。
fn install_intl_ctor(env: BindEnv<'_>, intl: &mut JsObject, slot: BuiltinCtorSlot) {
    let (ctor_ptr, proto_ptr) = domain_ptrs(env, slot);
    let ctor = unsafe { &mut *ctor_ptr };
    let proto = unsafe { &mut *proto_ptr };
    install_ctor_fn_length(env, ctor, slot);
    install_ctor_methods(env, ctor, slot);
    install_proto_accessors(env, proto, slot);
    install_proto_methods(env, proto, slot);
    install_symbol_tags(env, proto, slot);
    install_namespace_member(env, intl, slot);
}

/// 填一组构造器/原型 P 占位（Event 族、MessageChannel、BroadcastChannel 同型）：
/// 构造器 function 标志、prototype 槽 {f,f,f}、name 槽 {f,f,t}、[[Prototype]] →
/// Function.prototype（裸写幂等）；原型 constructor 槽 {t,f,t}、[[Prototype]] →
/// `proto_chain`（裸写幂等）。槽写全部经 lookup_position 守卫，global-dirty
/// 保留原型重复经过幂等。
fn fill_world_ctor_pair(
    env: BindEnv<'_>, ctor_ptr: *mut JsObject, proto_ptr: *mut JsObject, proto_chain: *mut JsObject, name: &str,
) {
    let world = env.world();
    let sf = env.string_forge();
    let sh = env.shape_forge();
    let ctor = unsafe { &mut *ctor_ptr };
    ctor.set_function(true);
    let si_prototype = sf.intern("prototype").0;
    if sh.lookup_position(ctor.shape_id(), si_prototype).is_none() {
        let shape = sh.make_shape(ctor.shape_id(), si_prototype);
        ctor.set_shape_id(shape);
        let pos = ctor.push_prop(JsValue::from_js_object(proto_ptr));
        ctor.set_data_meta(pos, PropAttributes::new(false, false, false));
        ctor.bump_generation();
    }
    let si_name = sf.intern("name").0;
    if sh.lookup_position(ctor.shape_id(), si_name).is_none() {
        let shape = sh.make_shape(ctor.shape_id(), si_name);
        ctor.set_shape_id(shape);
        ctor.ensure_hash_props()
            .push(JsValue::perm_string(sf.string_ptr(sf.intern(name).0)));
        let pos = ctor.hash_props_vec().map_or(0, |v| v.len() as u32).saturating_sub(1);
        ctor.set_data_meta(pos, PropAttributes::new(false, false, true));
        ctor.bump_generation();
    }
    let fn_proto_val = JsValue::from_js_object(world.function_proto.as_ptr() as *mut JsObject);
    let _ = ctor.set_proto(fn_proto_val);
    let proto = unsafe { &mut *proto_ptr };
    let si_constructor = sf.intern("constructor").0;
    if sh.lookup_position(proto.shape_id(), si_constructor).is_none() {
        let shape = sh.make_shape(proto.shape_id(), si_constructor);
        proto.set_shape_id(shape);
        let pos = proto.push_prop(JsValue::from_js_object(ctor_ptr));
        proto.set_data_meta(pos, PropAttributes::new(true, false, true));
        proto.bump_generation();
    }
    let _ = proto.set_proto(JsValue::from_js_object(proto_chain));
}

/// Event 族原型 getter 逐槽 lookup 守卫安装（global-dirty 保留原型已有槽即跳过）。
fn install_event_proto_getters(env: BindEnv<'_>, proto: &mut JsObject, slot: BuiltinCtorSlot) {
    let sh = env.shape_forge();
    for spec in vm_builtin_registry().by_target(BuiltinTarget::ProtoAccessorGetter) {
        if spec.ctor_slot != slot {
            continue;
        }
        let si = env.string_forge().intern(spec.name).0;
        if sh.lookup_position(proto.shape_id(), si).is_none() {
            bind_accessor_getter(env, proto, spec.name, spec.fn_ptr);
        }
    }
}

/// Event 族四组构造器/原型对、EventTarget 原型与 global 槽安装（表序即原手工
/// 安装顺序）。Event 常量 {t,f,t} 与原型方法/getter 逐槽 lookup 守卫。
pub fn install_event(env: BindEnv<'_>, global: &mut JsObject) {
    let world = env.world();
    let sf = env.string_forge();
    let sh = env.shape_forge();
    let object_proto_ptr = world.object_proto.as_ptr() as *mut JsObject;
    let event_proto_ptr = world.event_proto.as_ptr() as *mut JsObject;

    // Event：[[Prototype]] → Object.prototype，常量 {t,f,t}。
    let (event_ctor_ptr, _) = domain_ptrs(env, BuiltinCtorSlot::EventConstructor);
    fill_world_ctor_pair(env, event_ctor_ptr, event_proto_ptr, object_proto_ptr, "Event");
    install_core_ctor_slot(env, global, BuiltinCtorSlot::EventConstructor);
    let ctor = unsafe { &mut *event_ctor_ptr };
    for (name, value) in [("CAPTURING_PHASE", 1), ("AT_TARGET", 2), ("BUBBLING_PHASE", 3)] {
        let si = sf.intern(name).0;
        if sh.lookup_position(ctor.shape_id(), si).is_none() {
            let shape = sh.make_shape(ctor.shape_id(), si);
            ctor.set_shape_id(shape);
            let pos = ctor.push_prop(JsValue::int(value));
            ctor.set_data_meta(pos, PropAttributes::new(true, false, true));
            ctor.bump_generation();
        }
    }
    let proto = unsafe { &mut *event_proto_ptr };
    if sh.lookup_position(proto.shape_id(), sf.intern("preventDefault").0).is_none() {
        apply_binding_table(env, proto, &table_for(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::EventConstructor));
    }
    install_event_proto_getters(env, proto, BuiltinCtorSlot::EventConstructor);

    // MessageEvent / ErrorEvent / CustomEvent：[[Prototype]] → Event.prototype。
    for (slot, name) in [
        (BuiltinCtorSlot::MessageEventConstructor, "MessageEvent"),
        (BuiltinCtorSlot::ErrorEventConstructor, "ErrorEvent"),
        (BuiltinCtorSlot::CustomEventConstructor, "CustomEvent"),
    ] {
        let (ctor_ptr, proto_ptr) = domain_ptrs(env, slot);
        fill_world_ctor_pair(env, ctor_ptr, proto_ptr, event_proto_ptr, name);
        install_core_ctor_slot(env, global, slot);
        let sub_proto = unsafe { &mut *proto_ptr };
        install_event_proto_getters(env, sub_proto, slot);
    }

    // EventTarget 原型：[[Prototype]] → Object.prototype，三方法按 addEventListener 守卫。
    let et_proto_ptr = world.event_target_proto.as_ptr() as *mut JsObject;
    let et_proto = unsafe { &mut *et_proto_ptr };
    let _ = et_proto.set_proto(JsValue::from_js_object(object_proto_ptr));
    if sh
        .lookup_position(et_proto.shape_id(), sf.intern("addEventListener").0)
        .is_none()
    {
        apply_binding_table(env, et_proto, &table_for(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::EventTargetProto));
    }
}

/// MessageChannel 域安装：构造器/原型 P 占位、global 槽、原型方法与 readyState、
/// on* 访问器（VM 本地事件处理器，逐槽 lookup 守卫）。
pub fn install_message_channel(env: BindEnv<'_>, global: &mut JsObject) {
    let world = env.world();
    let slot = BuiltinCtorSlot::MessageChannelConstructor;
    let (ctor_ptr, proto_ptr) = domain_ptrs(env, slot);
    let et_proto_ptr = world.event_target_proto.as_ptr() as *mut JsObject;
    fill_world_ctor_pair(env, ctor_ptr, proto_ptr, et_proto_ptr, "MessageChannel");
    install_core_ctor_slot(env, global, slot);
    let proto = unsafe { &mut *proto_ptr };
    let sf = env.string_forge();
    let sh = env.shape_forge();
    if sh.lookup_position(proto.shape_id(), sf.intern("postMessage").0).is_none() {
        apply_binding_table(env, proto, &table_for(BuiltinTarget::ProtoMethod, slot));
    }
    if sh.lookup_position(proto.shape_id(), sf.intern("readyState").0).is_none() {
        let fn_ptr = vm_builtin_registry()
            .specs_for(BuiltinTarget::ProtoAccessorGetter, slot)
            .next()
            .map_or(std::ptr::null(), |s| s.fn_ptr);
        bind_accessor_getter(env, proto, "readyState", fn_ptr);
    }
    for spec in vm_builtin_registry().by_target(BuiltinTarget::ProtoAccessorGetset) {
        if spec.ctor_slot != slot {
            continue;
        }
        let key = sf.intern(spec.name).0;
        if sh.lookup_position(proto.shape_id(), key).is_none() {
            bind_accessor_getset(
                env,
                proto,
                key,
                &format!("get {}", spec.name),
                &format!("set {}", spec.name),
                spec.fn_ptr,
                spec.fn_ptr2,
            );
        }
    }
}

/// BroadcastChannel 域安装：构造器/原型 P 占位、global 槽、原型方法、name/
/// readyState getter 与 on* 访问器（逐槽 lookup 守卫）。
pub fn install_broadcast_channel(env: BindEnv<'_>, global: &mut JsObject) {
    let world = env.world();
    let slot = BuiltinCtorSlot::BroadcastChannelConstructor;
    let (ctor_ptr, proto_ptr) = domain_ptrs(env, slot);
    let et_proto_ptr = world.event_target_proto.as_ptr() as *mut JsObject;
    fill_world_ctor_pair(env, ctor_ptr, proto_ptr, et_proto_ptr, "BroadcastChannel");
    install_core_ctor_slot(env, global, slot);
    let proto = unsafe { &mut *proto_ptr };
    let sf = env.string_forge();
    let sh = env.shape_forge();
    if sh.lookup_position(proto.shape_id(), sf.intern("postMessage").0).is_none() {
        apply_binding_table(env, proto, &table_for(BuiltinTarget::ProtoMethod, slot));
    }
    for spec in vm_builtin_registry().by_target(BuiltinTarget::ProtoAccessorGetter) {
        if spec.ctor_slot != slot {
            continue;
        }
        let si = sf.intern(spec.name).0;
        if sh.lookup_position(proto.shape_id(), si).is_none() {
            bind_accessor_getter(env, proto, spec.name, spec.fn_ptr);
        }
    }
    for spec in vm_builtin_registry().by_target(BuiltinTarget::ProtoAccessorGetset) {
        if spec.ctor_slot != slot {
            continue;
        }
        let key = sf.intern(spec.name).0;
        if sh.lookup_position(proto.shape_id(), key).is_none() {
            bind_accessor_getset(
                env,
                proto,
                key,
                &format!("get {}", spec.name),
                &format!("set {}", spec.name),
                spec.fn_ptr,
                spec.fn_ptr2,
            );
        }
    }
}
