//! binding_scope_suite：块作用域与函数声明绑定语义测试。块级函数声明的外层
//! var 写回、if 支臂与循环 var 头碰撞、块入口实例化与块退出后的名字解析。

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
