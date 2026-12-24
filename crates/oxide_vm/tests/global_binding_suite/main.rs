//! global_binding_suite：全局绑定测试。脚本顶层函数声明撞运行期用户既有全局
//! 属性的两阶段回归（检查阶段先于绑定实例化），三常量与 builtin 名描述符、
//! 只读拦截与 var/eval/function 声明交互，delete 全局内置标识符的真删与镜像
//! 槽同步，可写全局双写，函数声明撞不可配置常量的脚本面与 eval 面，词法声明
//! 遮蔽可配置 builtin 名与模块面。

#[allow(dead_code, unused_imports)]
#[path = "../support/mod.rs"]
mod support;

mod gdi_func_decl_nonconfig_tests;
mod global_builtin_constant_descriptor_tests;
mod global_builtin_delete_tests;
mod global_builtin_writable_tests;
mod global_fn_decl_builtin_tests;
mod global_lexical_shadow_builtin_tests;
