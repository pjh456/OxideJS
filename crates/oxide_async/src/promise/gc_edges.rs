//! Promise 状态盒的 session GC 支撑：值边、字节核算与释放三类接线。
//! 本体在 oxide_types::promise（执行核心与 Promise 运行时共用），此处再导出
//! 保持 promise 模块内的 `super::` 引用路径。

#[allow(unused_imports)]
pub use oxide_types::promise::{drop_promise_native, promise_native_edges, promise_native_size};
