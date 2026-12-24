//! builtins_arrays_buffers_suite：数组内置、ArrayBuffer、DataView、Atomics
//! 与边界回归。数组 push/pop/shift/unshift/splice/slice/sort/join 与回调异常
//! 传播，越界增长置洞、length 虚拟属性的 define 与赋值两侧、字面量与 spread
//! 的 elision，Array.from 与 Array.of 的结果对象完整性，ArrayBuffer 的
//! byteLength、slice、isView、transferToImmutable
//! 与 toString，DataView 的读写与 detach 形，Atomics 的 load/store 与 wait/
//! notify，base64 编解码，以及 push/pop/shift/unshift 的边界返回值。

// 共享模块里本套件用不到的导出按目标豁免。
#[allow(dead_code, unused_imports)]
#[path = "../support/mod.rs"]
mod support;

mod array_boundary_tests;
mod array_from_of_length_guard_tests;
mod array_growth_holes_tests;
mod array_length_define_tests;
mod array_length_set_tests;
mod array_literal_elision_tests;
mod builtins_array_buffer_tests;
mod builtins_array_tests;
mod builtins_atomics_tests;
mod builtins_atomics_wait_tests;
mod builtins_data_view_tests;
mod builtins_dataview_live_tests;
mod builtins_typed_array_base64_tests;
