use oxide_runtime_api::BuiltinCtorSlot;
use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{
    install_ctor_global_name, install_ctor_length, install_proto_accessors, install_proto_methods, BindEnv,
};
use crate::bindings::configure_native_constructor;

/// 把 DataView 构造器与原型方法绑定到 global。
///
/// 原型 23 个方法与三枚只读访问器、全局槽与 length（描述符 { writable:false,
/// enumerable:false, configurable:true }）经进程级注册表安装，表序即原手工
/// 安装顺序。
pub fn bind_data_view(env: BindEnv<'_>, global: &mut JsObject) {
    let slot = BuiltinCtorSlot::DataViewConstructor;
    let ctor_ptr = env.world().data_view_constructor.as_ptr() as *mut JsObject;
    let ctor = unsafe { &mut *ctor_ptr };
    let proto_ptr = env.world().data_view_proto.as_ptr() as *mut JsObject;
    let proto = unsafe { &mut *proto_ptr };

    configure_native_constructor(
        ctor,
        oxide_builtins_typed_arrays::data_view::data_view_constructor::<crate::vm::Vm> as *const (),
        1,
    );
    install_proto_methods(env, proto, slot);
    install_ctor_global_name(env, global, slot);
    install_ctor_length(env, ctor, 1);
    // buffer/byteOffset/byteLength 只读访问器（set 恒 undefined，getter 读视图状态盒）。
    install_proto_accessors(env, proto, slot);
}
