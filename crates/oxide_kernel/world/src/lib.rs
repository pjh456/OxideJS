#![doc = "OxideJS 内置对象世界：全部内置原型与构造器的构造、按脏标记选择性重建，以及每会话内核状态。"]
#![allow(clippy::arc_with_non_send_sync)]

/// 内置运行时对象（Object/Array/... 及各自原型）的构造与重建。
pub mod builtin;
/// kernel 会话与内置对象 id。
pub mod kernel;

pub use kernel::{BuiltinDirtySet, BuiltinId, BuiltinSnapshot, KernelSession, NUM_BUILTINS};
