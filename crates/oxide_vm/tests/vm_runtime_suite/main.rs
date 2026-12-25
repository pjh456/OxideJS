//! vm_runtime_suite：VM 运行时行为测试。调用帧窗口按存活上界拷贝后的
//! 寄存器、异常展开与字节码级编码断言，编译绑定、类体与表达式对齐循环 PC
//! 的三组对齐测试，内联缓存多态槽位的 FIFO 轮换，内嵌 dispatch 调度标志的
//! 属主作用域，member 复合写的内联缓存命中，native 返回边界与 pack 窗口的
//! 镜像重载，毫秒级热路径微基准，会话 arena 逃逸追踪，一批历史回归钉，
//! JSON 序列化与解析，JsValue 类型往返，try/catch/finally 异常展开，
//! 共享内核的多线程并发执行，以及 spill 栈手工 IR 执行。

#[allow(dead_code, unused_imports)]
#[path = "../support/mod.rs"]
mod support;

mod call_frame_window_tests;
mod compiler_alignment_binding_tests;
mod compiler_alignment_class_tests;
mod compiler_alignment_expr_tests;
mod compiler_switch_diff_tests;
mod ic_polymorphic_tests;
mod inline_dispatch_scoping_tests;
mod json_tests;
mod member_write_ic_tests;
mod microbench;
mod native_mirror_reload_tests;
mod native_pack_window_tests;
mod regression_tests;
mod session_arena_tests;
mod shared_kernel_concurrency_tests;
mod spill_stack_tests;
mod value_tests;
mod vm_tests;
