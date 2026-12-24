//! global_binding_suite：全局绑定测试。覆盖顶层 var/function 声明撞运行期既有
//! 全局的两阶段回归、三常量与 builtin 名描述符、只读写路径拦截、delete 全局
//! 内置标识符的真删与镜像槽同步、可写全局双写、函数声明撞不可配置常量的脚本
//! 面与 eval 面、词法声明遮蔽可配置 builtin 名、sloppy 隐式全局写与严格回退、
//! 词法写臂与镜像写对齐、成员写 globalThis 的镜像反向同步、内置全局属性描述符、
//! delete builtin 名的读侧与赋值旧值路由、原始值基的成员删除、sloppy 赋值静默失败。

#[allow(dead_code, unused_imports)]
#[path = "../support/mod.rs"]
mod support;

mod delete_builtin_assign_tests;
mod delete_builtin_read_tests;
mod delete_prop_primitive_base_tests;
mod emit_gdi_func_decl_checks_tests;
mod global_builtin_constant_descriptor_tests;
mod global_builtin_delete_tests;
mod global_builtin_writable_tests;
mod global_fn_decl_builtin_tests;
mod global_lexical_shadow_builtin_tests;
mod global_lexical_write_arm_tests;
mod global_mirror_sync_tests;
mod global_prop_desc_tests;
mod global_var_binding_tests;
mod implicit_global_write_tests;
mod readonly_global_builtin_tests;
mod sloppy_assignment_silent_tests;
