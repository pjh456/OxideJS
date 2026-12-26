#![doc = "OxideJS 跨线程并发原语：通用消息队列与 SharedArrayBuffer 共享字节缓冲。"]

/// 通用消息队列：`crossbeam_channel` 的薄封装，提供命名发送端/接收端类型与统一入口。
pub mod message_queue;
/// 共享字节缓冲：SharedArrayBuffer 的跨线程共享存储（预分配至真实上限，活长原子推进）。
pub mod shared_buffer;

/// 共享字节缓冲账本：存活共享缓冲的预分配真实上限之和。
pub use shared_buffer::SharedBufferLedger;
/// 跨线程共享字节缓冲（SharedArrayBuffer 的共享存储）。
pub use shared_buffer::{SharedBuffer, SharedBufferError};
