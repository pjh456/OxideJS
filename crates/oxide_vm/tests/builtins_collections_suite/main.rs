//! builtins_collections_suite：集合与 disposable 内置对象测试。Map、Set、
//! WeakMap 的构造体身份与四方法（原生入口与脚本两侧）、DisposableStack 与
//! AsyncDisposableStack 的入栈顺序、dispose 与 disposeAsync 状态机及 GC 交叉，
//! 以及 Iterator.from 与 Array.from 对原始值 receiver 的迭代器取值。

// 本套件不用 to_str 与 EvalResult，共享模块的未用导出按目标豁免。
#[allow(dead_code, unused_imports)]
#[path = "../support/mod.rs"]
mod support;

mod builtins_async_disposable_stack_tests;
mod builtins_disposable_stack_tests;
mod builtins_map_tests;
mod builtins_set_tests;
mod builtins_weak_map_tests;
mod generator_yield_star_tests;
mod iterator_from_primitives_tests;
mod iterator_wrapper_tests;
mod string_iterator_removed_tests;
