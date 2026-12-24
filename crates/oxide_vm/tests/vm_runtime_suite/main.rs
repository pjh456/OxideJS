//! vm_runtime_suite：VM 运行时行为测试。调用帧窗口按存活上界拷贝后的
//! 寄存器、异常展开与字节码级编码断言，编译绑定、类体与表达式对齐循环 PC
//! 的三组对齐测试，内联缓存多态槽位的 FIFO 轮换，以及内嵌 dispatch 调度
//! 标志的属主作用域。

#[allow(dead_code, unused_imports)]
#[path = "../support/mod.rs"]
mod support;

mod call_frame_window_tests;
mod compiler_alignment_binding_tests;
mod compiler_alignment_class_tests;
mod compiler_alignment_expr_tests;
mod ic_polymorphic_tests;
mod inline_dispatch_scoping_tests;
