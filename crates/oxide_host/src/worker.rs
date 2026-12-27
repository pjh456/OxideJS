//! worker 线程基础设施：worker 事件循环、`WorkerHandle` 通道操作与消息交付。
//!
//! 关键约定：
//! - 每 worker 是独立 OS 线程，线程内经 `Vm::with_kernel_core` 建专属 Vm（新 realm），
//!   线程退出即 drop（`Drop for Vm` → `Drop for Realm`）。
//! - `Arc<KernelCore>` 跨线程共享（Send/Sync），字节码缓存跨 worker 命中。
//! - 跨线程消息经 `MessageValue`（Send 中间表示，detach/rehydrate），`JsValue` 不
//!   跨线程（session 堆指针是 realm 局部地址，跨线程无效）。
//! - 主线程 → worker 通道载 `WorkerMail`（数据 / 错误 / 关停 / 唤醒四面）；worker → 主线程
//!   通道载 `WorkerOutMail`（数据 / 错误 / 报告 / 确认四面），主线程轮询时 rehydrate 进主 realm。
//! - worker 脚本编译或执行失败不 panic：经 worker → 主线程通道错误面上报错误串
//!   （主线程交付 onerror），worker 继续事件循环（可被干净终止）。
//! - 本模块入口经 `HostWorkerSlot` 注入 `oxide_vm` 的 Vm（见 `crate::host_worker_slot`）。

use std::sync::Arc;
use std::time::Duration;

use oxide_builtins_host::message_value::{rehydrate_message, MessageValue};
use oxide_compiler_api::CompilerService;
use oxide_kernel::kernel::KernelCore;
use oxide_kernel::message_queue::{channel, Receiver, Sender, Timeout};
use oxide_runtime_api::NativeResult;
use oxide_types::object::JsObject;
use oxide_types::value::JsValue;
use oxide_vm::vm::{Vm, WorkerHandle};
use oxide_vm::{vm_debug, vm_warn};

/// worker 入站邮件（主线程 → worker 线程）：数据 / 错误 / 关停三面。
pub use oxide_builtins_host::host::{HostError, WorkerMail, WorkerOutMail, WorkerPoll};

/// worker 事件循环：在 worker 线程内运行。
///
/// # 步骤
/// 1. 经 `Vm::with_kernel_core` 建专属 Vm（新 realm）并注入编译服务。
/// 2. 注入 worker → 主线程输出通道与名称、位置（thread-local，模式同 `WORKER_OUT_TX`）。
/// 3. 编译 worker 脚本（worker 的程序）；失败则经 worker → 主线程通道错误面上报
///    错误串，不 panic，worker 继续事件循环（可被干净终止）。
/// 4. 编译成功则运行脚本（worker 的程序）；运行期未捕获异常同样经错误面上报。
/// 5. 循环 `recv_timeout(100ms)`：处理 `Message` / `Error` / `Wake` / `Terminate`；
///    超时先结算到期 waitAsync 再查断开。
///
/// # 边界与前提
/// - `script` 是 worker 的程序源码（普通脚本），编译与运行均在 worker 线程内完成。
/// - `name` / `location` 是 worker 的名称与位置（构造器 options.name 与 url），
///   置入 thread-local 供 `self.name` / `self.location` getter 读取。
/// - 超时后查 `rx.is_disconnected()`：主线程全部发送端 drop 即断开，worker 退出。
///
/// # 副作用
/// - 创建并 drop 一个 Vm（退出时 drop 触发 `Drop for Vm` → `Drop for Realm`）。
/// - 置位本线程的 `WORKER_NAME` / `WORKER_LOCATION` thread-local（模式同
///   `WORKER_OUT_TX`，线程退出随 thread-local 释放）。
/// - 每条 `Message` 经 rehydrate → onmessage 交付 → drain_microtasks 处理；
///   编译或执行失败经 `WorkerOutMail::Error` 上报主线程（主线程交付 onerror）。
fn worker_event_loop(
    core: Arc<KernelCore>, compiler: Arc<dyn CompilerService>, script: String, rx: Receiver<WorkerMail>,
    out_tx: Sender<WorkerOutMail>, name: String, location: String,
) {
    // 注入 worker 名称与位置（建 Vm 前：bind_worker 据本线程 thread-local 区分
    // worker realm 与主 realm；self.name / self.location 经 thread-local 读取）。
    crate::bindings::set_worker_identity(name.clone(), location);
    let mut vm = Vm::with_kernel_core(core);
    vm.set_compiler_service(Arc::clone(&compiler));
    // 注入 worker → 主线程输出通道（self.postMessage 经 thread-local 发回主线程）。
    crate::bindings::set_worker_out_tx(out_tx.clone());

    // 编译 worker 脚本（worker 的程序）。失败不 panic：经错误面上报后继续循环。
    let script_module = match compiler.compile_script(&script) {
        Ok(module) => Some(module),
        Err(err) => {
            vm_warn!("worker: script compile failed: {err}");
            let _ = out_tx.send(WorkerOutMail::Error(err.to_string()));
            None
        }
    };

    // 运行脚本（worker 的程序）。运行期未捕获异常经错误面上报，不中断循环。
    if let Some(module) = script_module {
        if let Err(err) = vm.run(&Arc::new(module)) {
            let _ = out_tx.send(WorkerOutMail::Error(err.to_string()));
        }
    }

    // 事件循环：recv_timeout 驱动，超时查断开。
    loop {
        // 自关停请求（self.close()）：事件循环每轮检查，置位即退出。
        if crate::bindings::worker_close_requested() {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(WorkerMail::Message(value)) => {
                // rehydrate → 建 MessageEvent → 交付 self.onmessage → drain 微任务
                // （onmessage 语义替换早期回显语义）。
                deliver_self_message(&mut vm, value);
            }
            Ok(WorkerMail::Error(err)) => {
                // 主线程上报的错误记入 last_uncaught_value。
                vm.last_uncaught_value = Some(vm.new_string(&err));
            }
            Ok(WorkerMail::Wake { buffer, offset, count }) => {
                // 主线程 notify 唤醒本 realm waitAsync：结算全局表本 realm
                // 已标记条目并 drain 反应。
                vm.atomics_wake_realm_waiters(buffer, offset, count);
            }
            Ok(WorkerMail::Terminate) => break,
            Err(Timeout) => {
                // 超时：先结算本 realm 到期的 waitAsync 并跑反应（空闲 worker 无
                // 其他唤醒路径），再查断开：主线程全部发送端 drop 即断开，worker 退出。
                vm.drain_microtasks();
                if rx.is_disconnected() {
                    break;
                }
            }
        }
    }

    // 退出前清本 realm 的 waitAsync 条目：全局表进程级，残留条目悬垂。
    vm.host_waiters.clear(Arc::as_ptr(&vm.kernel_core) as usize, vm.realm_id());
    // 退出：drop(vm) 触发 Drop for Vm → Drop for Realm（per-realm 收尾）。
    drop(vm);
    vm_debug!("worker: event loop exited");
}

/// 派生一个 worker：建 `WorkerHandle` 并 spawn 一个 OS 线程运行事件循环。
///
/// # 步骤
/// 1. 分配 worker 编号（`worker_next_id` 自增）。
/// 2. 建主线程 → worker 与 worker → 主线程两条通道。
/// 3. spawn 线程，线程内建专属 Vm 并进入事件循环（`name` / `location`
///    物化为 `String` 随线程闭包传入，置入 worker 线程 thread-local）。
/// 4. 把 `WorkerHandle` 登记进 `worker_registry`。
///
/// # 边界与前提
/// - `script` 是 worker 的程序源码（普通脚本）；编译在 worker 线程内完成，
///   编译失败经 worker → 主线程通道上报，不 panic。
/// - `name` 是 worker 名称（构造器 options.name，缺省空串）；`location`
///   是 worker 位置（构造器 url 字符串），供 `self.name` / `self.location` 读取。
/// - realm 计数受 512 上界约束（每 worker 一个 realm），worker 数须远低于 512。
///
/// # 返回值
/// 新 worker 的编号。
///
/// # 副作用
/// - 派生一个 OS 线程；登记一个 `WorkerHandle`。
pub fn spawn_worker(vm: &mut Vm, script: &str, name: &str, location: &str) -> Result<u64, HostError> {
    let id = vm.worker_next_id;
    vm.worker_next_id += 1;

    let (tx, rx) = channel::<WorkerMail>();
    let (out_tx, out_rx) = channel::<WorkerOutMail>();

    let core = Arc::clone(vm.kernel_core());
    let compiler = Arc::clone(&vm.compiler);
    let script_owned = script.to_string();
    let name_owned = name.to_string();
    let location_owned = location.to_string();

    let handle = std::thread::spawn(move || {
        worker_event_loop(core, compiler, script_owned, rx, out_tx, name_owned, location_owned);
    });

    let worker = WorkerHandle { id, tx, rx_out: out_rx, handle };
    vm.worker_registry.insert(id, worker);
    Ok(id)
}

/// 向 worker 投递一条消息（经主线程 → worker 通道的 `WorkerMail::Message`）。
///
/// # 边界与前提
/// - `id` 不存在时返回 `Err`。
/// - worker 通道已断开（worker 线程退出）时返回 `Err`，消息归还调用方。
///
/// # 返回值
/// 投递成功 `Ok(())`，失败 `Err`（含错误描述）。
pub fn worker_post_message(vm: &mut Vm, id: u64, msg: MessageValue) -> Result<(), HostError> {
    let worker = vm.worker_registry.get_mut(&id).ok_or(HostError::WorkerMissing { id })?;
    worker
        .tx
        .send(WorkerMail::Message(msg))
        .map_err(|_| HostError::ChannelDisconnected { id })
}

/// 终止 worker：发 `Terminate` 并 join 线程。
///
/// # 步骤
/// 1. 发 `WorkerMail::Terminate`（worker 收到即退出事件循环）。
/// 2. 从 `worker_registry` 移除（取走 `WorkerHandle`）。
/// 3. join 线程（须在句柄 drop 前完成，防线程泄漏）。
/// 4. 从 `worker_objects` 移除 Worker 对象注册表条目（GC 根解除）。
///
/// # 边界与前提
/// - `id` 不存在时返回 `Err`。
/// - 线程 panic 时返回 `Err`。
///
/// # 副作用
/// - 移除一个 `WorkerHandle` 与一条 Worker 对象注册表条目；join 一个 OS 线程。
pub fn worker_terminate(vm: &mut Vm, id: u64) -> Result<(), HostError> {
    // 发关停信号（worker 收到即退出事件循环）。
    if let Some(worker) = vm.worker_registry.get_mut(&id) {
        let _ = worker.tx.send(WorkerMail::Terminate);
    }
    // 从注册表移除并 join 线程（句柄 drop 前必须 join）。
    let worker = vm.worker_registry.remove(&id).ok_or(HostError::WorkerMissing { id })?;
    worker.handle.join().map_err(|_| HostError::ThreadExited { id })?;
    // 解除 Worker 对象注册表条目（GC 根解除，对象可被回收）。
    vm.worker_objects.remove(&id);
    Ok(())
}

/// 置位 worker 自关停请求位（`self.close()` 调用，事件循环每轮检查后退出）。
pub fn worker_request_close(_vm: &mut Vm) {
    crate::bindings::request_worker_close();
}

/// 轮询 worker 消息：排空 worker → 主线程通道，数据面 rehydrate 进主 realm。
///
/// # 步骤
/// 1. 取 `WorkerHandle`（`id` 不存在时返回空轮询结果）。
/// 2. `try_recv` 循环排空 `rx_out`，逐条按信封分面：
///    - `Message` 臂 rehydrate 进主 realm 归数据面。
///    - `Error` 臂错误串原样透传归错误面。
///
/// # 返回值
/// 本批排空的轮询结果（数据 / 错误 / 消息交付失败三面，无消息时各面为空）。
///
/// # 边界与前提
/// - 非阻塞（`try_recv`），不等待新消息。
/// - rehydrate 当前架构不可失败；若未来变可失败，失败面进 `message_errors`
///   （SAB 真传递的前向钩子）。
pub fn poll_worker_messages(vm: &mut Vm, id: u64) -> WorkerPoll {
    let mut poll = WorkerPoll {
        messages: Vec::new(),
        errors: Vec::new(),
        message_errors: Vec::new(),
    };
    // 先排空 worker → 主线程通道到本地列表（注册表借用与 rehydrate 借用
    // 不重叠，避免对 vm 的双重可变借用）。
    let drained: Vec<WorkerOutMail> = {
        let Some(worker) = vm.worker_registry.get_mut(&id) else {
            return poll;
        };
        let mut drained = Vec::new();
        while let Ok(mail) = worker.rx_out.try_recv() {
            drained.push(mail);
        }
        drained
    };
    for mail in &drained {
        match mail {
            WorkerOutMail::Message(mv) => {
                poll.messages.push(rehydrate_message(vm, mv));
            }
            WorkerOutMail::Error(err) => {
                poll.errors.push(err.clone());
            }
            WorkerOutMail::Report(report) => {
                // agent 报告面：入进程级等待队列（getReport 取首条）。
                push_agent_pending(id, report.clone());
            }
            WorkerOutMail::Ack => {
                // 广播确认面：主线程 broadcast 已自行等待消费，此处丢弃。
            }
        }
    }
    poll
}

// ============================== agent 报告面 ==============================

// agent 报告等待队列（thread-local）：worker 出站 `Report` 邮件入队尾（带来源
// worker 编号），主线程 `$262.agent.getReport()` 出队首（空队列返回 null）。
// runner 并行多线程各持独立 Vm 与测试，队列按主线程隔离；编号键 + 取前剪枝：
// 上一测试遗留的报告（来源 worker 已不在注册表）在排空时剪除。
thread_local! {
    static AGENT_PENDING: std::cell::RefCell<std::collections::VecDeque<(u64, String)>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

/// 入队一条 agent 报告（来源 worker 编号 `id`，本主线程队列）。
pub fn push_agent_pending(id: u64, report: String) {
    AGENT_PENDING.with(|q| q.borrow_mut().push_back((id, report)));
}

/// 出队首条 agent 报告（队列空返回 `None`；死编号报告由 poll 剪枝不在此列）。
pub fn agent_report_take() -> Option<String> {
    AGENT_PENDING.with(|q| q.borrow_mut().pop_front().map(|(_, s)| s))
}

/// 排空全部 agent 出站通道的报告面：`Report` 按来源编号入等待队列，其余邮件
/// 丢弃（agent 无 Worker 对象，数据 / 错误 / 确认面不进 onmessage / onerror
/// 交付）；本线程队列中来源编号已不在注册表的死报告一并剪除。
pub fn poll_agent_reports(vm: &mut Vm) {
    let live: std::collections::HashSet<u64> = vm.worker_registry.keys().copied().collect();
    AGENT_PENDING.with(|q| q.borrow_mut().retain(|(id, _)| live.contains(id)));
    let ids: Vec<u64> = vm.worker_registry.keys().copied().collect();
    for id in ids {
        let Some(worker) = vm.worker_registry.get_mut(&id) else {
            continue;
        };
        while let Ok(mail) = worker.rx_out.try_recv() {
            if let WorkerOutMail::Report(report) = mail {
                push_agent_pending(id, report);
            }
        }
    }
}

/// 列出活跃 worker 编号（升序）。
pub fn active_workers(vm: &Vm) -> Vec<u64> {
    let mut ids: Vec<u64> = vm.worker_registry.keys().copied().collect();
    ids.sort_unstable();
    ids
}

/// 终止全部 worker 并 join（`Drop for Vm` 委托，防线程泄漏）。
///
/// # 步骤
/// 1. 收集全部活跃 worker 编号。
/// 2. 逐一 `worker_terminate`（发 `Terminate` + join）。
///
/// # 副作用
/// - 清空 `worker_registry`；join 全部 worker 线程。
pub fn shutdown_workers(vm: &mut Vm) {
    let ids = active_workers(vm);
    for id in ids {
        let _ = worker_terminate(vm, id);
    }
}

/// 按 worker 编号反查 Worker 对象（注册表查找，GC 根）。
///
/// # 返回值
/// 注册表中该编号的 Worker 对象值；编号不存在时 `None`。
pub fn worker_object(vm: &Vm, id: u64) -> Option<JsValue> {
    vm.worker_objects.get(&id).copied()
}

/// 主线程事件循环消息交付：排空 worker → 主线程通道，数据面 rehydrate 进主
/// realm 交付到 Worker 对象的 `onmessage`，错误面交付到 `onerror`，消息交付
/// 失败面交付到 `onmessageerror`。
///
/// # 步骤
/// 1. 遍历活跃 worker 编号。
/// 2. 对每个 worker `poll_worker_messages` 排空通道（数据面 rehydrate 进主 realm）。
/// 3. 反查 Worker 对象（GC 根）。
/// 4. 错误面逐条交付 `onerror`；消息交付失败面逐条交付 `onmessageerror`。
/// 5. 数据面逐条建真实 MessageEvent 经 `dispatchEvent` 交付（注册表查
///    监听器），后 `drain_microtasks`。
///
/// # 返回值
/// 本轮是否交付了任何面（false 时调用方 1ms 轮询，避免忙等）。
///
/// # 边界与前提
/// - 各 handler 缺失或非可调用时静默跳过（邮件已消费，符合浏览器
///   "无 handler 即丢弃"语义）。
/// - 交付前二次 `worker_object` 校验存活（GC 防护）：worker 在事件循环中
///   被终止（注册表条目移除）即停止交付。
///
/// # 副作用
/// - 消费 worker → 主线程通道邮件；触发 `onmessage` / `onerror` /
///   `onmessageerror` 回调与微任务 drain。
pub fn deliver_worker_messages(vm: &mut Vm) -> bool {
    let mut any = false;
    for id in active_workers(vm) {
        let poll = poll_worker_messages(vm, id);
        if poll.messages.is_empty() && poll.errors.is_empty() && poll.message_errors.is_empty() {
            continue;
        }
        any = true;
        // Worker 对象注册表反查（GC 根，注册即存活）。
        let Some(worker_obj) = worker_object(vm, id) else {
            continue;
        };
        // 错误面：逐条经 dispatchEvent 交付 error 事件（编译 / 执行失败）。
        for err in &poll.errors {
            if worker_object(vm, id).is_none() {
                break;
            }
            deliver_error_event(vm, worker_obj, "error", err);
        }
        // 消息交付失败面：逐条经 dispatchEvent 交付 messageerror 事件
        // （当前架构不可达，前向钩子）。
        for msg_err in &poll.message_errors {
            if worker_object(vm, id).is_none() {
                break;
            }
            deliver_error_event(vm, worker_obj, "messageerror", msg_err);
        }
        // 数据面：经 dispatchEvent 交付（注册表查监听器，addEventListener 与
        // 属性 handler 同权；首版属性 handler 尚不支持，8.7 完成）。
        for data in poll.messages {
            // 交付前二次校验存活（GC 防护）：worker 在事件循环中被终止
            // （注册表条目移除）即停止交付。
            if worker_object(vm, id).is_none() {
                break;
            }
            let event = build_message_event(vm, data, "message");
            dispatch_event_on(vm, worker_obj, event);
            vm.drain_microtasks();
        }
    }
    any
}

/// 清理已断开 worker：通道断开即 worker 线程已退出，join 并移除。
///
/// # 步骤
/// 1. 遍历活跃 worker 编号。
/// 2. 对每个 worker 查 `rx_out.is_disconnected()`（worker 线程退出后其
///    发送端 drop，接收端转断开）。
/// 3. 断开者 `worker_terminate`（发 `Terminate` + join + 移除注册表条目）。
///
/// # 副作用
/// - 移除已断开 worker 的注册表条目；join 其 OS 线程。
pub fn cleanup_disconnected_workers(vm: &mut Vm) {
    for id in active_workers(vm) {
        let disconnected = vm.worker_registry.get(&id).is_some_and(|w| w.rx_out.is_disconnected());
        if disconnected {
            let _ = worker_terminate(vm, id);
        }
    }
}

/// 经 `dispatchEvent` 交付事件到目标对象（注册表查监听器，按登记序调用）。
///
/// # 步骤
/// 1. 目标与事件钉入寄存器 0 / 1（GC 根，防交付窗口内被回收）。
/// 2. 调 `event_target_dispatch_event`（this = 目标，实参 = 事件）。
///
/// # 边界与前提
/// - 监听器回调的异常原值上抛（不吞）；无监听器时 no-op（返回 true）。
///
/// # 副作用
/// - 触发监听器回调与 `once` 条目移除；写事件载荷盒（target / 阶段）。
pub fn dispatch_event_on(vm: &mut Vm, target: JsValue, event: JsValue) {
    vm.set_reg(0, target);
    vm.set_reg(1, event);
    let _ = oxide_builtins_host::event_target::event_target_dispatch_event(vm, &[0, 1]);
}

/// 交付错误事件：建事件、经 `dispatchEvent` 交付（注册表查监听器）。
///
/// # 步骤
/// 1. 建错误事件（`type` = `event_type`、`message` = `message`）。
/// 2. 经 `dispatch_event_on` 交付到 `worker_obj`，后 `drain_microtasks`。
///
/// # 边界与前提
/// - `event_type` 是 `"error"` 或 `"messageerror"`。
/// - `worker_obj` 是 `JsValue`（Copy），不跨 `&mut` 持引用。
/// - 无监听器时 `dispatchEvent` 返回 true（no-op）。
///
/// # 副作用
/// - 触发监听器回调与微任务 drain。
pub fn deliver_error_event(vm: &mut Vm, worker_obj: JsValue, event_type: &str, message: &str) {
    let event = build_error_event(vm, event_type, message);
    dispatch_event_on(vm, worker_obj, event);
    vm.drain_microtasks();
}

/// 消息路径建事件对象：建真实 MessageEvent（`data` + `type`，`ports` 空
/// 数组），委托 `message_event_constructor` 构造辅助。
///
/// # 步骤
/// 1. `type` 串物化为 session 串。
/// 2. `data` / `type` 写入寄存器 1 / 2，委托 `message_event_constructor`
///    （按寄存器下标读取）建对象。
///
/// # 返回值
/// 新建的事件对象值（构造失败时返回错误对象值）。
///
/// # 副作用
/// - 新建一个 MessageEvent 盒对象（经 `alloc_object` 入对象表）。
pub fn build_message_event(vm: &mut Vm, data: JsValue, type_str: &str) -> JsValue {
    let type_val = vm.new_string(type_str);
    vm.set_reg(1, data);
    vm.set_reg(2, type_val);
    match crate::bindings::message_event_constructor(vm, &[0, 1, 2]) {
        NativeResult::Ok(v) => v,
        NativeResult::Err(e) => e,
        // 构造辅助只建对象，不产生尾调用（防御臂，不可达）。
        NativeResult::TailCall { .. } => JsValue::undefined(),
    }
}

/// 错误路径建事件对象：建真实 ErrorEvent（`message` 为错误串、`filename`
/// 空串、`lineno` 与 `colno` 为 0、`error` 为 null），委托
/// `build_error_event` 构造辅助。
///
/// # 步骤
/// 1. `type` 与 `message` 串物化为 session 串。
/// 2. `type` / `message` 写入寄存器 1 / 2，委托 `build_error_event`
///    （按寄存器下标读取）建对象。
///
/// # 返回值
/// 新建的事件对象值（构造失败时返回错误对象值）。
///
/// # 副作用
/// - 新建一个 ErrorEvent 盒对象（经 `alloc_object` 入对象表）。
pub fn build_error_event(vm: &mut Vm, type_str: &str, message: &str) -> JsValue {
    let type_val = vm.new_string(type_str);
    let message_val = vm.new_string(message);
    vm.set_reg(1, type_val);
    vm.set_reg(2, message_val);
    match crate::bindings::build_error_event(vm, &[0, 1, 2]) {
        NativeResult::Ok(v) => v,
        NativeResult::Err(e) => e,
        // 构造辅助只建对象，不产生尾调用（防御臂，不可达）。
        NativeResult::TailCall { .. } => JsValue::undefined(),
    }
}

/// worker 侧消息交付：rehydrate 进 worker realm、建 MessageEvent、经
/// `dispatchEvent` 交付到 worker global（注册表查监听器）。
///
/// # 步骤
/// 1. rehydrate 消息值进 worker realm。
/// 2. 建 MessageEvent（data + type "message"）。
/// 3. 取 worker global 对象，经 `dispatch_event_on` 交付，后 `drain_microtasks`。
///
/// # 边界与前提
/// - 无监听器时 `dispatchEvent` 返回 true（消息已消费，符合浏览器
///   "无 handler 即丢弃"语义）。
///
/// # 副作用
/// - 触发监听器回调与微任务 drain。
pub fn deliver_self_message(vm: &mut Vm, value: MessageValue) {
    let data = rehydrate_message(vm, &value);
    let event = build_message_event(vm, data, "message");
    // 取 worker global 对象指针（Ref 守卫在语句块内消费，不跨 &mut 借用长存）。
    let global_ptr = {
        let session = vm.realm.session.borrow();
        session.global_object().as_ptr() as *mut JsObject
    };
    // SAFETY: global_ptr 是当前 session 的 global 对象，存活。
    let global_val = JsValue::from_js_object(global_ptr);
    // 经 dispatchEvent 交付（注册表查监听器，属性 handler 与 addEventListener 同权）。
    dispatch_event_on(vm, global_val, event);
    vm.drain_microtasks();
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_vm::PropOps;
    use std::time::Instant;

    use oxide_compiler::compiler::Compiler;
    use oxide_compiler::DefaultCompilerService;
    use oxide_kernel::kernel::KernelConfig;
    use oxide_parser::Allocator;

    /// 建一个带真实编译服务与宿主 worker 注入表的 Vm（worker 脚本编译需要）。
    /// 注册表与宿主钩子进程级注册一次（OnceLock 保证先于任何 Vm 构造完成）。
    fn vm_with_compiler() -> Vm {
        static INIT: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        INIT.get_or_init(|| {
            crate::register_specs_once();
            crate::register_host_hooks();
        });
        let core = KernelCore::new(KernelConfig::minimal());
        let mut vm = Vm::with_kernel_core(core);
        vm.set_compiler_service(Arc::new(DefaultCompilerService));
        vm.set_host_worker_slot(crate::host_worker_slot());
        vm
    }

    /// 轮询至 worker 上报任意一面邮件（带截止，防 flaky）。
    fn poll_until_mail(vm: &mut Vm, id: u64) -> WorkerPoll {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let poll = vm.poll_worker_messages(id);
            if !poll.messages.is_empty() || !poll.errors.is_empty() || Instant::now() >= deadline {
                return poll;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 端到端：spawn → post → onmessage 回显 → terminate，验证 worker 基础设施闭环。
    #[test]
    fn worker_round_trip() {
        let mut vm = vm_with_compiler();

        // worker 脚本设 addEventListener 回显（注册表交付替换早期 onmessage 属性语义）。
        let id = vm
            .spawn_worker("self.addEventListener('message', function(e) { self.postMessage(e.data); });", "", "")
            .expect("worker 应派生成功");
        assert_eq!(vm.active_workers(), vec![id], "应有唯一活跃 worker");

        vm.worker_post_message(id, MessageValue::Number(42.0)).expect("投递应成功");
        let poll = poll_until_mail(&mut vm, id);
        assert_eq!(poll.messages.len(), 1, "应回显一条消息");
        // 整数值经 number_to_js 归为 Int 表示。
        assert_eq!(poll.messages[0], JsValue::int(42), "回显值应为 42");

        vm.worker_terminate(id).expect("终止应成功");
        assert!(vm.active_workers().is_empty(), "终止后无活跃 worker");
    }

    /// 编译失败不 panic：worker 经错误面上报错误串，主线程可经轮询取回。
    #[test]
    fn worker_script_compile_failure_reports_error() {
        let mut vm = vm_with_compiler();

        let id = vm.spawn_worker("function { 语法错误", "", "").expect("worker 应派生成功");
        let poll = poll_until_mail(&mut vm, id);
        assert!(!poll.errors.is_empty(), "编译失败应经错误面上报错误串");
        assert!(!poll.errors[0].is_empty(), "错误串应非空");
        // 编译失败不再产数据面消息（错误串不伪装成数据）。
        assert!(poll.messages.is_empty(), "编译失败不应产数据面消息");

        vm.worker_terminate(id).expect("终止应成功");
    }

    /// 多 worker 隔离：各 worker 独立 realm，消息不串扰。
    #[test]
    fn multiple_workers_isolated() {
        let mut vm = vm_with_compiler();

        // 两 worker 各设 addEventListener 回显（注册表交付语义）。
        let id_a = vm
            .spawn_worker("self.addEventListener('message', function(e) { self.postMessage(e.data); });", "", "")
            .expect("worker A 应派生成功");
        let id_b = vm
            .spawn_worker("self.addEventListener('message', function(e) { self.postMessage(e.data); });", "", "")
            .expect("worker B 应派生成功");
        assert_eq!(vm.active_workers(), vec![id_a, id_b], "应有两个活跃 worker");

        vm.worker_post_message(id_a, MessageValue::Number(1.0)).expect("投递 A 应成功");
        vm.worker_post_message(id_b, MessageValue::Number(2.0)).expect("投递 B 应成功");

        let poll_a = poll_until_mail(&mut vm, id_a);
        assert_eq!(poll_a.messages[0], JsValue::int(1), "A 应回显 1");
        let poll_b = poll_until_mail(&mut vm, id_b);
        assert_eq!(poll_b.messages[0], JsValue::int(2), "B 应回显 2");

        vm.shutdown_workers();
        assert!(vm.active_workers().is_empty(), "shutdown 后无活跃 worker");
    }

    /// 编译主脚本源码为 `CompiledModule`（测试驱动主 Vm 执行）。
    fn compile_script(source: &str) -> oxide_bytecode::module::CompiledModule {
        let allocator = Allocator::default();
        let program = oxide_parser::parse(&allocator, source).expect("parse 应成功");
        Compiler::new().compile(&program).expect("compile 应成功")
    }

    /// 写 worker 脚本到临时文件（进程 id 加纳秒唯一名防并发单测冲突），返回路径。
    fn write_worker_script(content: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("系统时间应有效")
            .as_nanos();
        let name = format!("oxide_worker_{}_{}.js", std::process::id(), nanos);
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, content).expect("应能写 worker 脚本临时文件");
        path
    }

    /// 读全局属性（缺失返 None）。
    fn global_value_opt(vm: &Vm, name: &str) -> Option<JsValue> {
        let session = vm.realm.session.borrow();
        let global = session.global_object();
        let si = vm.kernel_core().perm_interner().intern(name).0;
        vm.resolve_property(global, si)
    }

    /// 数值值转 f64（int 与 double 两表示）。
    fn as_number(v: &JsValue) -> f64 {
        if v.is_int() {
            v.as_int() as f64
        } else {
            v.as_double()
        }
    }

    /// 端到端：主 → worker → main 双向消息（onmessage 交付、e.data 值）。
    ///
    /// 主脚本建 Worker、设 onmessage、投递 21；worker 脚本收到翻倍回发 42；
    /// 事件循环交付到主 onmessage 置 `globalThis.received`。
    #[test]
    fn worker_e2e_onmessage_round_trip() {
        let mut vm = vm_with_compiler();

        // worker 脚本：收到消息翻倍后回发。
        let worker_path =
            write_worker_script("self.addEventListener('message', function(e) { self.postMessage(e.data * 2); });");
        // 主脚本：建 Worker、设 addEventListener、投递 21。
        let main_script = format!(
            "var w = new Worker('{}'); w.addEventListener('message', function(e) {{ globalThis.received = e.data; }}); w.postMessage(21);",
            worker_path.display()
        );
        vm.run(&Arc::new(compile_script(&main_script))).expect("主脚本应运行");

        // 事件循环轮询至 globalThis.received === 42（带截止，防 flaky）。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            vm.deliver_worker_messages();
            vm.cleanup_disconnected_workers();
            if let Some(v) = global_value_opt(&vm, "received") {
                if as_number(&v) == 42.0 {
                    break;
                }
            }
            if Instant::now() >= deadline {
                panic!("5 秒内未收到回显消息 42");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            as_number(&global_value_opt(&vm, "received").expect("received 应被设置")),
            42.0,
            "回显值应为 42"
        );

        vm.shutdown_workers();
        let _ = std::fs::remove_file(&worker_path);
    }

    /// 端到端：terminate 后注册表清空、二次 postMessage 返 Err。
    #[test]
    fn worker_e2e_terminate() {
        let mut vm = vm_with_compiler();

        let id = vm.spawn_worker("1", "", "").expect("worker 应派生成功");
        assert_eq!(vm.active_workers(), vec![id], "应有唯一活跃 worker");

        vm.worker_terminate(id).expect("终止应成功");
        assert!(vm.active_workers().is_empty(), "终止后无活跃 worker");

        let result = vm.worker_post_message(id, MessageValue::Number(1.0));
        assert!(result.is_err(), "二次 postMessage 应返 Err");
    }

    /// 端到端：realm 回收计数配对（spawn +1、terminate 回基线）。
    #[test]
    fn worker_e2e_realm_reclaimed() {
        let mut vm = vm_with_compiler();
        // 克隆 Arc 解耦借用（kernel_core 返回 &Arc，长存会阻塞后续 &mut 借用）。
        let core = Arc::clone(vm.kernel_core());
        let baseline = core.active_vms();

        let id = vm.spawn_worker("1", "", "").expect("worker 应派生成功");
        // worker 线程异步建 Vm：轮询至 realm 计数 +1（带截止，防 flaky）。
        let deadline = Instant::now() + Duration::from_secs(5);
        while core.active_vms() < baseline + 1 {
            if Instant::now() >= deadline {
                panic!("5 秒内 worker realm 未创建");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(core.active_vms(), baseline + 1, "spawn 后应 +1 realm");

        vm.worker_terminate(id).expect("终止应成功");
        assert_eq!(core.active_vms(), baseline, "terminate 后应回基线");
    }

    /// 端到端：postMessage 不可克隆值抛 DataCloneError、事件循环不挂死。
    #[test]
    fn worker_e2e_data_clone_error() {
        let mut vm = vm_with_compiler();

        let worker_path = write_worker_script("1");
        // 主脚本：建 Worker、postMessage 函数（不可克隆），捕获 DataCloneError。
        let main_script = format!(
            "var w = new Worker('{}'); try {{ w.postMessage(function(){{}}); globalThis.cloneError = false; }} catch (e) {{ globalThis.cloneError = true; }}",
            worker_path.display()
        );
        vm.run(&Arc::new(compile_script(&main_script))).expect("主脚本应运行");

        assert_eq!(
            global_value_opt(&vm, "cloneError"),
            Some(JsValue::bool(true)),
            "postMessage 函数应抛 DataCloneError"
        );
        // worker 仍存活（postMessage 失败不影响 worker）。
        assert!(!vm.active_workers().is_empty(), "worker 应仍存活");

        vm.shutdown_workers();
        let _ = std::fs::remove_file(&worker_path);
    }

    /// 端到端：worker 脚本编译失败，主线程 onerror 被调用（message 非空、type 为 "error"）。
    #[test]
    fn worker_e2e_onerror_compile_failure() {
        let mut vm = vm_with_compiler();

        // worker 脚本：语法错误（编译失败）。
        let worker_path = write_worker_script("function { 语法错误");
        // 主脚本：建 Worker、设 addEventListener('error')，记录 e.message 与 e.type 是否为 "error"。
        let main_script = format!(
            "var w = new Worker('{}'); w.addEventListener('error', function(e) {{ globalThis.err = e.message; globalThis.errIsErrorType = (e.type === \"error\"); }});",
            worker_path.display()
        );
        vm.run(&Arc::new(compile_script(&main_script))).expect("主脚本应运行");

        // 事件循环轮询至 globalThis.err 为字符串（带截止，防 flaky）。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            vm.deliver_worker_messages();
            vm.cleanup_disconnected_workers();
            if let Some(v) = global_value_opt(&vm, "err") {
                if v.is_string() {
                    break;
                }
            }
            if Instant::now() >= deadline {
                panic!("5 秒内 onerror 未被调用");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // message 非空。
        let err = global_value_opt(&vm, "err").expect("err 应被设置");
        assert!(err.is_string(), "err 应为字符串");
        let err_text = vm.lookup_str(err).expect("err 应可读");
        assert!(!err_text.is_empty(), "err 应非空");
        // type 为 "error"。
        assert_eq!(
            global_value_opt(&vm, "errIsErrorType"),
            Some(JsValue::bool(true)),
            "事件 type 应为 \"error\""
        );

        vm.shutdown_workers();
        let _ = std::fs::remove_file(&worker_path);
    }

    /// 端到端：worker 脚本顶层 throw（执行失败），主线程 onerror 被调用（message 含错误文本）。
    #[test]
    fn worker_e2e_onerror_runtime_failure() {
        let mut vm = vm_with_compiler();

        // worker 脚本：顶层 throw（执行失败）。
        let worker_path = write_worker_script("throw new Error('boom');");
        // 主脚本：建 Worker、设 addEventListener('error')，记录 e.message。
        let main_script = format!(
            "var w = new Worker('{}'); w.addEventListener('error', function(e) {{ globalThis.err = e.message; }});",
            worker_path.display()
        );
        vm.run(&Arc::new(compile_script(&main_script))).expect("主脚本应运行");

        // 事件循环轮询至 globalThis.err 为字符串（带截止，防 flaky）。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            vm.deliver_worker_messages();
            vm.cleanup_disconnected_workers();
            if let Some(v) = global_value_opt(&vm, "err") {
                if v.is_string() {
                    break;
                }
            }
            if Instant::now() >= deadline {
                panic!("5 秒内 onerror 未被调用");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // message 含错误文本 "boom"。
        let err = global_value_opt(&vm, "err").expect("err 应被设置");
        let err_text = vm.lookup_str(err).expect("err 应可读");
        assert!(err_text.contains("boom"), "err 应含错误文本 \"boom\"，实际为 {err_text}");

        vm.shutdown_workers();
        let _ = std::fs::remove_file(&worker_path);
    }

    /// 端到端：worker 脚本编译失败，主线程 onerror 收到真实 ErrorEvent
    /// （e instanceof ErrorEvent 与 e instanceof Event 均真）。
    #[test]
    fn worker_e2e_onerror_is_error_event() {
        let mut vm = vm_with_compiler();

        // worker 脚本：语法错误（编译失败）。
        let worker_path = write_worker_script("function { 语法错误");
        // 主脚本：建 Worker、设 addEventListener('error')，记录 instanceof 结果。
        let main_script = format!(
            "var w = new Worker('{}'); w.addEventListener('error', function(e) {{ globalThis.isEE = e instanceof ErrorEvent; globalThis.isE = e instanceof Event; }});",
            worker_path.display()
        );
        vm.run(&Arc::new(compile_script(&main_script))).expect("主脚本应运行");

        // 事件循环轮询至 globalThis.isEE 被设置（带截止，防 flaky）。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            vm.deliver_worker_messages();
            vm.cleanup_disconnected_workers();
            if global_value_opt(&vm, "isEE").is_some() {
                break;
            }
            if Instant::now() >= deadline {
                panic!("5 秒内 onerror 未被调用");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(global_value_opt(&vm, "isEE"), Some(JsValue::bool(true)), "事件应 instanceof ErrorEvent");
        assert_eq!(global_value_opt(&vm, "isE"), Some(JsValue::bool(true)), "事件应 instanceof Event");

        vm.shutdown_workers();
        let _ = std::fs::remove_file(&worker_path);
    }

    /// 端到端：带 name 的 Worker 内 self.name 为 name、self.location 为 url 字符串；
    /// 无 options 的 Worker 内 self.name 为空串。
    #[test]
    fn worker_e2e_name_and_location() {
        let mut vm = vm_with_compiler();

        // worker 脚本：收到消息后回发 self.name 与 self.location（以 | 连接）。
        let worker_script =
            "self.addEventListener('message', function(e) { self.postMessage(self.name + '|' + self.location); });";
        let path_a = write_worker_script(worker_script);
        let path_b = write_worker_script(worker_script);
        // 主脚本：A 带 options.name 建 Worker、B 无 options，各自回发后记录。
        let main_script = format!(
            "var wa = new Worker('{a}', {{ name: 'n' }}); var wb = new Worker('{b}'); \
             wa.addEventListener('message', function(e) {{ globalThis.idA = e.data; }}); \
             wb.addEventListener('message', function(e) {{ globalThis.idB = e.data; }}); \
             wa.postMessage('check'); wb.postMessage('check');",
            a = path_a.display(),
            b = path_b.display()
        );
        vm.run(&Arc::new(compile_script(&main_script))).expect("主脚本应运行");

        // 事件循环轮询至两个回发都到达（带截止，防 flaky）。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            vm.deliver_worker_messages();
            vm.cleanup_disconnected_workers();
            let a = global_value_opt(&vm, "idA");
            let b = global_value_opt(&vm, "idB");
            if a.is_some_and(|v| v.is_string()) && b.is_some_and(|v| v.is_string()) {
                break;
            }
            if Instant::now() >= deadline {
                panic!("5 秒内未收齐 self.name 与 self.location 回发");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // A：self.name 为 "n"、self.location 为 url 字符串。
        let id_a = global_value_opt(&vm, "idA").expect("idA 应被设置");
        let id_a_text = vm.lookup_str(id_a).expect("idA 应可读");
        assert_eq!(
            id_a_text,
            format!("n|{}", path_a.display()),
            "带 name 的 worker 内 self.name 应为 \"n\"、self.location 应为 url 字符串"
        );
        // B：无 options 时 self.name 为空串、self.location 仍为 url 字符串。
        let id_b = global_value_opt(&vm, "idB").expect("idB 应被设置");
        let id_b_text = vm.lookup_str(id_b).expect("idB 应可读");
        assert_eq!(
            id_b_text,
            format!("|{}", path_b.display()),
            "无 options 的 worker 内 self.name 应为空串、self.location 应为 url 字符串"
        );

        vm.shutdown_workers();
        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    /// 端到端：importScripts 同步执行文件（lib.js 设全局变量，importScripts 后
    /// 立即可读）；worker 脚本内 typeof importScripts 为 "function"、
    /// self.importScripts === importScripts。
    #[test]
    fn worker_e2e_import_scripts() {
        let mut vm = vm_with_compiler();

        // lib.js：设全局变量。
        let lib_path = write_worker_script("globalThis.libValue = 7;");
        // worker 脚本：顶层 importScripts，收到消息后回发读取结果。
        let worker_script = format!(
            "importScripts('{lib}'); \
             self.addEventListener('message', function(e) {{ self.postMessage(\
             globalThis.libValue + '|' + (typeof importScripts) + '|' + (self.importScripts === importScripts)); }});",
            lib = lib_path.display()
        );
        let worker_path = write_worker_script(&worker_script);
        // 主脚本：建 Worker、投递消息触发回发。
        let main_script = format!(
            "var w = new Worker('{path}'); w.addEventListener('message', function(e) {{ globalThis.got = e.data; }}); w.postMessage('go');",
            path = worker_path.display()
        );
        vm.run(&Arc::new(compile_script(&main_script))).expect("主脚本应运行");

        // 事件循环轮询至 globalThis.got 被设置（带截止，防 flaky）。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            vm.deliver_worker_messages();
            vm.cleanup_disconnected_workers();
            if global_value_opt(&vm, "got").is_some() {
                break;
            }
            if Instant::now() >= deadline {
                panic!("5 秒内未收到 importScripts 回发");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let got = global_value_opt(&vm, "got").expect("got 应被设置");
        let got_text = vm.lookup_str(got).expect("got 应可读");
        assert_eq!(
            got_text, "7|function|true",
            "lib.js 应同步执行、importScripts 应为 function 且经 self 可达"
        );

        vm.shutdown_workers();
        let _ = std::fs::remove_file(&worker_path);
        let _ = std::fs::remove_file(&lib_path);
    }

    /// 端到端：importScripts 多 URL 按序执行（a 先于 b）。
    #[test]
    fn worker_e2e_import_scripts_multiple_urls_in_order() {
        let mut vm = vm_with_compiler();

        // a.js 与 b.js 各向 globalThis.order 追加一段。
        let path_a = write_worker_script("globalThis.order = (globalThis.order || '') + 'a';");
        let path_b = write_worker_script("globalThis.order = (globalThis.order || '') + 'b';");
        let worker_script = format!(
            "importScripts('{a}', '{b}'); \
             self.addEventListener('message', function(e) {{ self.postMessage(globalThis.order); }});",
            a = path_a.display(),
            b = path_b.display()
        );
        let worker_path = write_worker_script(&worker_script);
        let main_script = format!(
            "var w = new Worker('{path}'); w.addEventListener('message', function(e) {{ globalThis.got = e.data; }}); w.postMessage('go');",
            path = worker_path.display()
        );
        vm.run(&Arc::new(compile_script(&main_script))).expect("主脚本应运行");

        // 事件循环轮询至 globalThis.got 被设置（带截止，防 flaky）。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            vm.deliver_worker_messages();
            vm.cleanup_disconnected_workers();
            if global_value_opt(&vm, "got").is_some() {
                break;
            }
            if Instant::now() >= deadline {
                panic!("5 秒内未收到 importScripts 回发");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let got = global_value_opt(&vm, "got").expect("got 应被设置");
        let got_text = vm.lookup_str(got).expect("got 应可读");
        assert_eq!(got_text, "ab", "多 URL 应按实参顺序执行");

        vm.shutdown_workers();
        let _ = std::fs::remove_file(&worker_path);
        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    /// 端到端：importScripts 文件不存在抛 TypeError、语法错误抛 SyntaxError、
    /// 脚本运行期异常原值透传。
    #[test]
    fn worker_e2e_import_scripts_errors() {
        let mut vm = vm_with_compiler();

        // bad.js：语法错误（编译失败）；throw.js：顶层抛字符串（运行期异常）。
        let bad_path = write_worker_script("function { 语法错误");
        let throw_path = write_worker_script("throw 'boom';");
        let worker_script = format!(
            "var r1 = 'none'; try {{ importScripts('{missing}'); }} catch (e) {{ r1 = e.constructor.name; }} \
             var r2 = 'none'; try {{ importScripts('{bad}'); }} catch (e) {{ r2 = e.constructor.name; }} \
             var r3 = 'none'; try {{ importScripts('{throw}'); }} catch (e) {{ r3 = String(e); }} \
             self.addEventListener('message', function(e) {{ self.postMessage(r1 + '|' + r2 + '|' + r3); }});",
            missing = "/nonexistent/oxide_import_scripts_missing.js",
            bad = bad_path.display(),
            throw = throw_path.display()
        );
        let worker_path = write_worker_script(&worker_script);
        let main_script = format!(
            "var w = new Worker('{path}'); w.addEventListener('message', function(e) {{ globalThis.got = e.data; }}); w.postMessage('go');",
            path = worker_path.display()
        );
        vm.run(&Arc::new(compile_script(&main_script))).expect("主脚本应运行");

        // 事件循环轮询至 globalThis.got 被设置（带截止，防 flaky）。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            vm.deliver_worker_messages();
            vm.cleanup_disconnected_workers();
            if global_value_opt(&vm, "got").is_some() {
                break;
            }
            if Instant::now() >= deadline {
                panic!("5 秒内未收到 importScripts 回发");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let got = global_value_opt(&vm, "got").expect("got 应被设置");
        let got_text = vm.lookup_str(got).expect("got 应可读");
        assert_eq!(
            got_text, "TypeError|SyntaxError|boom",
            "文件不存在应抛 TypeError、语法错误应抛 SyntaxError、运行期异常应原值透传"
        );

        vm.shutdown_workers();
        let _ = std::fs::remove_file(&worker_path);
        let _ = std::fs::remove_file(&bad_path);
        let _ = std::fs::remove_file(&throw_path);
    }

    /// onmessageerror 交付辅助：无自然触发，直接单测交付辅助（handler 被调用、
    /// 事件 type 为 "messageerror"）。不钉触发可达性（当前架构不可达）。
    #[test]
    fn onmessageerror_delivery_helper() {
        let mut vm = vm_with_compiler();

        // 建 Worker 对象、设 addEventListener('messageerror')（记录 e.message 与 e.type）。
        let worker_path = write_worker_script("1");
        let main_script = format!(
            "var w = new Worker('{}'); w.addEventListener('messageerror', function(e) {{ globalThis.me = e.message; globalThis.meIsMessageErrorType = (e.type === \"messageerror\"); }}); globalThis.w = w;",
            worker_path.display()
        );
        vm.run(&Arc::new(compile_script(&main_script))).expect("主脚本应运行");

        // 取 Worker 对象，直接调交付辅助（模拟 rehydrate 失败，经 dispatchEvent 交付）。
        let worker_obj = global_value_opt(&vm, "w").expect("w 应被设置");
        deliver_error_event(&mut vm, worker_obj, "messageerror", "合成 rehydrate 失败");

        // 断言 handler 被调用、message 为错误串、type 为 "messageerror"。
        let me = global_value_opt(&vm, "me").expect("me 应被设置");
        let me_text = vm.lookup_str(me).expect("me 应可读");
        assert_eq!(me_text, "合成 rehydrate 失败", "message 应为错误串");
        assert_eq!(
            global_value_opt(&vm, "meIsMessageErrorType"),
            Some(JsValue::bool(true)),
            "事件 type 应为 \"messageerror\""
        );

        vm.shutdown_workers();
        let _ = std::fs::remove_file(&worker_path);
    }

    #[test]
    fn host_error_display_strings() {
        assert_eq!(HostError::WorkerMissing { id: 3 }.to_string(), "worker 3 不存在");
        assert_eq!(HostError::ChannelDisconnected { id: 3 }.to_string(), "worker 3 通道已断开");
        assert_eq!(HostError::ThreadExited { id: 3 }.to_string(), "worker 3 线程异常退出");
        assert_eq!(HostError::HostNotInjected.to_string(), "worker host not injected");
    }

    /// 跨线程 Atomics.wait 三臂：worker 存值后回传共享缓冲，主线程等待。
    /// r1 not-equal（值已变）、r2 ok（跨线程 condvar 唤醒，醒后重读等值）、
    /// r3 timed-out（无唤醒到达超时）。
    #[test]
    fn worker_e2e_atomics_wait_cross_thread() {
        let mut vm = vm_with_compiler();
        let worker_path = write_worker_script(
            "self.addEventListener('message', function(e) { var ta = new Int32Array(e.data); Atomics.store(ta, 0, 1); Atomics.store(ta, 1, 2); self.postMessage(e.data); });",
        );
        let main_script = format!(
            "var w = new Worker('{}'); globalThis.sab = new SharedArrayBuffer(8); w.addEventListener('message', function(e) {{ var ta = new Int32Array(e.data); globalThis.r1 = Atomics.wait(ta, 0, 0, 5000); globalThis.r2 = Atomics.wait(ta, 1, 2, 5000); globalThis.r3 = Atomics.wait(ta, 0, 1, 20); }}); w.postMessage(globalThis.sab);",
            worker_path.display()
        );
        vm.run(&Arc::new(compile_script(&main_script))).expect("主脚本应运行");

        // 取主线程投递的共享缓冲 Arc，派通知线程：每 20 毫秒对 idx1（字节偏移 4）
        // 重发 notify，唤醒 1 个阻塞槽或到截止即停。worker 未登记 r2 前 notify 返 0，
        // 重发无害，与 woken_by_main_notify 同型。
        let sab_val = global_value_opt(&vm, "sab").expect("sab 应被设置");
        let sab_obj = unsafe { &*sab_val.as_js_object_ptr() };
        let payload_ptr = oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_payload_ptr(sab_obj)
            .expect("SAB 载荷应在场");
        let sab_arc = unsafe { Arc::clone(&(*payload_ptr).buffer) };
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if sab_arc.notify(4, usize::MAX) >= 1 {
                    break;
                }
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });

        // 事件循环轮询至 r3 被设置（带截止，防 flaky）。
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            vm.deliver_worker_messages();
            vm.cleanup_disconnected_workers();
            if global_value_opt(&vm, "r3").is_some() {
                break;
            }
            if Instant::now() >= deadline {
                panic!("10 秒内 r3 未被设置");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            vm.lookup_str(global_value_opt(&vm, "r1").expect("r1 应被设置"))
                .expect("r1 应可读"),
            "not-equal"
        );
        assert_eq!(
            vm.lookup_str(global_value_opt(&vm, "r2").expect("r2 应被设置"))
                .expect("r2 应可读"),
            "ok"
        );
        assert_eq!(
            vm.lookup_str(global_value_opt(&vm, "r3").expect("r3 应被设置"))
                .expect("r3 应可读"),
            "timed-out"
        );

        vm.shutdown_workers();
        let _ = std::fs::remove_file(&worker_path);
    }

    /// 跨线程 Atomics.waitAsync：worker 登记 waiter 后主线程 notify，远端条目
    /// 计数并发 Wake 邮件，worker 结算 promise 回传 "ok"。
    #[test]
    fn worker_e2e_atomics_wait_async_cross_thread() {
        let mut vm = vm_with_compiler();
        let worker_path = write_worker_script(
            "self.addEventListener('message', function(e) { var ta = new Int32Array(e.data); var r = Atomics.waitAsync(ta, 0, 0); self.postMessage(r.async); r.value.then(function(v) { self.postMessage(v); }); });",
        );
        let main_script = format!(
            "var w = new Worker('{}'); globalThis.sab = new SharedArrayBuffer(4); globalThis.ta = new Int32Array(globalThis.sab); w.addEventListener('message', function(e) {{ if (e.data === true) {{ globalThis.asyncFlag = true; }} else {{ globalThis.settled = e.data; }} }}); w.postMessage(globalThis.sab);",
            worker_path.display()
        );
        vm.run(&Arc::new(compile_script(&main_script))).expect("主脚本应运行");

        // 轮询至 worker 登记 waitAsync（asyncFlag === true）。
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            vm.deliver_worker_messages();
            vm.cleanup_disconnected_workers();
            if global_value_opt(&vm, "asyncFlag") == Some(JsValue::bool(true)) {
                break;
            }
            if Instant::now() >= deadline {
                panic!("10 秒内 worker 未登记 waitAsync");
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        // 主线程 Atomics.notify：远端 waiter 计数（至少 1）并发 Wake 邮件。worker
        // 登记与主侧 notify 之间有调度竞态，重发直至计入远端，与 woken_by_main_notify 同型。
        let ta = global_value_opt(&vm, "ta").expect("ta 应被设置");
        let notify_deadline = Instant::now() + Duration::from_secs(10);
        loop {
            vm.set_reg(1, ta);
            vm.set_reg(2, JsValue::int(0));
            vm.set_reg(3, JsValue::int(1));
            match oxide_builtins_typed_arrays::atomics::atomics_notify(&mut vm, &[0, 1, 2, 3]) {
                NativeResult::Ok(v) if v.is_int() && v.as_int() >= 1 => break,
                NativeResult::Ok(_) => {}
                NativeResult::Err(_) => panic!("notify 不应抛错"),
                NativeResult::TailCall { .. } => panic!("notify 不应产生尾调用"),
            }
            if Instant::now() >= notify_deadline {
                panic!("10 秒内 notify 未计入远端 waiter");
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        // 轮询至 worker 结算 promise 并回传 "ok"。settled 可能先以非字符串形态
        // 落位（消息竞态），以字符串形态为准再断言。
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            vm.deliver_worker_messages();
            vm.cleanup_disconnected_workers();
            if global_value_opt(&vm, "settled").is_some_and(|v| v.is_string()) {
                break;
            }
            if Instant::now() >= deadline {
                panic!("10 秒内 worker 未回传结算值");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            vm.lookup_str(global_value_opt(&vm, "settled").expect("settled 应被设置"))
                .expect("settled 应可读"),
            "ok"
        );

        vm.shutdown_workers();
        let _ = std::fs::remove_file(&worker_path);
    }

    /// 端到端：worker 内 Atomics.wait 真阻塞（condvar），主线程 Atomics.notify
    /// 经共享缓冲等待表唤醒它；worker 醒后回传 "ok"。与 waitAsync 邮件路径
    /// 分开覆盖：本测试走 buf.notify 的 condvar 臂。
    #[test]
    fn worker_e2e_atomics_wait_woken_by_main_notify() {
        let mut vm = vm_with_compiler();
        let worker_path = write_worker_script(
            "self.addEventListener('message', function(e) { var ta = new Int32Array(e.data); self.postMessage(Atomics.wait(ta, 0, 0, 5000)); });",
        );
        let main_script = format!(
            "var w = new Worker('{}'); globalThis.sab = new SharedArrayBuffer(4); globalThis.ta = new Int32Array(globalThis.sab); w.addEventListener('message', function(e) {{ globalThis.waitResult = e.data; }}); w.postMessage(globalThis.sab);",
            worker_path.display()
        );
        vm.run(&Arc::new(compile_script(&main_script))).expect("主脚本应运行");

        // 轮询至 worker 进入阻塞等待：notify 反复重发直至唤醒 1 个阻塞槽
        // （worker 未登记前 buf.notify 返 0，重发无害）。
        let ta = global_value_opt(&vm, "ta").expect("ta 应被设置");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            vm.set_reg(1, ta);
            vm.set_reg(2, JsValue::int(0));
            vm.set_reg(3, JsValue::int(1));
            match oxide_builtins_typed_arrays::atomics::atomics_notify(&mut vm, &[0, 1, 2, 3]) {
                NativeResult::Ok(v) if v.is_int() && v.as_int() == 1 => break,
                NativeResult::Ok(_) => {}
                NativeResult::Err(_) => panic!("notify 不应抛错"),
                NativeResult::TailCall { .. } => panic!("notify 不应产生尾调用"),
            }
            if Instant::now() >= deadline {
                panic!("10 秒内 notify 未唤醒 worker 的阻塞 wait");
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        // 轮询至 worker 醒后回传结算值。
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            vm.deliver_worker_messages();
            vm.cleanup_disconnected_workers();
            if global_value_opt(&vm, "waitResult").is_some() {
                break;
            }
            if Instant::now() >= deadline {
                panic!("10 秒内 worker 未回传结算值");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            vm.lookup_str(global_value_opt(&vm, "waitResult").expect("waitResult 应被设置"))
                .expect("waitResult 应可读"),
            "ok"
        );

        vm.shutdown_workers();
        let _ = std::fs::remove_file(&worker_path);
    }

    /// 端到端：空闲 worker 的 waitAsync 短超时经 recv_timeout 超时分支结算为
    /// "timed-out" 并回传。主线程登记后不再发消息，只有超时分支 drain 能结算。
    #[test]
    fn worker_e2e_atomics_wait_async_idle_timeout() {
        let mut vm = vm_with_compiler();
        let worker_path = write_worker_script(
            "var ta = new Int32Array(new SharedArrayBuffer(4)); var r = Atomics.waitAsync(ta, 0, 0, 1); self.postMessage(r.async); r.value.then(function(v) { self.postMessage(v); });",
        );
        let main_script = format!(
            "var w = new Worker('{}'); w.addEventListener('message', function(e) {{ if (e.data === true) {{ globalThis.asyncFlag = true; }} else {{ globalThis.settled = e.data; }} }});",
            worker_path.display()
        );
        vm.run(&Arc::new(compile_script(&main_script))).expect("主脚本应运行");

        // 轮询至 worker 回传结算值 "timed-out"。worker 空闲，结算只经超时分支。
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            vm.deliver_worker_messages();
            vm.cleanup_disconnected_workers();
            if global_value_opt(&vm, "settled").is_some_and(|v| v.is_string()) {
                break;
            }
            if Instant::now() >= deadline {
                panic!("10 秒内空闲 worker 未结算超时 waitAsync");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(global_value_opt(&vm, "asyncFlag"), Some(JsValue::bool(true)), "worker 应先登记 waitAsync");
        assert_eq!(
            vm.lookup_str(global_value_opt(&vm, "settled").expect("settled 应被设置"))
                .expect("settled 应可读"),
            "timed-out"
        );

        vm.shutdown_workers();
        let _ = std::fs::remove_file(&worker_path);
    }

    /// 连续 notify 不重复计远端条目：第一次计 1 条并标记，第二次计下一条，
    /// 第三次返 0（全部已标记）。
    #[test]
    fn wake_consecutive_notify_counts_remote_once() {
        let mut vm = vm_with_compiler();
        vm.run(&Arc::new(compile_script(
            "globalThis.p1 = new Promise(function(r) { globalThis.r1 = r; }); globalThis.p2 = new Promise(function(r) { globalThis.r2 = r; });",
        )))
        .expect("主脚本应运行");
        let buf = Arc::new(oxide_kernel::SharedBuffer::new(
            Arc::new(oxide_kernel::SharedBufferLedger::new()),
            vec![0u8; 64],
        ));
        let off = 32;
        let core = Arc::as_ptr(&vm.kernel_core) as usize;
        let p1 = global_value_opt(&vm, "p1").expect("p1 应存在");
        let p2 = global_value_opt(&vm, "p2").expect("p2 应存在");
        vm.host_waiters.register(&buf, off, p1, core, 99, 0.0);
        vm.host_waiters.register(&buf, off, p2, core, 99, 0.0);
        let this: *mut Vm = &mut vm;
        let n1 = unsafe { (*this).host_waiters.wake(&mut *this, &buf, off, 1.0) };
        let n2 = unsafe { (*this).host_waiters.wake(&mut *this, &buf, off, 1.0) };
        let n3 = unsafe { (*this).host_waiters.wake(&mut *this, &buf, off, 1.0) };
        assert_eq!((n1, n2, n3), (1, 1, 0), "连续 notify 只计未标记条目");
        vm.host_waiters.clear(core, 99);
    }

    /// 非 Promise 值在登记门丢弃：整数登记不入表，wake 返 0 且不 panic；
    /// 同键再登记真实 Promise 仍可唤醒并以 "ok" 结算。
    #[test]
    fn register_non_promise_dropped_wake_returns_zero() {
        let mut vm = vm_with_compiler();
        vm.run(&Arc::new(compile_script(
            "globalThis.p = new Promise(function(r) { globalThis.r = r; }); globalThis.p.then(function(v) { globalThis.settled = v; });",
        )))
        .expect("主脚本应运行");
        let buf = Arc::new(oxide_kernel::SharedBuffer::new(
            Arc::new(oxide_kernel::SharedBufferLedger::new()),
            vec![0u8; 64],
        ));
        let off = 32;
        let core = Arc::as_ptr(&vm.kernel_core) as usize;
        let realm = vm.realm_id();
        vm.host_waiters.register(&buf, off, JsValue::int(7), core, realm, 0.0);
        let this: *mut Vm = &mut vm;
        let n0 = unsafe { (*this).host_waiters.wake(&mut *this, &buf, off, 1.0) };
        assert_eq!(n0, 0, "整数登记不入表，wake 应返 0");
        let p = global_value_opt(&vm, "p").expect("p 应存在");
        vm.host_waiters.register(&buf, off, p, core, realm, 0.0);
        let n1 = unsafe { (*this).host_waiters.wake(&mut *this, &buf, off, 1.0) };
        assert_eq!(n1, 1, "Promise 登记应可唤醒");
        vm.drain_microtasks();
        assert_eq!(
            vm.lookup_str(global_value_opt(&vm, "settled").expect("settled 应被结算"))
                .expect("settled 应可读"),
            "ok"
        );
        vm.host_waiters.clear(core, realm);
    }

    /// Vm trait 路径的 promise 工厂返回可登记原生 Promise：经 `HostAtomics`
    /// trait 登记后 wake 以 "ok" 结算（生产 waitAsync 路径不变）。
    #[test]
    fn vm_trait_promise_factory_registrable() {
        let mut vm = vm_with_compiler();
        vm.run(&Arc::new(compile_script(
            "globalThis.attach = function(p, cb) { p.then(cb); }; globalThis.cb = function(v) { globalThis.settled = v; };",
        )))
        .expect("主脚本应运行");
        let buf = Arc::new(oxide_kernel::SharedBuffer::new(
            Arc::new(oxide_kernel::SharedBufferLedger::new()),
            vec![0u8; 64],
        ));
        let off = 48;
        let core = Arc::as_ptr(&vm.kernel_core) as usize;
        let realm = vm.realm_id();
        let p = oxide_runtime_api::HostAtomics::atomics_new_waiter_promise(&mut vm);
        assert!(!p.is_undefined(), "Vm trait 路径应返回真实 promise");
        // 给工厂 promise 挂 then 反应：结算后 "ok" 入全局。
        let attach_fn = global_value_opt(&vm, "attach").expect("attach 应存在");
        let cb = global_value_opt(&vm, "cb").expect("cb 应存在");
        vm.call_function_sync(attach_fn, JsValue::undefined(), &[p, cb])
            .expect("attach 调用应成功");
        vm.host_waiters.register(&buf, off, p, core, realm, 0.0);
        let this: *mut Vm = &mut vm;
        let n = unsafe { (*this).host_waiters.wake(&mut *this, &buf, off, 1.0) };
        assert_eq!(n, 1, "Vm trait 路径 promise 应可登记可唤醒");
        vm.drain_microtasks();
        assert_eq!(
            vm.lookup_str(global_value_opt(&vm, "settled").expect("settled 应被结算"))
                .expect("settled 应可读"),
            "ok"
        );
        vm.host_waiters.clear(core, realm);
    }

    /// 经 `HostAtomics` trait 走 Vm 委托登记与唤醒：真实 Promise 以 "ok" 结算；
    /// undefined 占位被登记门丢弃，wake 计数为 0 且不 panic。
    #[test]
    fn vm_trait_register_and_wake_roundtrip() {
        let mut vm = vm_with_compiler();
        vm.run(&Arc::new(compile_script(
            "globalThis.p = new Promise(function(r) { globalThis.r = r; }); globalThis.p.then(function(v) { globalThis.settled = v; });",
        )))
        .expect("主脚本应运行");
        let buf = Arc::new(oxide_kernel::SharedBuffer::new(
            Arc::new(oxide_kernel::SharedBufferLedger::new()),
            vec![0u8; 64],
        ));
        let off = 56;
        let p = global_value_opt(&vm, "p").expect("p 应存在");
        oxide_runtime_api::HostAtomics::atomics_register_waiter(&mut vm, &buf, off, p, 0.0);
        let n = oxide_runtime_api::HostAtomics::atomics_wake_waiters(&mut vm, &buf, off, 1.0);
        assert_eq!(n, 1, "trait 路径登记的 promise 应可唤醒");
        vm.drain_microtasks();
        assert_eq!(
            vm.lookup_str(global_value_opt(&vm, "settled").expect("settled 应被结算"))
                .expect("settled 应可读"),
            "ok"
        );
        oxide_runtime_api::HostAtomics::atomics_register_waiter(&mut vm, &buf, off + 8, JsValue::undefined(), 0.0);
        let n2 = oxide_runtime_api::HostAtomics::atomics_wake_waiters(&mut vm, &buf, off + 8, 1.0);
        assert_eq!(n2, 0, "undefined 占位不入表，wake 应返 0");
    }

    /// HostWaiterHost 经 trait 登记真实 Promise：wake 计数为 1 且只出队计数，
    /// drain 后 Promise 保持 pending，then 反应不触发。
    #[test]
    fn host_waiter_host_wake_keeps_promise_pending() {
        let mut vm = vm_with_compiler();
        vm.run(&Arc::new(compile_script(
            "globalThis.p = new Promise(function(r) { globalThis.r = r; }); globalThis.p.then(function(v) { globalThis.settled = v; });",
        )))
        .expect("主脚本应运行");
        let buf = Arc::new(oxide_kernel::SharedBuffer::new(
            Arc::new(oxide_kernel::SharedBufferLedger::new()),
            vec![0u8; 64],
        ));
        let off = 64;
        let p = global_value_opt(&vm, "p").expect("p 应存在");
        let mut host = crate::state::HostWaiterHost::new();
        oxide_runtime_api::HostAtomics::atomics_register_waiter(&mut host, &buf, off, p, 0.0);
        let n = oxide_runtime_api::HostAtomics::atomics_wake_waiters(&mut host, &buf, off, 1.0);
        assert_eq!(n, 1, "宿主登记的真实 Promise 应可唤醒，计数为 1");
        vm.drain_microtasks();
        assert!(
            global_value_opt(&vm, "settled").is_none(),
            "无 Vm wake 只计数不结算，Promise 应保持 pending"
        );
        vm.host_waiters.clear(host.core, host.realm);
    }

    /// 多 agent 的 Wake 按 realm 分流：主线程 notify 结算本 realm 并标记远端，
    /// agent 只结算本 realm 已标记条目，未标记条目留表不计。
    #[test]
    fn wake_split_by_realm_across_agents() {
        crate::register_specs_once();
        crate::register_host_hooks();
        let core = KernelCore::new(KernelConfig::minimal());
        let mut vm_main = Vm::with_kernel_core(Arc::clone(&core));
        let mut vm_agent = Vm::with_kernel_core(core);
        let buf = Arc::new(oxide_kernel::SharedBuffer::new(
            Arc::new(oxide_kernel::SharedBufferLedger::new()),
            vec![0u8; 64],
        ));
        let off = 24;
        vm_main
            .run(&Arc::new(compile_script(
                "globalThis.pMain = new Promise(function(r) { globalThis.rMain = r; }); globalThis.pMain.then(function(v) { globalThis.mainSettled = v; });",
            )))
            .expect("主脚本应运行");
        vm_agent
            .run(&Arc::new(compile_script(
                "globalThis.pAgent = new Promise(function(r) { globalThis.rAgent = r; }); globalThis.pAgent.then(function(v) { globalThis.agentSettled = v; }); globalThis.pAgent2 = new Promise(function(r) { globalThis.rAgent2 = r; }); globalThis.pAgent2.then(function(v) { globalThis.agentSettled2 = v; });",
            )))
            .expect("agent 脚本应运行");
        let p_main = global_value_opt(&vm_main, "pMain").expect("pMain 应存在");
        let p_agent = global_value_opt(&vm_agent, "pAgent").expect("pAgent 应存在");
        let p_agent2 = global_value_opt(&vm_agent, "pAgent2").expect("pAgent2 应存在");
        vm_main.host_waiters.register(
            &buf,
            off,
            p_main,
            Arc::as_ptr(&vm_main.kernel_core) as usize,
            vm_main.realm_id(),
            0.0,
        );
        vm_agent.host_waiters.register(
            &buf,
            off,
            p_agent,
            Arc::as_ptr(&vm_agent.kernel_core) as usize,
            vm_agent.realm_id(),
            0.0,
        );
        // 主线程 notify 计 2：本 realm 结算，远端标记留表。存储借用与 Vm 借用经裸指针拆开。
        let this: *mut Vm = &mut vm_main;
        let n = unsafe { (*this).host_waiters.wake(&mut *this, &buf, off, 2.0) };
        assert_eq!(n, 2, "notify 应计本 realm + 远端各 1");
        // run() 开头清 job_queue，本 realm 反应用 drain_microtasks 直接排空。
        vm_main.drain_microtasks();
        assert_eq!(
            vm_main
                .lookup_str(global_value_opt(&vm_main, "mainSettled").expect("mainSettled 应被结算"))
                .expect("mainSettled 应可读"),
            "ok",
            "本 realm 条目应以 ok 结算"
        );
        // agent 结算本 realm 已标记条目（atomics_wake_realm_waiters 内部 drain）。
        vm_agent.atomics_wake_realm_waiters(Arc::as_ptr(&buf) as usize, off, 2.0);
        assert_eq!(
            vm_agent
                .lookup_str(global_value_opt(&vm_agent, "agentSettled").expect("agentSettled 应被结算"))
                .expect("agentSettled 应可读"),
            "ok",
            "远端已标记条目应由 agent 结算"
        );
        // 未标记条目不计：agent 新登记一条后 wake_realm 不结算它。
        vm_agent.host_waiters.register(
            &buf,
            off,
            p_agent2,
            Arc::as_ptr(&vm_agent.kernel_core) as usize,
            vm_agent.realm_id(),
            0.0,
        );
        vm_agent.atomics_wake_realm_waiters(Arc::as_ptr(&buf) as usize, off, 1.0);
        assert!(global_value_opt(&vm_agent, "agentSettled2").is_none(), "未标记条目不应被 wake_realm 结算");
        vm_main
            .host_waiters
            .clear(Arc::as_ptr(&vm_main.kernel_core) as usize, vm_main.realm_id());
        vm_agent
            .host_waiters
            .clear(Arc::as_ptr(&vm_agent.kernel_core) as usize, vm_agent.realm_id());
    }

    /// 超大超时饱和到无限期不 panic：1e23 / 1e300 毫秒登记不 panic，条目无截止，
    /// 仍可被 notify 唤醒并以 "ok" 结算。
    #[test]
    fn register_huge_timeout_saturates_and_wakes() {
        let mut vm = vm_with_compiler();
        vm.run(&Arc::new(compile_script(
            "globalThis.p1 = new Promise(function(r) { globalThis.r1 = r; }); globalThis.p1.then(function(v) { globalThis.settled1 = v; }); globalThis.p2 = new Promise(function(r) { globalThis.r2 = r; }); globalThis.p2.then(function(v) { globalThis.settled2 = v; });",
        )))
        .expect("主脚本应运行");
        let p1 = global_value_opt(&vm, "p1").expect("p1 应存在");
        let p2 = global_value_opt(&vm, "p2").expect("p2 应存在");
        let buf = Arc::new(oxide_kernel::SharedBuffer::new(
            Arc::new(oxide_kernel::SharedBufferLedger::new()),
            vec![0u8; 64],
        ));
        let core = Arc::as_ptr(&vm.kernel_core) as usize;
        let realm = vm.realm_id();
        // 1e23 毫秒 → 1e20 秒、1e300 毫秒 → 1e297 秒，均超 1e9 秒饱和阈值。
        vm.host_waiters.register(&buf, 8, p1, core, realm, 1e23);
        vm.host_waiters.register(&buf, 16, p2, core, realm, 1e300);
        let this: *mut Vm = &mut vm;
        let n = unsafe { (*this).host_waiters.wake(&mut *this, &buf, 8, 1.0) };
        assert_eq!(n, 1, "1e23 毫秒条目应可唤醒");
        let n2 = unsafe { (*this).host_waiters.wake(&mut *this, &buf, 16, 1.0) };
        assert_eq!(n2, 1, "1e300 毫秒条目应可唤醒");
        vm.drain_microtasks();
        assert_eq!(
            vm.lookup_str(global_value_opt(&vm, "settled1").expect("settled1 应被结算"))
                .expect("settled1 应可读"),
            "ok"
        );
        assert_eq!(
            vm.lookup_str(global_value_opt(&vm, "settled2").expect("settled2 应被结算"))
                .expect("settled2 应可读"),
            "ok"
        );
        vm.host_waiters.clear(core, realm);
    }

    /// 0、负值、NaN、+Inf 登记的条目不设截止：过期扫描不结算，
    /// 只能被 notify 唤醒并以 "ok" 结算。
    #[test]
    fn register_nonpositive_timeout_has_no_deadline() {
        let mut vm = vm_with_compiler();
        let mut src = String::new();
        for i in 0..4 {
            src.push_str(&format!(
                "globalThis.p{i} = new Promise(function(r) {{ globalThis.r{i} = r; }}); globalThis.p{i}.then(function(v) {{ globalThis.settled{i} = v; }});"
            ));
        }
        vm.run(&Arc::new(compile_script(&src))).expect("主脚本应运行");
        let buf = Arc::new(oxide_kernel::SharedBuffer::new(
            Arc::new(oxide_kernel::SharedBufferLedger::new()),
            vec![0u8; 64],
        ));
        let core = Arc::as_ptr(&vm.kernel_core) as usize;
        let realm = vm.realm_id();
        let timeouts = [0.0, -1.0, f64::NAN, f64::INFINITY];
        for (i, timeout_ms) in timeouts.into_iter().enumerate() {
            let promise = global_value_opt(&vm, &format!("p{i}")).expect("promise 应存在");
            vm.host_waiters.register(&buf, 8 * (i + 1), promise, core, realm, timeout_ms);
        }
        std::thread::sleep(Duration::from_millis(20));
        let this: *mut Vm = &mut vm;
        let expired = unsafe { (*this).host_waiters.expire(&mut *this) };
        assert_eq!(expired, 0, "无截止条目不应被过期结算");
        for i in 0..4 {
            let n = unsafe { (*this).host_waiters.wake(&mut *this, &buf, 8 * (i + 1), 1.0) };
            assert_eq!(n, 1, "无截止条目应可唤醒");
        }
        vm.drain_microtasks();
        for i in 0..4 {
            assert_eq!(
                vm.lookup_str(global_value_opt(&vm, &format!("settled{i}")).expect("settled 应被结算"))
                    .expect("settled 应可读"),
                "ok"
            );
        }
        vm.host_waiters.clear(core, realm);
    }

    /// 1 毫秒截止到期后由过期扫描以 "timed-out" 结算一次；结算后二次过期返回 0。
    #[test]
    fn register_one_ms_deadline_expires_timed_out() {
        let mut vm = vm_with_compiler();
        vm.run(&Arc::new(compile_script(
            "globalThis.p = new Promise(function(r) { globalThis.r = r; }); globalThis.p.then(function(v) { globalThis.settled = v; });",
        )))
        .expect("主脚本应运行");
        let buf = Arc::new(oxide_kernel::SharedBuffer::new(
            Arc::new(oxide_kernel::SharedBufferLedger::new()),
            vec![0u8; 64],
        ));
        let core = Arc::as_ptr(&vm.kernel_core) as usize;
        let realm = vm.realm_id();
        let promise = global_value_opt(&vm, "p").expect("p 应存在");
        vm.host_waiters.register(&buf, 8, promise, core, realm, 1.0);
        // 睡眠留足余量，防 1 毫秒截止在调度抖动下未到期。
        std::thread::sleep(Duration::from_millis(50));
        let this: *mut Vm = &mut vm;
        let expired = unsafe { (*this).host_waiters.expire(&mut *this) };
        assert_eq!(expired, 1, "到期条目应被结算一次");
        vm.drain_microtasks();
        assert_eq!(
            vm.lookup_str(global_value_opt(&vm, "settled").expect("settled 应被结算"))
                .expect("settled 应可读"),
            "timed-out"
        );
        let again = unsafe { (*this).host_waiters.expire(&mut *this) };
        assert_eq!(again, 0, "结算后二次过期应返回 0");
        vm.host_waiters.clear(core, realm);
    }

    /// 1e12 毫秒恰在饱和阈值内（1e9 秒不超限）：截止保留且在远处，
    /// 立即过期不结算，仍可被 notify 唤醒。
    #[test]
    fn register_one_e12_ms_boundary_wakes() {
        let mut vm = vm_with_compiler();
        vm.run(&Arc::new(compile_script(
            "globalThis.p = new Promise(function(r) { globalThis.r = r; }); globalThis.p.then(function(v) { globalThis.settled = v; });",
        )))
        .expect("主脚本应运行");
        let buf = Arc::new(oxide_kernel::SharedBuffer::new(
            Arc::new(oxide_kernel::SharedBufferLedger::new()),
            vec![0u8; 64],
        ));
        let core = Arc::as_ptr(&vm.kernel_core) as usize;
        let realm = vm.realm_id();
        let promise = global_value_opt(&vm, "p").expect("p 应存在");
        vm.host_waiters.register(&buf, 8, promise, core, realm, 1e12);
        let this: *mut Vm = &mut vm;
        let expired = unsafe { (*this).host_waiters.expire(&mut *this) };
        assert_eq!(expired, 0, "1e12 毫秒截止远在将来，不应立即到期");
        let n = unsafe { (*this).host_waiters.wake(&mut *this, &buf, 8, 1.0) };
        assert_eq!(n, 1, "边界条目应可唤醒");
        vm.drain_microtasks();
        assert_eq!(
            vm.lookup_str(global_value_opt(&vm, "settled").expect("settled 应被结算"))
                .expect("settled 应可读"),
            "ok"
        );
        vm.host_waiters.clear(core, realm);
    }
}
