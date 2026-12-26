//! oxide_test_harness：测试运行器共享的通用测试基础设施。
//!
//! 从 oxide_test262 拆出，承载与 test262 语料无关的通用设施：单测试判定与失败
//! 分类（`judge`）、测试元数据（`meta`）、失败报告（`report`）、累计统计
//! （`stats`）、心跳协议（`heartbeat`）、分片帧协议（`shard_protocol`）、窗口
//! 传输（`window_transport`、`tcp_window_transport`）、监督执行
//! （`supervise`、`safe_supervise`）与 `$262` 宿主对象（`test262_host`）。
//! test262 专属的语料发现、harness 前缀注册表、执行管线与 worker 主循环留在
//! oxide_test262。
//!
//! 类别名与心跳文件头 6 字段（phase index pass fail skip hb_write_errors）是
//! 跨进程契约键，逐字节不变。

pub mod heartbeat;
pub mod judge;
pub mod meta;
pub mod report;
pub mod safe_supervise;
pub mod shard_protocol;
pub mod stats;
pub mod supervise;
pub mod tcp_window_transport;
pub mod test262_host;
pub mod window_transport;

pub use test262_host::register_host_hook;
