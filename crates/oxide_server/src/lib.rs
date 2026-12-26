//! oxide_server：持久 server 子系统（协议数据面、身份注册、执行路径、worker
//! 池与 server 进程主体），从 oxide_cli 的库目标拆出。
//!
//! 常驻进程复用预热池、spawn 成本接近 0；通信走 NDJSON（换行分隔的 JSON）帧，
//! 传输层由 `oxide_net` 的 `Endpoint` 枚举参数化。CLI 侧只留参数解析与命令分派，
//! 集成测试（`oxide_cli` 的 `tests/`）经本 crate 起真实 server 进程主体。

pub mod server;
