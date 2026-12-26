#![doc = "OxideJS 共享内核 forge 层：KernelCore 持 perm/shape/code/prop 四张共享 forge、边界守卫计数与共享缓冲账本。"]
#![allow(clippy::arc_with_non_send_sync)]

mod config;
mod core;
/// kernel 层日志宏。
pub mod kernel_log;
/// 属性模板缓存：按 shape 缓存属性槽位布局，加速属性查找。
pub mod prop_forge;
/// hidden class（shape）共享存储：把对象结构映射为整数 id。
pub mod shape_forge;

/// kernel 运行配置。
pub use config::KernelConfig;
/// 跨 VM 共享内核核心。
pub use core::KernelCore;
