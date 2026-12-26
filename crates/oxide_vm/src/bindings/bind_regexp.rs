use oxide_runtime_api::BuiltinCtorSlot;
use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{
    install_ctor_accessors, install_ctor_global_name, install_ctor_length, install_ctor_methods,
    install_proto_accessors, install_proto_methods, install_proto_symbol_methods, BindEnv,
};
use crate::bindings::configure_native_constructor;

/// 把 RegExp 构造器与原型方法绑定到 global。
///
/// `realm_id` 是目标所属 realm 的编号：well-known 符号键按 (realm 编号, 局部
/// 下标) 编码，realm 编号为 0 时与旧编码逐字节一致。
pub fn bind_regexp(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::RegExpConstructor;
    let ctor_ptr = env.world().regexp_constructor.as_ptr() as *mut JsObject;
    let ctor = unsafe { &mut *ctor_ptr };
    let proto_ptr = env.world().regexp_proto.as_ptr() as *mut JsObject;
    let proto = unsafe { &mut *proto_ptr };

    configure_native_constructor(
        ctor,
        oxide_builtins_string::regexp::regexp_constructor::<crate::vm::Vm> as *const (),
        2,
    );
    // 静态方法 escape 装到构造器对象（wrapper 的 length/name 与槽属性由 bind_method 统一保证）。
    install_ctor_methods(env, ctor, slot);
    // 遗留静态访问器（Annex B）：input/$_ 为 get+set 对（共享 [[RegExpInput]] 槽），
    // 其余 18 个为 getter（set 恒 undefined）；末尾 @@species 访问器返回 receiver。
    install_ctor_accessors(env, ctor, slot);
    install_proto_methods(env, proto, slot);
    // 原型只读访问器：source/flags 与 8 个单 flag 访问器（set 恒 undefined）。
    install_proto_accessors(env, proto, slot);
    // well-known 符号方法按 Symbol 键安装，name 属性取 `[Symbol.match]` 式标签。
    install_proto_symbol_methods(env, proto, slot);
    install_ctor_global_name(env, global, slot);
    install_ctor_length(env, ctor, 2);
}
