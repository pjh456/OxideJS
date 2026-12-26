//! oxide_test262 库面：test262 专属库导出。
//!
//! 判定、元数据、报告与 `$262` 宿主对象在 oxide_test_harness，经本面再导出，
//! oxide_vm 与 oxide_async 的测试按原路径复用。runner 二进制经 `main.rs` 引入
//! test262 专属模块（发现、harness 前缀、执行管线、worker）。

pub use oxide_test_harness::judge;
pub use oxide_test_harness::meta;
pub use oxide_test_harness::register_host_hook;
pub use oxide_test_harness::report;
pub use oxide_test_harness::test262_host;
