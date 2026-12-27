#![doc = "OxideJS - session heap: allocation interface, GC state and mark-sweep collector"]
//!
//! session 堆与 GC 的独立 crate：[`heap::Heap`] 分配接口、[`gc_state::GcState`]
//! 堆账目、[`session_gc::SessionGc`] mark-sweep 收集器与 [`session_gc::GcDriver`]
//! 驱动接口。VM 执行状态（[`frames`]、[`suspended`]、[`state`]）与 native
//! 载荷盒核算（[`native_box_dispatch`]）同驻本 crate；`Vm` 侧实现经
//! `oxide_async` 的 `heap_impl` 与 `GcDriver` impl 接入。

#[macro_use]
pub mod heap_log;
pub mod async_pend;
pub mod frames;
pub mod gc_state;
pub mod heap;
pub mod native_box_dispatch;
pub mod session_gc;
pub mod state;
pub mod suspended;

pub use async_pend::{DisposeResumeKind, PendingAsyncDispose, PendingAsyncEscape};
pub use frames::{CallFrame, Completion, ForInIter, ForOfEntry, FrameArgs, FrameContinuation, TryHandler};
pub use gc_state::GcState;
pub use heap::{resolve_weak_key_sweep, Heap};
pub use session_gc::{GcDriver, RootGroup, SessionGc};
pub use state::{
    AsyncGenPhase, AsyncGenRequest, AsyncGeneratorState, AsyncPhase, AsyncState, DelegateStep, GeneratorPhase,
    GeneratorResumeMode, GeneratorState,
};
pub use suspended::SuspendedFrame;
