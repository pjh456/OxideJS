use oxide_runtime_api::BuiltinCtorSlot;
use oxide_types::object::{JsObject, PropAttributes};
use oxide_types::private_key::WELL_KNOWN_SYMBOL_TO_STRING_TAG;
use oxide_types::value::JsValue;

use crate::bindings::builtin_registry::{install_ctor_length, install_ctor_methods, install_proto_methods, BindEnv};
use crate::bindings::{bind_global_value, bind_well_known_data_property, configure_native_constructor};

/// 把 BigInt 构造器与原型方法绑定到 global。
///
/// 构造器/原型对象由 `BuiltinWorld` 创建（含 name/prototype/constructor 互指），
/// 这里只配置 native 实现并挂方法。`BigInt(value)` 当函数调用时返回 BigInt 值；
/// `new BigInt()` 抛 TypeError（BigInt 不可 new）。
///
/// `realm_id` 是目标所属 realm 的编号：`@@toStringTag` 符号键按 (realm 编号,
/// 局部下标) 编码，realm 编号为 0 时与旧编码逐字节一致。
pub fn bind_bigint(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::BigIntConstructor;
    let world = env.world();
    let ctor_ptr = world.bigint_constructor.as_ptr() as *mut JsObject;
    let ctor = unsafe { &mut *ctor_ptr };
    let proto_ptr = world.bigint_proto.as_ptr() as *mut JsObject;
    let proto = unsafe { &mut *proto_ptr };

    // bind_bigint 经 rebind_dirty_builtins 的 stubs 分支与 bind_global_builtin_slots
    // 两条路径到达：BigInt 未脏（仅 global 脏）时构造器/原型保留，重跑会把 length、
    // asIntN/asUintN、toString/valueOf、@@toStringTag 各再 push 一次，重复 shape 槽
    // 让 verifyProperty 的 delete/描述符校验失败。已绑过（ctor 上已有 asIntN）只补
    // 全局名，构造器与原型面跳过。
    let as_int_n_si = env.string_forge().intern("asIntN").0;
    let already_bound = env.shape_forge().lookup_position(ctor.shape_id(), as_int_n_si).is_some();

    if !already_bound {
        configure_native_constructor(
            ctor,
            oxide_runtime_api::bigint::bigint_constructor::<crate::vm::Vm> as *const (),
            1,
        );
        // BigInt.length = 1，属性 { [[Writable]]: false, [[Enumerable]]: false, [[Configurable]]: true }。
        install_ctor_length(env, ctor, 1);
        // 静态方法：asIntN / asUintN（length 均为 2）。
        install_ctor_methods(env, ctor, slot);
        install_proto_methods(env, proto, slot);

        // BigInt.prototype[@@toStringTag] = "BigInt"，属性 { writable:false, enumerable:false, configurable:true }。
        let tag_si = env.string_forge().intern("BigInt").0;
        let tag_value = JsValue::perm_string(env.string_forge().string_ptr(tag_si));
        bind_well_known_data_property(
            env.core,
            proto,
            WELL_KNOWN_SYMBOL_TO_STRING_TAG,
            tag_value,
            PropAttributes::new(false, false, true),
            env.realm_id,
        );
    }

    bind_global_value(env.core, global, "BigInt", JsValue::from_js_object(ctor_ptr));
}
