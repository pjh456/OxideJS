use oxide_runtime_api::BuiltinCtorSlot;
use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{
    install_ctor_accessors, install_ctor_global_name, install_ctor_length, install_ctor_methods,
    install_proto_accessors, install_proto_methods, BindEnv,
};
use crate::bindings::configure_native_constructor;

/// 把 ArrayBuffer 构造器与原型方法绑定到 global。
///
/// 静态 isView、species 访问器、原型方法与五枚只读访问器、全局槽与 length
/// 经进程级注册表安装，表序即原手工安装顺序。
///
/// `realm_id` 是目标所属 realm 的编号：`@@species` 符号键按 (realm 编号, 局部
/// 下标) 编码，realm 编号为 0 时与旧编码逐字节一致。
pub fn bind_array_buffer(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::ArrayBufferConstructor;
    let ctor_ptr = env.world().array_buffer_constructor.as_ptr() as *mut JsObject;
    let ctor = unsafe { &mut *ctor_ptr };
    let proto_ptr = env.world().array_buffer_proto.as_ptr() as *mut JsObject;
    let proto = unsafe { &mut *proto_ptr };

    configure_native_constructor(
        ctor,
        oxide_builtins_typed_arrays::array_buffer::array_buffer_constructor::<crate::vm::Vm> as *const (),
        1,
    );
    install_ctor_methods(env, ctor, slot);
    // ArrayBuffer[Symbol.species] 访问器：getter 返回 receiver，派生类沿静态原型链
    // 解析 @@species 得自身构造器（规范不给 class 默认 static @@species，类上无 own）。
    install_ctor_accessors(env, ctor, slot);
    install_proto_methods(env, proto, slot);
    install_proto_accessors(env, proto, slot);
    install_ctor_global_name(env, global, slot);
    install_ctor_length(env, ctor, 1);
}
