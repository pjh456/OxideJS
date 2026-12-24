//! control_flow_suite：控制流与函数语义测试。分支、循环与标签的 break/continue
//! 完成值，try/finally 与循环控制流的穿越，for 词法头、for-in/for-of 头绑定与
//! 解构 var 头，for-in 空右值与键序、for-of 迭代器协议与突然完成、Map/Set
//! 内置迭代器、循环体每迭代捕获，switch case 块的词法与函数声明、default
//! 兜底跳转与严格相等选择式，函数声明提升、this 与默认参数 TDZ，函数
//! length/name 属性，标签函数声明的入口可见性与早期错误，循环每迭代
//! 闭包绑定，with 的 delete 结果、隐式全局回退与 Symbol.unscopables
//! 复查回归。

// 本套件不点名 EvalResult，共享模块的未用导出按目标豁免。
#[allow(dead_code, unused_imports)]
#[path = "../support/mod.rs"]
mod support;

mod control_flow_tests;
mod for_dstr_var_head_tests;
mod for_head_lex_tests;
mod for_in_array_named_enum_tests;
mod for_in_dstr_head_tdz_tests;
mod for_in_head_lex_tests;
mod for_in_null_undefined_tests;
mod for_in_ordering_tests;
mod for_in_var_head_fn_merge_tests;
mod for_of_abrupt_completion_tests;
mod for_of_builtin_iter_tests;
mod function_body_label_fn_tests;
mod function_length_tests;
mod function_tests;
mod loop_body_lex_capture_tests;
mod loop_closure_binding_tests;
mod switch_case_fn_tests;
mod switch_default_tests;
mod try_finally_control_flow_tests;
mod with_delete_result_tests;
mod with_fallback_implicit_global_tests;
mod with_unscopables_regression_tests;
