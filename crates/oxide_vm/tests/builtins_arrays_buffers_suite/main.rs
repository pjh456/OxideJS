//! builtins_arrays_buffers_suite：数组内置与 ArrayBuffer 回归。数组 push/pop/
//! shift/unshift/splice/slice/sort/join 与回调异常传播，越界增长置洞、length
//! 虚拟属性的 define 与赋值两侧、字面量与 spread 的 elision，ArrayBuffer 的
//! byteLength、slice、isView、transferToImmutable 与 toString。

// 共享模块里本套件用不到的导出按目标豁免。
#[allow(dead_code, unused_imports)]
#[path = "../support/mod.rs"]
mod support;

mod array_growth_holes_tests;
mod array_length_define_tests;
mod array_length_set_tests;
mod array_literal_elision_tests;
mod builtins_array_buffer_tests;
mod builtins_array_tests;
