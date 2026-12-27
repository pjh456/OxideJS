//! 宿主注入面：`HostWorkerSlot` 函数指针表、`WorkerHandle` 句柄、Atomics
//! 等待者存储（`HostWaiterStore`）与 EventTarget 监听器存储（`HostListenerStore`）
//! 及各自的注入表（`HostAtomicsSlot` / `HostEventSlot`）。
//!
//! worker 线程、事件循环与消息交付的实现在 `oxide_host` crate；等待者与监听器
//! 的读写、标根、剪枝与清表实现也在 `oxide_host`；本模块只定义 VM 侧的注入槽、
//! 句柄类型与存储类型（`oxide_host` 依赖 `oxide_vm`，类型必须留在本侧）。

use std::cell::RefCell;
use std::collections::HashMap;
use std::thread::JoinHandle;

use oxide_builtins_host::event_target::{EventTargetState, ListenerEntry};
use oxide_builtins_host::host::{HostError, WorkerMail, WorkerOutMail, WorkerPoll};
use oxide_builtins_host::message_value::MessageValue;
use oxide_kernel::message_queue::{Receiver, Sender};
use oxide_types::object::JsObject;
use oxide_types::value::JsValue;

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

/// Atomics 等待者存储：键 = (登记时刻缓冲对象现指针, 元素字节偏移)，值 =
/// 登记的 promise FIFO。存储由 Vm 持有，读写、标根与清表逻辑在 oxide_host
/// （经 `HostAtomicsSlot` 注入）；未注入时 Vm 方法直读直写本存储。
#[derive(Default)]
pub struct HostWaiterStore {
    /// 等待者表：同键 FIFO 追加；run 边界清空，清位后 promise 无强根自然回收。
    pub waiters: HashMap<(u64, usize), Vec<JsValue>>,
}

impl HostWaiterStore {
    /// 登记 waitAsync waiter：同键 FIFO 追加。
    pub fn register(&mut self, buffer: *mut JsObject, offset: usize, promise: JsValue) {
        self.waiters.entry((buffer as u64, offset)).or_default().push(promise);
    }

    /// 唤醒 (缓冲, 偏移) 处登记的前 `count` 个 waiter：出队后逐个以 "ok" 结算，
    /// 返回唤醒数。`count <= 0` 不唤醒、`+Inf` 全唤醒；结算经 Vm 的
    /// `fulfill_promise`（反应入队随 run 收尾 FIFO drain）。
    pub fn wake(&mut self, vm: &mut Vm, buffer: *mut JsObject, offset: usize, count: f64) -> usize {
        // 唤醒数先独立判定（借用即时结束），结算串创建不跨表借用。
        let n = {
            let Some(waiters) = self.waiters.get_mut(&(buffer as u64, offset)) else {
                return 0;
            };
            if count <= 0.0 {
                0
            } else if count.is_infinite() {
                waiters.len()
            } else {
                (count as usize).min(waiters.len())
            }
        };
        if n == 0 {
            return 0;
        }
        let ok = vm.new_string("ok");
        let Some(waiters) = self.waiters.get_mut(&(buffer as u64, offset)) else {
            return 0;
        };
        let woken: Vec<JsValue> = waiters.drain(..n).collect();
        for promise in woken {
            let _ = vm.fulfill_promise(promise, ok);
        }
        n
    }

    /// 清空等待者表（run 边界 `clear_execution_state`）。
    pub fn clear(&mut self) {
        self.waiters.clear();
    }

    /// 顺序枚举登记的 promise（GC 根标根，调用方包 `RootGroup::AtomicsWaiters`）。
    pub fn mark(&self, mut f: impl FnMut(JsValue)) {
        for promises in self.waiters.values() {
            for p in promises {
                f(*p);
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
    /// 登记 waiter（同键 FIFO 追加）。
    pub register_waiter: fn(&mut Vm, *mut JsObject, usize, JsValue),
    /// 唤醒 (缓冲, 偏移) 处前 count 个 waiter，逐个以 "ok" 结算，返回唤醒数。
    pub wake_waiters: fn(&mut Vm, *mut JsObject, usize, f64) -> usize,
    /// 清空等待者表（run 边界）。
    pub clear_waiters: fn(&mut Vm),
    /// 顺序枚举登记的 promise（GC 根标根）。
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
