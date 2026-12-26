//! OxideJS 宿主域内置实现：Event 族、EventTarget、MessageChannel/MessagePort、
//! MessageValue 跨 realm 值传递、BroadcastChannel、structuredClone 与
//! DisposableStack/AsyncDisposableStack。
//!
//! 存储与共享结构常驻 `oxide_runtime_api`：`MapInner` 在 `map` 模块、
//! `SetKey`/`SetInner` 在 `set` 模块、ArrayBuffer 载荷与 TypedArray vtable
//! 在 `array_buffer`/`ta_view`，本 crate 经显式路径取用。worker 事件交付与
//! EventTarget 监听器两个 `VmHost` 子 trait（`HostWorkerDelivery`、
//! `HostEventTarget`）随域迁入本 crate `host` 模块，不再经 `VmHost` 门面组合。

pub mod broadcast_channel;
pub mod disposable_stack;
pub mod event;
pub mod event_target;
pub mod host;
pub mod message_channel;
pub mod message_value;
pub mod structured_clone;
