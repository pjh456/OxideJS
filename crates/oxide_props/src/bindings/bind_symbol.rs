use oxide_runtime_api::BuiltinCtorSlot;
use oxide_types::object::{JsObject, PropAttributes};
use oxide_types::private_key::{encode_symbol_key, WELL_KNOWN_SYMBOL_NAMES, WELL_KNOWN_SYMBOL_TO_PRIMITIVE};
use oxide_types::value::JsValue;

use crate::bindings::builtin_registry::{
    install_ctor_global_name, install_ctor_length, install_ctor_methods, install_proto_accessors,
    install_proto_methods, install_proto_symbol_methods, BindEnv,
};
use crate::bindings::configure_native_constructor;

/// 把 Symbol 构造器与原型方法绑定到 global（含 `Symbol.iterator` 等 well-known symbols）。
///
/// `realm_id` 是目标所属 realm 的编号：well-known 符号键按 (realm 编号, 局部
/// 下标) 编码，realm 编号为 0 时与旧编码逐字节一致。
pub fn bind_symbol(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::SymbolConstructor;
    let ctor_ptr = env.world().symbol_constructor.as_ptr() as *mut JsObject;
    let ctor = unsafe { &mut *ctor_ptr };
    let proto_ptr = env.world().symbol_proto.as_ptr() as *mut JsObject;
    let proto = unsafe { &mut *proto_ptr };

    configure_native_constructor(
        ctor,
        oxide_builtins_primitives::symbol::symbol_constructor::<crate::vm::Vm> as *const (),
        1,
    );
    install_ctor_methods(env, ctor, slot);

    // well-known symbol 以符号原语绑定，下标与内建符号表（0..WELL_KNOWN_SYMBOL_COUNT）
    // 一一对应；名称表是 id/名映射的唯一来源，属性名去掉 `Symbol.` 前缀。
    // 原语按 (realm 编号, 局部下标) 编码，与键空间 `encode_symbol_key` 同口径，
    // 非零 realm 下与键物化值保持同一符号。
    for (id, full_name) in WELL_KNOWN_SYMBOL_NAMES.iter().enumerate() {
        let name = full_name.strip_prefix("Symbol.").unwrap_or(full_name);
        bind_well_known_symbol(env, ctor, name, JsValue::symbol_realm(env.realm_id, id as u32));
    }
    // Function.length 按规范取 0（native 形参 1 由 configure_native_constructor 设置）。
    install_ctor_length(env, ctor, 0);

    install_proto_methods(env, proto, slot);
    // description 是访问器 getter（Symbol 原始值成员访问经 Symbol.prototype 链命中）。
    install_proto_accessors(env, proto, slot);
    // [Symbol.toPrimitive] 方法：bind 默认描述符可写，规范为不可写，绑定后改 meta。
    install_proto_symbol_methods(env, proto, slot);
    let to_prim_key = encode_symbol_key(env.realm_id, WELL_KNOWN_SYMBOL_TO_PRIMITIVE);
    if let Some(pos) = env.shape_forge().lookup_position(proto.shape_id(), to_prim_key) {
        proto.set_data_meta(pos, PropAttributes::new(false, false, true));
        proto.bump_generation();
    }

    install_ctor_global_name(env, global, slot);
}

fn bind_well_known_symbol(env: BindEnv<'_>, ctor: &mut JsObject, name: &str, val: JsValue) {
    let si = env.string_forge().intern(name).0;
    let shape_id = env.shape_forge().make_shape(ctor.shape_id(), si);
    ctor.set_shape_id(shape_id);
    ctor.ensure_hash_props().push(val);
    // well-known symbol 属性按规范 { writable:false, enumerable:false, configurable:false }。
    let pos = ctor.hash_props_vec().map_or(0, |v| v.len() as u32).saturating_sub(1);
    ctor.set_data_meta(pos, PropAttributes::new(false, false, false));
    ctor.bump_generation();
}
