//! eval_semantics_suite：eval 语义测试。宿主块级 let 跨帧读与 with 链层序，
//! delete 标识符对 eval 声明与隐式全局的删/保留判定，派生构造器内多语句
//! eval 体的 super 包装与完成值，sloppy eval 顶层块级函数声明的外层绑定，
//! 严格 eval 局部声明落点与 sloppy 声明写回调用方环境，eval var/函数声明
//! 落全局对象的属性语义（configurable:true、可 delete、跨轮次可见），
//! eval 实参形态与完成值、spread 形态的 node 一致锁定、跨帧直接 eval 的
//! upvalue 注入探针。

#[allow(dead_code, unused_imports)]
#[path = "../support/mod.rs"]
mod support;

mod block_lex_eval_chain_tests;
mod delete_eval_var_env_tests;
mod derived_eval_super_body_tests;
mod eval_block_fn_tests;
mod eval_local_var_binding_tests;
mod eval_script_global_tests;
mod eval_tests;
mod spread_eval_indirect_tests;
mod xframe_eval_env_tests;
