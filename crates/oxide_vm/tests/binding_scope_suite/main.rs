//! binding_scope_suite：块作用域与函数声明绑定语义测试。块级函数声明的外层
//! var 写回、if 支臂与循环 var 头碰撞、块入口实例化与块退出后的名字解析，
//! 以及 catch 参数捕获、const 声明守卫、顶层词法声明遮蔽全局常量、泄漏块
//! 函数名的 cell 形态、TDZ 读写与抛点绑定名钉、捕获 let/const 的 TDZ 语义、
//! 未声明标识符读、var 声明完成值与函数入口 var 实例化。

// 本套件不用 to_str 与 EvalResult，共享模块的未用导出按目标豁免。
#[allow(dead_code, unused_imports)]
#[path = "../support/mod.rs"]
mod support;

mod block_fn_async_gen_tests;
mod block_fn_if_arm_var_shadow_tests;
mod block_fn_outer_var_entry_tests;
mod block_fn_var_head_tests;
mod block_function_decl_tests;
mod block_scope_leave_tests;
mod catch_param_capture_tests;
mod catch_param_restricted_tests;
mod const_guard_tests;
mod decl_lex_restricted_global_tests;
mod leaked_block_fn_cell_tests;
mod scoping_tests;
mod tdz_named_message_tests;
mod tdz_upvalue_capture_tests;
mod undeclared_read_tests;
mod var_binding_tests;
mod var_entry_undefined_tests;
