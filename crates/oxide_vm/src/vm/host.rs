//! 宿主 worker 注入面：`HostWorkerSlot` 函数指针表与 `WorkerHandle` 句柄。
//!
//! worker 线程、事件循环与消息交付的实现在 `oxide_host` crate；本模块只定义
//! VM 侧的注入槽与句柄类型（`oxide_host` 依赖 `oxide_vm`，类型必须留在本侧）。

use std::thread::JoinHandle;

use oxide_kernel::message_queue::{Receiver, Sender};
use oxide_runtime_api::message_value::MessageValue;
use oxide_runtime_api::{WorkerMail, WorkerOutMail, WorkerPoll};

use super::Vm;

/// worker 句柄：主线程对单个 worker 的持有。
///
/// `id` 是单调递增的 worker 编号（主线程分配）；`tx` 是主线程 → worker 通道
/// （发 `WorkerMail`）；`rx_out` 是 worker → 主线程消息通道（收 `WorkerOutMail`，
/// 轮询时 rehydrate 进主 realm）；`handle` 是 OS 线程句柄（终止时 join）。
pub struct WorkerHandle {
    /// worker 编号（主线程分配，单调递增）。
    pub id: u64,
    /// 主线程 → worker 通道（发 `WorkerMail`）。
    pub tx: Sender<WorkerMail>,
    /// worker → 主线程消息通道（收 `WorkerOutMail`）。
    pub rx_out: Receiver<WorkerOutMail>,
    /// OS 线程句柄（终止时 join）。
    pub handle: JoinHandle<()>,
}

/// 宿主 worker 实现注入表：`oxide_host` 各入口的函数指针。
///
/// `Engine` 在首次 run 前经 `Vm::set_host_worker_slot` 注入；`Drop for Vm` 的
/// worker 关停委托本表，未注入时关停无操作。
#[derive(Clone, Copy)]
pub struct HostWorkerSlot {
    /// 派生 worker：建通道并 spawn OS 线程，登记注册表，返回新编号。
    pub spawn_worker: fn(&mut Vm, &str, &str, &str) -> Result<u64, String>,
    /// 向 worker 投递一条消息（入站通道数据面）。
    pub worker_post_message: fn(&mut Vm, u64, MessageValue) -> Result<(), String>,
    /// 终止 worker：发关停信号、join 线程、移除注册表条目。
    pub worker_terminate: fn(&mut Vm, u64) -> Result<(), String>,
    /// 置位 worker 自关停请求位（worker 的 `self.close()`）。
    pub worker_request_close: fn(&mut Vm),
    /// 轮询 worker 消息：排空 worker → 主线程通道，数据面 rehydrate 进主 realm。
    pub poll_worker_messages: fn(&mut Vm, u64) -> WorkerPoll,
    /// 主线程事件循环消息交付：排空各 worker 通道并交付到 Worker 对象。
    pub deliver_worker_messages: fn(&mut Vm) -> bool,
    /// 清理已断开 worker：通道断开即 join 并移除。
    pub cleanup_disconnected_workers: fn(&mut Vm),
    /// 终止全部 worker 并 join（`Drop for Vm` 委托）。
    pub shutdown_workers: fn(&mut Vm),
}
