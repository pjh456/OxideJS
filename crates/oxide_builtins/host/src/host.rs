//! 宿主域两个 `VmHost` 子 trait：EventTarget 监听器注册表（登记 / 移除 / 查询）
//! 与 worker 事件交付（派生 / 投递 / 终止 / 自关停 / 轮询 / 交付 / 清理 / 列表）。

use oxide_types::object::JsObject;
use oxide_types::value::JsValue;
use thiserror::Error;

use crate::event_target::ListenerEntry;
use crate::message_value::MessageValue;

/// EventTarget 监听器注册表（per-realm 弱引用，目标对象裸指针为键）。
pub trait HostEventTarget {
    /// 把一条监听器登记追加到目标对象的注册表条目（无条目时新建）。
    ///
    /// # 边界与前提
    /// - `target` 为登记时刻的目标对象指针（弱引用，不保活）；重复登记
    ///   （同 type + callback + capture）由调用方保证不发生。
    /// # 副作用
    /// - 写注册表（内部可变）；`entry` 的 callback 是 GC 对象边，mark 期经根枚举标活。
    fn et_register(&self, target: *mut JsObject, entry: ListenerEntry);
    /// 从目标对象的注册表移除同 type + callback + capture 的监听器条目；
    /// 不存在时 no-op。空集合条目随移除删除（不留空壳）。
    ///
    /// # 副作用
    /// - 写注册表（内部可变）；幂等，重复移除不报错。
    fn et_unregister(&self, target: *mut JsObject, type_si: u32, callback: JsValue, capture: bool);
    /// 查目标对象的监听器条目列表（返回克隆；无条目为空列表）。
    ///
    /// # 边界与前提
    /// - 列表元素含 callback 的 GC 对象边，调用方不得跨用户调用持有
    ///   （GC 可回收目标对象，须在下一次使用前重新查表校验）。
    fn et_lookup(&self, target: *mut JsObject) -> Vec<ListenerEntry>;
}

/// worker 入站邮件（主线程 → worker 线程）：数据 / 错误 / 关停 / 唤醒四面。
///
/// `Send`（`MessageValue` 与 `String` 均 Send），可经 `Sender<WorkerMail>` 跨线程投递。
pub enum WorkerMail {
    /// 数据面：一条结构化克隆消息值，worker rehydrate 后处理。
    Message(MessageValue),
    /// 错误面：主线程向 worker 上报错误（worker 记入未捕获错误槽）。
    Error(String),
    /// 关停信号：worker 退出事件循环。
    Terminate,
    /// 唤醒面：主线程 `Atomics.notify` 唤醒 worker realm 的 waitAsync waiter。
    /// 键 = (共享缓冲地址, 元素字节偏移)，worker 只结算本 realm 已标记条目。
    Wake {
        /// 共享缓冲地址（`Arc<SharedBuffer>` 指针值，跨 realm 恒同）。
        buffer: usize,
        /// 元素字节偏移。
        offset: usize,
        /// 唤醒数（`<= 0` 不唤醒、正无穷全唤醒；worker 按本 realm 已标记条目
        /// 结算，至多该数）。
        count: f64,
    },
}

/// worker 出站邮件（worker 线程 → 主线程）：数据面、错误面、agent 报告面与广播确认面分离。
///
/// `Send`（`MessageValue` 与 `String` 均 Send），可经 `Sender<WorkerOutMail>` 跨线程投递。
pub enum WorkerOutMail {
    /// 数据面：一条结构化克隆消息值，主线程 rehydrate 后交付 onmessage。
    Message(MessageValue),
    /// 错误面：worker 脚本编译或执行失败错误串，主线程交付 onerror。
    Error(String),
    /// agent 报告面：agent 线程 `$262.agent.report(data)` 的字符串形态，
    /// 主线程 `$262.agent.getReport()` 经进程级等待队列取首条。
    Report(String),
    /// 广播确认面：agent 线程收到一次广播（SAB 已入站）即回一条，
    /// 主线程 `$262.agent.broadcast()` 逐 agent 等一条确认。
    Ack,
}

/// 轮询结果：数据面（rehydrate 后的消息值）、错误面（错误串）与消息交付失败面分离。
pub struct WorkerPoll {
    /// 数据面：rehydrate 进主 realm 的消息值列表。
    pub messages: Vec<JsValue>,
    /// 错误面：worker 脚本编译或执行失败错误串列表（交付 onerror）。
    pub errors: Vec<String>,
    /// 消息交付失败面：rehydrate 失败的消息描述列表（交付 onmessageerror）。
    /// 当前架构 rehydrate 不可失败，此面恒空（SAB 真传递的前向钩子）。
    pub message_errors: Vec<String>,
}

/// worker 交付错误面：派生、投递与终止的错误串，与旧 String 结果逐字节一致。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HostError {
    /// worker 编号不在注册表。
    #[error("worker {id} 不存在")]
    WorkerMissing { id: u64 },
    /// 主线程 → worker 通道已断开（worker 线程退出）。
    #[error("worker {id} 通道已断开")]
    ChannelDisconnected { id: u64 },
    /// worker 的 OS 线程异常退出（join 返回错误）。
    #[error("worker {id} 线程异常退出")]
    ThreadExited { id: u64 },
    /// 宿主 worker 实现表未注入（VM 关闭 host 特性时的兜底）。
    #[error("worker host not injected")]
    HostNotInjected,
}

/// worker 事件交付面（宿主侧）：派生 worker、投递与终止消息、轮询与交付邮件、
/// 清理断开 worker、列出活跃 worker 与反查 Worker 对象。
pub trait HostWorkerDelivery {
    /// 派生 worker：建两条通道并 spawn OS 线程跑事件循环，登记注册表，返回新编号。
    ///
    /// `script` 是 worker 程序源码（编译在 worker 线程内完成）；`name` 与 `location`
    /// 物化进 worker 线程 thread-local，供 `self.name` / `self.location` 读取。
    fn spawn_worker(&mut self, script: &str, name: &str, location: &str) -> Result<u64, HostError>;
    /// 向 worker 投递一条消息（入站通道数据面）；`id` 不存在或通道断开返回 `Err`。
    fn worker_post_message(&mut self, id: u64, msg: MessageValue) -> Result<(), HostError>;
    /// 终止 worker：发关停信号、join 线程、移除注册表条目与 Worker 对象条目；
    /// `id` 不存在或线程 panic 返回 `Err`。
    fn worker_terminate(&mut self, id: u64) -> Result<(), HostError>;
    /// 置位 worker 自关停请求位（worker 的 `self.close()`，事件循环每轮检查后退出）。
    fn worker_request_close(&mut self);
    /// 轮询 worker 消息：非阻塞排空 worker → 主线程通道，数据面 rehydrate 进主 realm。
    fn poll_worker_messages(&mut self, id: u64) -> WorkerPoll;
    /// 主线程事件循环消息交付：排空各 worker 通道，错误面逐条交付 onerror、
    /// 消息交付失败面逐条交付 onmessageerror、数据面逐条交付 onmessage 后 drain
    /// 微任务。返回本轮是否交付了任何面（false 时调用方放慢轮询，避免忙等）。
    fn deliver_worker_messages(&mut self) -> bool;
    /// 清理已断开 worker：worker 线程退出后其出站通道断开，join 并移除注册表条目。
    fn cleanup_disconnected_workers(&mut self);
    /// 终止全部 worker 并 join（VM drop 与全量重置路径调用，防线程泄漏）。
    fn shutdown_workers(&mut self);
    /// 列出活跃 worker 编号（升序）。
    fn active_workers(&self) -> Vec<u64>;
    /// 按 worker 编号反查 Worker 对象（注册表查找，GC 根）；编号不存在返回 `None`。
    fn worker_object(&self, id: u64) -> Option<JsValue>;
}
