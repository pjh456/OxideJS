//! oxide_vm 集成测试 suite 的共享支持模块。

mod vm;

pub use vm::{new_vm, new_vm_with_default_service, run, to_str, EvalResult};
