use oxide_kernel::builtin::ErrorMethods;
use oxide_runtime_api::BuiltinCtorSlot;
use oxide_types::object::JsObject;

use super::builtin_registry::{install_core_ctor_slot, install_error_proto_specs, install_error_subtype_ctor_specs};
use super::{kernel_env, BindEnv};

/// 把 Error 及各子类型（TypeError/ReferenceError/...）构造器与原型方法绑定到 global。
/// 构造器与原型方法表来自进程级注册表：Error 核心构造器、Error 子类型 Box
/// 构造器与 toSource 遗留扩展均幂等安装，原型 stack 访问器仍走 getset 绑定器。
pub fn bind_error(env: BindEnv<'_>, global: &mut JsObject) {
    let error_methods = ErrorMethods {
        error: oxide_builtins::error::error_constructor::<crate::vm::Vm> as *const (),
        type_error: oxide_builtins::error::type_error_constructor::<crate::vm::Vm> as *const (),
        reference_error: oxide_builtins::error::reference_error_constructor::<crate::vm::Vm> as *const (),
        range_error: oxide_builtins::error::range_error_constructor::<crate::vm::Vm> as *const (),
        syntax_error: oxide_builtins::error::syntax_error_constructor::<crate::vm::Vm> as *const (),
        uri_error: oxide_builtins::error::uri_error_constructor::<crate::vm::Vm> as *const (),
        eval_error: oxide_builtins::error::eval_error_constructor::<crate::vm::Vm> as *const (),
        suppressed_error: oxide_builtins::error::suppressed_error_constructor::<crate::vm::Vm> as *const (),
        to_string: oxide_builtins::error::error_to_string::<crate::vm::Vm> as *const (),
        is_error: oxide_builtins::error::error_is_error::<crate::vm::Vm> as *const (),
        to_json: oxide_builtins::error::error_to_json::<crate::vm::Vm> as *const (),
    };
    oxide_kernel::builtin::BuiltinWorld::bind_error_methods(kernel_env(env), &error_methods);

    // stack 为访问器成对安装（getter 现算栈串 / setter 走
    // SetterThatIgnoresPrototypeProperties），经 getset 绑定器登记复用键，
    // 选择性重建时同槽迁移旧 wrapper。
    {
        let proto_ptr = env.world().error_proto.as_ptr() as *mut JsObject;
        // SAFETY: error_proto 由 session 持有，存活整个 session；本块内只改其 shape/属性区，无 reset。
        let proto = unsafe { &mut *proto_ptr };
        let si_stack = env.string_forge().intern("stack").0;
        super::bind_accessor_getset(
            env,
            proto,
            si_stack,
            "get stack",
            "set stack",
            oxide_builtins::error::error_stack_getter::<crate::vm::Vm> as *const (),
            oxide_builtins::error::error_stack_setter::<crate::vm::Vm> as *const (),
        );
    }

    // toSource 遗留扩展（注册表 spec，描述符非枚举由绑定器内置）。
    {
        let proto_ptr = env.world().error_proto.as_ptr() as *mut JsObject;
        // SAFETY: error_proto 由 session 持有，存活整个 session；本块内只改其 shape/属性区，无 reset。
        let proto = unsafe { &mut *proto_ptr };
        install_error_proto_specs(env, proto);
    }

    // Error 核心构造器：global 槽既有原位更新、无槽新开，构造器面装 native
    // 函数项与 length（注册表 spec，nargs=1）。
    install_core_ctor_slot(env, global, BuiltinCtorSlot::ErrorConstructor);

    // Error 子类型构造器（TypeError/ReferenceError/RangeError/SyntaxError/
    // URIError/EvalError/SuppressedError）：global 槽 + Box 构造器面 +
    // 原型 constructor 回指，全部经注册表 spec 安装。
    install_error_subtype_ctor_specs(env, global);
}
