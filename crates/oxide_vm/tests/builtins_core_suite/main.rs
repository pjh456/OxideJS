//! builtins_core_suite：核心内置对象测试。Boolean 构造体与原始值装箱、
//! Error 构造体的消息与原型查找、Function 的 call、apply、bind 与异步函数
//! 结算、NaN 与 Infinity 等全局值及 URI 编码、Math 数学函数、Number 转换
//! 与静态方法。

// 本套件只用 new_vm，不用 to_str、run 与 EvalResult，共享模块的未用导出按目标豁免。
#[allow(dead_code, unused_imports)]
#[path = "../support/mod.rs"]
mod support;

mod builtins_boolean_tests;
mod builtins_error_tests;
mod builtins_function_tests;
mod builtins_globals_tests;
mod builtins_math_tests;
mod builtins_number_tests;
