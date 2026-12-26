use oxide_runtime_api::BuiltinCtorSlot;
use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{
    install_ctor_global_name, install_ctor_length, install_proto_accessors, install_proto_methods, BindEnv,
};
use crate::bindings::configure_native_constructor;

/// 把 SharedArrayBuffer 构造器与原型访问器绑定到 global。
///
/// 原型 grow/slice 与三枚只读访问器、全局槽与 length 经进程级注册表安装，
/// 表序即原手工安装顺序。
pub fn bind_shared_array_buffer(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::SharedArrayBufferConstructor;
    let ctor_ptr = env.world().shared_array_buffer_constructor.as_ptr() as *mut JsObject;
    let ctor = unsafe { &mut *ctor_ptr };
    let proto_ptr = env.world().shared_array_buffer_proto.as_ptr() as *mut JsObject;
    let proto = unsafe { &mut *proto_ptr };

    configure_native_constructor(
        ctor,
        oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_constructor::<crate::vm::Vm> as *const (),
        1,
    );
    install_proto_methods(env, proto, slot);
    // byteLength/maxByteLength/growable 三枚访问器（set 恒 undefined）读载荷字节数 /
    // 存储态上限 / growable 真值臂，品牌校验抛 TypeError（proto 自身访问即抛）。
    install_proto_accessors(env, proto, slot);
    install_ctor_global_name(env, global, slot);
    install_ctor_length(env, ctor, 1);
}
