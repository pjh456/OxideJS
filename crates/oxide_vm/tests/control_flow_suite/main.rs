//! control_flow_suite：控制流与函数语义测试。分支、循环与标签的 break/continue
//! 完成值，for-in/for-of 头绑定，switch case 块的词法与函数声明、default 兜底
//! 跳转与严格相等选择式，函数声明提升、this 与默认参数 TDZ，函数 length/name
//! 属性，以及标签函数声明的入口可见性与早期错误。

// 本套件不点名 EvalResult，共享模块的未用导出按目标豁免。
#[allow(dead_code, unused_imports)]
#[path = "../support/mod.rs"]
mod support;

mod control_flow_tests;
mod function_body_label_fn_tests;
mod function_length_tests;
mod function_tests;
mod switch_case_fn_tests;
mod switch_default_tests;
