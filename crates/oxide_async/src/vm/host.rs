//! 宿主注入面：`HostWorkerSlot` 函数指针表、`WorkerHandle` 句柄、Atomics
//! 等待者存储（`HostWaiterStore`）与 EventTarget 监听器存储（`HostListenerStore`）
//! 及各自的注入表（`HostAtomicsSlot` / `HostEventSlot`）。
//!
//! worker 线程、事件循环与消息交付的实现在 `oxide_host` crate；等待者与监听器
//! 的读写、标根、剪枝与清表实现也在 `oxide_host`；本模块只定义 VM 侧的注入槽、
//! 句柄类型与存储类型（`oxide_host` 依赖 `oxide_vm`，类型必须留在本侧）。

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::thread::JoinHandle;

use oxide_builtins_host::event_target::{EventTargetState, ListenerEntry};
use oxide_builtins_host::host::{HostError, WorkerMail, WorkerOutMail, WorkerPoll};
use oxide_builtins_host::message_value::MessageValue;
use oxide_kernel::message_queue::{Receiver, Sender};
use oxide_kernel::SharedBuffer;
use oxide_types::object::JsObject;
use oxide_types::value::JsValue;

use super::Vm;
use crate::promise::is_native_promise;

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
    pub spawn_worker: fn(&mut Vm, &str, &str, &str) -> Result<u64, HostError>,
    /// 向 worker 投递一条消息（入站通道数据面）。
    pub worker_post_message: fn(&mut Vm, u64, MessageValue) -> Result<(), HostError>,
    /// 终止 worker：发关停信号、join 线程、移除注册表条目。
    pub worker_terminate: fn(&mut Vm, u64) -> Result<(), HostError>,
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

/// waitAsync 表条目：promise（原生 Promise，属单 realm 线程，登记门已校验）+ 登记
/// kernel 身份 + 登记 realm 编号 + 共享缓冲强引用 + 已唤醒标记。强引用持住缓冲
/// （条目在表期间地址不被复用，防误醒）；标记区分本表内已被 notify 计数、待 worker
/// 结算的远端条目（连续 notify 只计未标记者）。kernel 身份是登记时刻 `KernelCore`
/// 的 Arc 地址：realm 编号按 kernel 各自从 0 起，进程全局表跨 kernel 会撞号，清理
/// 与过期须按 (kernel, realm) 复合身份过滤，否则一个 kernel 的收尾会清掉另一
/// kernel 同号条目。
pub(crate) struct WaiterEntry {
    pub(crate) promise: SendPromise,
    pub(crate) core: usize,
    pub(crate) realm: u32,
    pub(crate) buffer: Arc<SharedBuffer>,
    pub(crate) woken: bool,
    pub(crate) deadline: Option<std::time::Instant>,
}

/// 跨线程包装：promise 是 session 堆指针，只属登记它的那一个 realm 线程；
/// 进程全局表经本包装跨线程存取，各线程只触碰本 realm 条目。
pub(crate) struct SendPromise(JsValue);
// SAFETY: promise 只属登记 realm 的线程，跨线程移交仅经全局表与 Wake 邮件。
unsafe impl Send for SendPromise {}

/// 进程全局 waitAsync 表：键 = (SharedBuffer 地址, 元素字节偏移)，值 = 条目
/// FIFO。跨 realm 共享（SAB 经 Arc 共享，地址恒同），run 边界清本 realm 条目。
type WaiterTable = std::collections::HashMap<(usize, usize), Vec<WaiterEntry>>;
pub(crate) static GLOBAL_WAITERS: std::sync::LazyLock<parking_lot::Mutex<WaiterTable>> =
    std::sync::LazyLock::new(|| parking_lot::Mutex::new(WaiterTable::new()));

/// Atomics 等待者存储：进程全局表的无字段薄壳（表在 `GLOBAL_WAITERS` 静态，
/// 存储类型留本侧供 Vm 字段与 oxide_host 注入表引用）。
#[derive(Default)]
pub struct HostWaiterStore;

/// 超时毫秒换算等待截止偏移：有限且大于 0 才进入，秒数为 timeout 除以 1000；
/// 秒数大于 1e9 饱和到无限期（记 None），与同步路径同阈值。
///
/// # 边界与前提
/// - 0、负值、NaN、+Inf 记 None（不设截止）。
/// - 纯函数：不读时钟，调用方自行叠加 `Instant::now()`。
fn deadline_from_timeout_ms(timeout_ms: f64) -> Option<std::time::Duration> {
    if timeout_ms.is_finite() && timeout_ms > 0.0 {
        // 毫秒转秒；超长超时饱和到无限期（Duration 表示上界防御）。
        let secs = timeout_ms / 1000.0;
        if secs > 1e9 {
            return None;
        }
        return Some(std::time::Duration::from_secs_f64(secs));
    }
    None
}

impl HostWaiterStore {
    /// 登记 waitAsync waiter：同键 FIFO 追加，条目带 kernel 身份、realm 编号与
    /// 缓冲强引用。`promise` 必须是原生 Promise，非 Promise 值在登记门静默丢弃。
    /// `timeout_ms` 为归一后的超时毫秒（`<= 0` 或 `+Inf` 不设截止）；
    /// 超过 1e9 秒同样不设截止（饱和到无限期，与同步路径同阈值）；有截止的条目
    /// 到期由 drain 的过期扫描以 "timed-out" 结算，无截止的只能被 notify 唤醒。
    pub fn register(
        &self, buffer: &Arc<SharedBuffer>, offset: usize, promise: JsValue, core: usize, realm: u32, timeout_ms: f64,
    ) {
        // 条目契约：promise 槽存原生 Promise。非 Promise 值在登记门丢弃，否则整数
        // 位模式进本 realm 结算，promise_state_ptr 解引用空对象 panic。
        if !is_native_promise(promise) {
            return;
        }
        let deadline = deadline_from_timeout_ms(timeout_ms).map(|offset| std::time::Instant::now() + offset);
        let mut table = GLOBAL_WAITERS.lock();
        table
            .entry((Arc::as_ptr(buffer) as usize, offset))
            .or_default()
            .push(WaiterEntry {
                promise: SendPromise(promise),
                core,
                realm,
                buffer: Arc::clone(buffer),
                woken: false,
                deadline,
            });
    }

    /// 唤醒 (共享缓冲, 偏移) 处登记的前 `count` 个 waiter：只计未标记条目
    /// （已标记者是先前 notify 计过数、待 worker 结算的远端条目）。本 realm
    /// 条目出队后逐个以 "ok" 结算（反应入队随 run 收尾 drain）；远端条目标记
    /// 后留表，并向全部活跃 worker 发 `WorkerMail::Wake`（worker 只结算本
    /// realm 已标记条目）。返回本 realm 结算数 + 远端计数。`count <= 0` 不
    /// 唤醒、`+Inf` 全唤醒。
    pub fn wake(&self, vm: &mut Vm, buffer: &Arc<SharedBuffer>, offset: usize, count: f64) -> usize {
        let key = (Arc::as_ptr(buffer) as usize, offset);
        let core = Arc::as_ptr(&vm.kernel_core) as usize;
        let realm = vm.realm_id();
        let ok = vm.new_string("ok");
        let mut table = GLOBAL_WAITERS.lock();
        let Some(entries) = table.get_mut(&key) else { return 0 };
        // 同键条目同缓冲（键即登记时 Arc 地址）；强引用持住缓冲防地址复用。
        debug_assert!(entries.iter().all(|e| Arc::as_ptr(&e.buffer) as usize == key.0));
        // 未标记条目下标（登记序）：连续 notify 不重复计已标记的远端条目。
        // 只计本 kernel 条目：跨 kernel 同 buffer 偏移不共享等待者。
        let pool: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.core == core && !e.woken)
            .map(|(i, _)| i)
            .collect();
        let n = {
            if count <= 0.0 {
                0
            } else if count.is_infinite() {
                pool.len()
            } else {
                (count as usize).min(pool.len())
            }
        };
        if n == 0 {
            return 0;
        }
        // 前 n 个未标记条目按登记序分流：本 realm 结算，远端标记留表待 Wake。
        let mut local: Vec<usize> = Vec::new();
        let mut remote = 0usize;
        for &i in pool.iter().take(n) {
            entries[i].woken = true;
            if entries[i].realm == realm {
                local.push(i);
            } else {
                remote += 1;
            }
        }
        // 本 realm 条目逆序出队（保前序条目下标稳定），逐个结算。
        let woken: Vec<JsValue> = local
            .iter()
            .rev()
            .map(|&i| {
                let entry = entries.remove(i);
                entry.promise.0
            })
            .collect();
        for promise in woken {
            let _ = vm.fulfill_promise(promise, ok);
        }
        // 远端计数：Wake 邮件发全部活跃 worker，worker 按本 realm 结算已标记条目。
        if remote > 0 {
            for worker in vm.worker_registry.values() {
                let _ = worker.tx.send(oxide_builtins_host::host::WorkerMail::Wake {
                    buffer: key.0,
                    offset,
                    count: n as f64,
                });
            }
        }
        local.len() + remote
    }

    /// worker Wake 邮件到达：结算本 realm 在 (缓冲地址, 偏移) 处已标记的前
    /// `count` 个 waiter（逐个 "ok"），返回结算数。
    pub fn wake_realm(&self, buffer_addr: usize, offset: usize, count: f64, vm: &mut Vm) {
        let key = (buffer_addr, offset);
        let core = Arc::as_ptr(&vm.kernel_core) as usize;
        let realm = vm.realm_id();
        let ok = vm.new_string("ok");
        let mut table = GLOBAL_WAITERS.lock();
        let Some(entries) = table.get_mut(&key) else { return };
        // 本 kernel 本 realm 已标记条目数：连续 notify 留表的标记条目各算一个。
        let marked = entries.iter().filter(|e| e.core == core && e.realm == realm && e.woken).count();
        let n = if count <= 0.0 {
            0
        } else if count.is_infinite() {
            marked
        } else {
            (count as usize).min(marked)
        };
        let woken: Vec<JsValue> = {
            let mut out = Vec::new();
            let mut i = 0;
            while out.len() < n && i < entries.len() {
                if entries[i].core == core && entries[i].realm == realm && entries[i].woken {
                    out.push(entries.remove(i).promise.0);
                } else {
                    i += 1;
                }
            }
            out
        };
        for promise in woken {
            let _ = vm.fulfill_promise(promise, ok);
        }
    }

    /// 清空 (kernel, realm) 的等待者条目（run 边界 `clear_execution_state` 与
    /// worker 退出路径）；清位后 promise 无强根自然回收。只清本 kernel 条目，
    /// 跨 kernel 同号 realm 互不影响。
    pub fn clear(&self, core: usize, realm: u32) {
        let mut table = GLOBAL_WAITERS.lock();
        for entries in table.values_mut() {
            entries.retain(|e| !(e.core == core && e.realm == realm));
        }
        table.retain(|_, entries| !entries.is_empty());
    }

    /// 结算 `realm` 已到期的 waitAsync waiter 为 "timed-out"（未被 notify 标记
    /// 且 `deadline` 已过）。drain 每轮调用；返回结算数。
    pub fn expire(&self, vm: &mut Vm) -> usize {
        let core = Arc::as_ptr(&vm.kernel_core) as usize;
        let realm = vm.realm_id();
        let mut woken: Vec<JsValue> = Vec::new();
        let now = std::time::Instant::now();
        let mut table = GLOBAL_WAITERS.lock();
        for entries in table.values_mut() {
            let mut i = 0;
            while i < entries.len() {
                let take = entries[i].core == core
                    && entries[i].realm == realm
                    && !entries[i].woken
                    && entries[i].deadline.is_some_and(|d| d <= now);
                if take {
                    woken.push(entries.remove(i).promise.0);
                } else {
                    i += 1;
                }
            }
        }
        table.retain(|_, entries| !entries.is_empty());
        drop(table);
        let n = woken.len();
        if n == 0 {
            return 0;
        }
        let ok = vm.new_string("timed-out");
        for promise in woken {
            let _ = vm.fulfill_promise(promise, ok);
        }
        n
    }

    /// 顺序枚举 (kernel, realm) 登记的 promise（GC 根标根，调用方包
    /// `RootGroup::AtomicsWaiters`）。
    pub fn mark(&self, core: usize, realm: u32, mut f: impl FnMut(JsValue)) {
        let table = GLOBAL_WAITERS.lock();
        for entries in table.values() {
            for entry in entries {
                if entry.core == core && entry.realm == realm {
                    f(entry.promise.0);
                }
            }
        }
    }
}

/// EventTarget 监听器存储：弱键 = 登记时刻目标对象现指针，值 = 监听器集合。
/// 存储由 Vm 持有，读写、剪枝、清表与标根逻辑在 oxide_host（经
/// `HostEventSlot` 注入）；未注入时 Vm 方法直读直写本存储。
#[derive(Default)]
pub struct HostListenerStore {
    /// 监听器注册表：每目标一条目；sweep 期按 mark 位剪枝死目标。
    targets: RefCell<HashMap<*mut JsObject, EventTargetState>>,
}

impl HostListenerStore {
    /// 把一条监听器登记追加到目标的条目（无条目时新建）。
    pub fn register(&self, target: *mut JsObject, entry: ListenerEntry) {
        self.targets.borrow_mut().entry(target).or_default().listeners.push(entry);
    }

    /// 移除目标注册表中同 type + callback + capture 的监听器条目；不存在时
    /// no-op。空集合条目随移除删除（不留空壳）。
    pub fn unregister(&self, target: *mut JsObject, type_si: u32, callback: JsValue, capture: bool) {
        let mut targets = self.targets.borrow_mut();
        let should_remove = targets.get_mut(&target).is_some_and(|state| {
            state
                .listeners
                .retain(|e| !(e.type_si == type_si && e.capture == capture && e.callback == callback));
            state.listeners.is_empty()
        });
        if should_remove {
            targets.remove(&target);
        }
    }

    /// 查目标的监听器条目列表（返回克隆；无条目为空列表）。
    pub fn lookup(&self, target: *mut JsObject) -> Vec<ListenerEntry> {
        self.targets
            .borrow()
            .get(&target)
            .map(|s| s.listeners.clone())
            .unwrap_or_default()
    }

    /// sweep 期剪枝：按 mark 位移除死目标条目（死目标在随后的分流循环被释放，
    /// 注册表已先移除其条目，无悬垂）。
    pub fn prune(&self) {
        self.targets.borrow_mut().retain(|&ptr, _| {
            if ptr.is_null() {
                return false;
            }
            // SAFETY: ptr 来自 session 对象表登记，sweep 运行期间有效。
            unsafe { (*ptr).is_gc_marked() }
        });
    }

    /// full_reset 清表（session 对象释放前；否则残留悬垂裸指针）。
    pub fn clear(&self) {
        self.targets.borrow_mut().clear();
    }

    /// 顺序枚举监听器回调（GC 根标根，调用方包 `RootGroup::EventTargets`）。
    pub fn mark(&self, mut f: impl FnMut(JsValue)) {
        for state in self.targets.borrow().values() {
            for entry in &state.listeners {
                f(entry.callback);
            }
        }
    }
}

/// Atomics 等待者存储注入表：oxide_host 等待者存储各入口的函数指针。
///
/// `Engine` 在首次 run 前经 `Vm::set_host_atomics_slot` 注入；未注入时 Vm
/// 方法直读直写 Vm 持有的存储（同一语义）。
#[derive(Clone, Copy)]
pub struct HostAtomicsSlot {
    /// 登记 waitAsync waiter（同键 FIFO 追加，条目带登记 realm 与超时截止）。
    pub register_waiter: fn(&mut Vm, &Arc<SharedBuffer>, usize, JsValue, f64),
    /// 唤醒 (共享缓冲, 偏移) 处前 count 个 waiter：本 realm 逐个以 "ok" 结算，
    /// 远端计数并发 Wake 邮件，返回唤醒数。
    pub wake_waiters: fn(&mut Vm, &Arc<SharedBuffer>, usize, f64) -> usize,
    /// 清空 `realm` 的等待者条目（run 边界与 worker 退出路径）。
    pub clear_waiters: fn(&mut Vm, u32),
    /// 顺序枚举 `realm` 登记的 promise（GC 根标根）。
    pub mark_waiters: fn(&Vm, &mut dyn FnMut(JsValue)),
}

/// EventTarget 监听器存储注入表：oxide_host 监听器存储各入口的函数指针。
#[derive(Clone, Copy)]
pub struct HostEventSlot {
    /// 追加一条监听器登记到目标条目。
    pub register: fn(&Vm, *mut JsObject, ListenerEntry),
    /// 移除同 type + callback + capture 条目；空则删条目。
    pub unregister: fn(&Vm, *mut JsObject, u32, JsValue, bool),
    /// 查目标监听器条目列表（克隆；无条目为空列表）。
    pub lookup: fn(&Vm, *mut JsObject) -> Vec<ListenerEntry>,
    /// sweep 期弱键剪枝：移除目标未标 mark 的条目。
    pub prune_targets: fn(&Vm),
    /// full_reset 清表（session 对象释放前）。
    pub clear_targets: fn(&Vm),
    /// 顺序枚举监听器回调（GC 根标根）。
    pub mark_callbacks: fn(&Vm, &mut dyn FnMut(JsValue)),
}

#[cfg(feature = "host")]
impl Vm {
    /// 登记监听器（委托注入表；未注入时直写存储）。
    pub fn et_register(&self, target: *mut JsObject, entry: ListenerEntry) {
        if let Some(slot) = self.host_events {
            (slot.register)(self, target, entry);
            return;
        }
        self.host_listeners.register(target, entry);
    }

    /// 注销监听器（委托注入表；未注入时直写存储）。
    pub fn et_unregister(&self, target: *mut JsObject, type_si: u32, callback: JsValue, capture: bool) {
        if let Some(slot) = self.host_events {
            (slot.unregister)(self, target, type_si, callback, capture);
            return;
        }
        self.host_listeners.unregister(target, type_si, callback, capture);
    }

    /// 查目标监听器条目列表（委托注入表；未注入时直读存储）。
    pub fn et_lookup(&self, target: *mut JsObject) -> Vec<ListenerEntry> {
        if let Some(slot) = self.host_events {
            return (slot.lookup)(self, target);
        }
        self.host_listeners.lookup(target)
    }
}

#[cfg(test)]
mod tests {
    use super::deadline_from_timeout_ms;

    #[test]
    fn deadline_from_timeout_ms_boundaries() {
        // 1e12 毫秒恰为 1e9 秒：守卫是 `>`，该值进入 Some(1e9 秒)。
        assert_eq!(deadline_from_timeout_ms(1e12).map(|d| d.as_secs()), Some(1_000_000_000));
        // 刚过阈值：饱和到无限期。
        assert_eq!(deadline_from_timeout_ms(1.0000001e12), None);
        // 毫秒换算：1.0 毫秒 = 1 毫秒。
        assert_eq!(deadline_from_timeout_ms(1.0), Some(std::time::Duration::from_millis(1)));
        // 0、负值、NaN、+Inf、超大值：全部不设截止。
        for timeout_ms in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e23, 1e300] {
            assert_eq!(deadline_from_timeout_ms(timeout_ms), None, "timeout_ms={timeout_ms}");
        }
    }
}
