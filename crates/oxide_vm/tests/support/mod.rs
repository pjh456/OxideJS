//! oxide_vm 集成测试 suite 的共享支持模块。

mod vm;

// 各 suite 按需用 support 的部分条目，未用条目不报错。
#[allow(unused_imports)]
pub use vm::{new_vm, new_vm_with_default_service, run, run_with_switches, to_str, EvalError, EvalResult};
