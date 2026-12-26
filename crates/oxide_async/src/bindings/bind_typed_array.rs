use oxide_runtime_api::BuiltinCtorSlot;
use oxide_types::object::{JsObject, PropAttributes};
use oxide_types::value::JsValue;

use crate::bind_constructor;
use crate::bindings::builtin_registry::{
    append_data_prop, install_ctor_global_name, install_ctor_length, install_ctor_methods, install_proto_accessors,
    install_proto_methods, install_proto_symbol_getters, BindEnv,
};
use crate::bindings::{bind_accessor_getter_key, bind_well_known_method_alias, configure_native_constructor};

/// 把 `%TypedArray%` 抽象构造器的 native 实现配置为恒抛 TypeError（不可 new/不可调用），
/// 设置 `length` 属性为 0，并挂载静态 `of`/`from`（具体构造器经原型链继承）。
///
/// `realm_id` 是目标所属 realm 的编号：`@@species` 符号键按 (realm 编号, 局部
/// 下标) 编码，realm 编号为 0 时与旧编码逐字节一致。
fn bind_typed_array_abstract_ctor(env: BindEnv<'_>) {
    let ctor_ptr = env.world().typed_array_constructor.as_ptr() as *mut JsObject;
    let ctor = unsafe { &mut *ctor_ptr };
    configure_native_constructor(
        ctor,
        oxide_builtins_typed_arrays::typed_array::typed_array_abstract_constructor::<crate::vm::Vm> as *const (),
        0,
    );
    install_ctor_methods(env, ctor, BuiltinCtorSlot::TypedArrayAbstractConstructor);
    install_ctor_length(env, ctor, 0);

    // %TypedArray%[Symbol.species] 访问器：getter 返回 receiver，十一具体构造器
    // （及派生类）沿原型链解析 @@species 得自身（具体构造器无 own 属性）。绑定站
    // 与 TA 构造器后续消费面改造共用，先查槽位防重复绑定追加第二访问器槽。
    let species_key =
        oxide_types::private_key::encode_symbol_key(env.realm_id, oxide_types::private_key::WELL_KNOWN_SYMBOL_SPECIES);
    if env.shape_forge().lookup_position(ctor.shape_id(), species_key).is_none() {
        bind_accessor_getter_key(
            env,
            ctor,
            species_key,
            "get [Symbol.species]",
            oxide_builtins_array::array::array_species_get::<crate::vm::Vm> as *const (),
        );
    }
}

/// 给构造器与对应原型设置 `BYTES_PER_ELEMENT`（只读、不可枚举、不可配置）。
///
/// # 步骤
/// 1. 构造器走 hash_props 存储（与 `bind_constructor` 的 hash 路径一致）。
/// 2. 原型走 shape 属性存储（与 `bind_method`/`bind_accessor_getter` 一致）。
///
/// # 注意事项
/// 槽位已存在时跳过：构造器/原型在脏重绑保留路径重复经过时，无条件 push 会
/// 追加重复槽。
fn set_bypes_per_element(env: BindEnv<'_>, ctor_ptr: *mut JsObject, proto_ptr: *mut JsObject, bpe: u32) {
    let bpe_si = env.string_forge().intern("BYTES_PER_ELEMENT").0;
    let bpe_val = JsValue::int(bpe as i32);
    let attrs = PropAttributes::new(false, false, false);

    let ctor = unsafe { &mut *ctor_ptr };
    if env.shape_forge().lookup_position(ctor.shape_id(), bpe_si).is_none() {
        append_data_prop(ctor, env.shape_forge(), bpe_si, bpe_val, attrs, true);
    }

    let proto = unsafe { &mut *proto_ptr };
    if env.shape_forge().lookup_position(proto.shape_id(), bpe_si).is_none() {
        append_data_prop(proto, env.shape_forge(), bpe_si, bpe_val, attrs, false);
        proto.bump_generation();
    }
}

macro_rules! bind_typed_array_constructor {
    ($env:expr, $global:expr, $name:expr, $ctor_ptr:expr, $proto_ptr:expr, $bpe:expr, $ctor_fn:expr) => {{
        let ctor = unsafe { &mut *$ctor_ptr };
        configure_native_constructor(ctor, ($ctor_fn as fn(&mut $crate::vm::Vm, &[u8]) -> oxide_runtime_api::NativeResult) as *const (), 3);
        bind_constructor!($env, $global, $name, $ctor_ptr, $ctor_fn, 3, hash: true);
        // Function.length 描述符：不可写、不可枚举、可配置（查槽位幂等修正）。
        let length_si = $env.string_forge().intern("length").0;
        if let Some(len_pos) = $env.shape_forge().lookup_position(ctor.shape_id(), length_si) {
            ctor.set_data_meta(len_pos, PropAttributes::new(false, false, true));
        }
        set_bypes_per_element($env, $ctor_ptr, $proto_ptr, $bpe);
    }};
}

/// 11 个 TypedArray 构造器配置单表：(global 名, 构造器槽, 原型槽,
/// BYTES_PER_ELEMENT, native 构造器)。绑定站与 global 重绑站共用本表，
/// 表序即绑定顺序。
#[macro_export]
macro_rules! typed_array_ctor_table {
    ($world:expr) => {
        [
            (
                "Int8Array",
                &$world.int8array_constructor,
                &$world.int8array_proto,
                1_u32,
                oxide_builtins_typed_arrays::typed_array::int8array_constructor
                    as fn(&mut $crate::vm::Vm, &[u8]) -> oxide_runtime_api::NativeResult,
            ),
            (
                "Uint8Array",
                &$world.uint8array_constructor,
                &$world.uint8array_proto,
                1_u32,
                oxide_builtins_typed_arrays::typed_array::uint8array_constructor
                    as fn(&mut $crate::vm::Vm, &[u8]) -> oxide_runtime_api::NativeResult,
            ),
            (
                "Uint8ClampedArray",
                &$world.uint8clampedarray_constructor,
                &$world.uint8clampedarray_proto,
                1_u32,
                oxide_builtins_typed_arrays::typed_array::uint8clampedarray_constructor
                    as fn(&mut $crate::vm::Vm, &[u8]) -> oxide_runtime_api::NativeResult,
            ),
            (
                "Int16Array",
                &$world.int16array_constructor,
                &$world.int16array_proto,
                2_u32,
                oxide_builtins_typed_arrays::typed_array::int16array_constructor
                    as fn(&mut $crate::vm::Vm, &[u8]) -> oxide_runtime_api::NativeResult,
            ),
            (
                "Uint16Array",
                &$world.uint16array_constructor,
                &$world.uint16array_proto,
                2_u32,
                oxide_builtins_typed_arrays::typed_array::uint16array_constructor
                    as fn(&mut $crate::vm::Vm, &[u8]) -> oxide_runtime_api::NativeResult,
            ),
            (
                "Int32Array",
                &$world.int32array_constructor,
                &$world.int32array_proto,
                4_u32,
                oxide_builtins_typed_arrays::typed_array::int32array_constructor
                    as fn(&mut $crate::vm::Vm, &[u8]) -> oxide_runtime_api::NativeResult,
            ),
            (
                "Uint32Array",
                &$world.uint32array_constructor,
                &$world.uint32array_proto,
                4_u32,
                oxide_builtins_typed_arrays::typed_array::uint32array_constructor
                    as fn(&mut $crate::vm::Vm, &[u8]) -> oxide_runtime_api::NativeResult,
            ),
            (
                "Float32Array",
                &$world.float32array_constructor,
                &$world.float32array_proto,
                4_u32,
                oxide_builtins_typed_arrays::typed_array::float32array_constructor
                    as fn(&mut $crate::vm::Vm, &[u8]) -> oxide_runtime_api::NativeResult,
            ),
            (
                "Float64Array",
                &$world.float64array_constructor,
                &$world.float64array_proto,
                8_u32,
                oxide_builtins_typed_arrays::typed_array::float64array_constructor
                    as fn(&mut $crate::vm::Vm, &[u8]) -> oxide_runtime_api::NativeResult,
            ),
            (
                "BigInt64Array",
                &$world.bigint64array_constructor,
                &$world.bigint64array_proto,
                8_u32,
                oxide_builtins_typed_arrays::typed_array::bigint64array_constructor
                    as fn(&mut $crate::vm::Vm, &[u8]) -> oxide_runtime_api::NativeResult,
            ),
            (
                "BigUint64Array",
                &$world.biguint64array_constructor,
                &$world.biguint64array_proto,
                8_u32,
                oxide_builtins_typed_arrays::typed_array::biguint64array_constructor
                    as fn(&mut $crate::vm::Vm, &[u8]) -> oxide_runtime_api::NativeResult,
            ),
        ]
    };
}

/// 把所有 TypedArray 家族构造器（Int8Array/Uint8Array/.../BigUint64Array）与其共享原型绑定到 global。
///
/// 共享原型方法表、只读访问器、@@toStringTag、Uint8Array base64/hex 特置、
/// 全局槽与 length 经进程级注册表安装，表序即原手工安装顺序。
///
/// `realm_id` 是目标所属 realm 的编号：well-known 符号键按 (realm 编号, 局部
/// 下标) 编码，realm 编号为 0 时与旧编码逐字节一致。
pub fn bind_typed_array(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::TypedArrayAbstractConstructor;
    let shared_proto_ptr = env.world().typed_array_proto.as_ptr() as *mut JsObject;
    let shared_proto = unsafe { &mut *shared_proto_ptr };
    install_proto_methods(env, shared_proto, slot);
    // `keys` 已由方法表独立绑定（索引流 ≠ 值流）；@@iterator 与 `values`
    // 共享同一函数对象。
    bind_well_known_method_alias(env.core, shared_proto, "values", 0, env.realm_id);

    // 原型访问器：视图属性（buffer/byteOffset/byteLength/length）读内部数据槽，
    // @@toStringTag 返回具体类型名，供 Object.prototype.toString 区分类型。
    install_proto_accessors(env, shared_proto, slot);
    install_proto_symbol_getters(env, shared_proto, slot);

    // 共享原型的 own toString 与 Array.prototype.toString 共享同一函数对象
    // （规范：同一内置函数对象；身份与描述符均按 own 属性验收）。依赖 array
    // 脏位先绑定（rebind_dirty_builtins 的 array 分支在 typed_array_family 之前）。
    let to_string_si = env.string_forge().intern("toString").0;
    let array_proto_ref = unsafe { &*env.world().array_proto.as_ptr() };
    // SAFETY: array_proto 由 BuiltinWorld 构造期建立，session 存活期内恒有效。
    if let Some(pos) = env.shape_forge().lookup_position(array_proto_ref.shape_id(), to_string_si) {
        let value = array_proto_ref.get_prop_at(pos);
        let new_shape = env.shape_forge().make_shape(shared_proto.shape_id(), to_string_si);
        shared_proto.set_shape_id(new_shape);
        let new_pos = shared_proto.push_prop(value);
        shared_proto.set_data_meta(new_pos, PropAttributes::new(true, false, true));
        shared_proto.bump_generation();
    }

    // base64/hex 四原型法挂 Uint8Array 专属原型（Uint8ClampedArray 经链继承、
    // kind 校验拒绝）；两静态法挂 Uint8Array 构造器。
    let u8_proto_ptr = env.world().uint8array_proto.as_ptr() as *mut JsObject;
    let u8_proto = unsafe { &mut *u8_proto_ptr };
    install_proto_methods(env, u8_proto, BuiltinCtorSlot::Uint8ArrayConstructor);
    let u8_ctor_ptr = env.world().uint8array_constructor.as_ptr() as *mut JsObject;
    let u8_ctor = unsafe { &mut *u8_ctor_ptr };
    install_ctor_methods(env, u8_ctor, BuiltinCtorSlot::Uint8ArrayConstructor);

    bind_typed_array_abstract_ctor(env);

    // 把 `%TypedArray%` 抽象构造器暴露为全局 `TypedArray`（具体构造器的 [[Prototype]]）。
    install_ctor_global_name(env, global, slot);

    for (name, ctor_slot, proto_slot, bpe, ctor_fn) in typed_array_ctor_table!(env.world()) {
        bind_typed_array_constructor!(
            env,
            global,
            name,
            ctor_slot.as_ptr() as *mut JsObject,
            proto_slot.as_ptr() as *mut JsObject,
            bpe,
            ctor_fn
        );
    }
}
