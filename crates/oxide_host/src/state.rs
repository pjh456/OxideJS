//! Atomics 等待者与 EventTarget 监听器存储的宿主实现：存储类型定义在
//! `oxide_vm::vm`（`HostWaiterStore` / `HostListenerStore`，由 Vm 持有），
//! 本模块提供注入表入口（`host_atomics_slot` / `host_event_slot`）与存储层
//! trait 实现（`HostWaiterHost` / `HostListenerHost` 包装）。未注入槽的 Vm
//! 走 oxide_vm 侧直读直写路径，语义相同。

use std::sync::Arc;

use oxide_builtins_host::event_target::ListenerEntry;
use oxide_builtins_host::host::HostEventTarget;
use oxide_kernel::SharedBuffer;
use oxide_runtime_api::HostAtomics;
use oxide_types::object::JsObject;
use oxide_types::value::JsValue;
use oxide_vm::vm::{HostAtomicsSlot, HostEventSlot, HostListenerStore, HostWaiterStore, Vm};

/// 建 `HostAtomicsSlot`：指向本 crate 的等待者存储入口。
pub fn host_atomics_slot() -> HostAtomicsSlot {
    HostAtomicsSlot {
        register_waiter,
        wake_waiters,
        clear_waiters,
        mark_waiters,
    }
}

fn register_waiter(vm: &mut Vm, buffer: &Arc<SharedBuffer>, offset: usize, promise: JsValue, timeout_ms: f64) {
    let core = Arc::as_ptr(&vm.kernel_core) as usize;
    let realm = vm.realm_id();
    vm.host_waiters.register(buffer, offset, promise, core, realm, timeout_ms);
}

fn wake_waiters(vm: &mut Vm, buffer: &Arc<SharedBuffer>, offset: usize, count: f64) -> usize {
    // 存储借用与结算用的 Vm 借用是不相干字段，经裸指针拆开双借。
    let this: *mut Vm = vm;
    // SAFETY: vm 独占借用，wake 期间 Vm 不移动。
    unsafe { (*this).host_waiters.wake(&mut *this, buffer, offset, count) }
}

fn clear_waiters(vm: &mut Vm, realm: u32) {
    let core = Arc::as_ptr(&vm.kernel_core) as usize;
    vm.host_waiters.clear(core, realm);
}

fn mark_waiters(vm: &Vm, f: &mut dyn FnMut(JsValue)) {
    let core = Arc::as_ptr(&vm.kernel_core) as usize;
    let realm = vm.realm_id();
    vm.host_waiters.mark(core, realm, f);
}

/// 建 `HostEventSlot`：指向本 crate 的监听器存储入口。
pub fn host_event_slot() -> HostEventSlot {
    HostEventSlot {
        register: et_register,
        unregister: et_unregister,
        lookup: et_lookup,
        prune_targets,
        clear_targets,
        mark_callbacks,
    }
}

fn et_register(vm: &Vm, target: *mut JsObject, entry: ListenerEntry) {
    vm.host_listeners.register(target, entry);
}

fn et_unregister(vm: &Vm, target: *mut JsObject, type_si: u32, callback: JsValue, capture: bool) {
    vm.host_listeners.unregister(target, type_si, callback, capture);
}

fn et_lookup(vm: &Vm, target: *mut JsObject) -> Vec<ListenerEntry> {
    vm.host_listeners.lookup(target)
}

fn prune_targets(vm: &Vm) {
    vm.host_listeners.prune();
}

fn clear_targets(vm: &Vm) {
    vm.host_listeners.clear();
}

fn mark_callbacks(vm: &Vm, f: &mut dyn FnMut(JsValue)) {
    vm.host_listeners.mark(f);
}

/// Atomics 等待者存储的宿主侧包装：在自有存储实例上实现 `HostAtomics`
/// （孤儿规则要求 impl 目标为本地类型）。
///
/// 无 Vm 宿主路径契约：`atomics_new_waiter_promise` 返回 undefined 占位，
/// 登记门丢弃非 Promise 值，用占位登记为静默 no-op，唤醒计数为 0。需要
/// 可登记的 waiter 时传入 Vm 产出的真实原生 Promise，或走 waitAsync 的
/// Vm 路径。
///
/// 无 Vm 唤醒契约：`atomics_wake_waiters` 只出队计数，不结算，不发 Wake
/// 邮件。经 Vm 登记的真实 Promise 留在全局表，同 core 身份的 Vm 仍可结算：
/// wake 以 "ok"，超时 expire 以 "timed-out"。宿主取缺省 core 0 时无 Vm 可
/// 结算，Promise 永久 pending。
#[derive(Default)]
pub struct HostWaiterHost {
    /// 等待者存储实例。
    pub waiters: HostWaiterStore,
    /// 登记 kernel 身份（宿主侧无 Vm，构造时给定；缺省 0）。
    pub core: usize,
    /// 登记 realm 编号（宿主侧无 Vm，构造时给定；缺省 0 即主 realm）。
    pub realm: u32,
}

impl HostWaiterHost {
    /// 建空包装（登记 realm 0）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 建空包装并指定登记 kernel 身份与 realm 编号。
    pub fn with_realm(core: usize, realm: u32) -> Self {
        Self {
            waiters: HostWaiterStore,
            core,
            realm,
        }
    }
}

impl HostAtomics for HostWaiterHost {
    fn atomics_new_waiter_promise(&mut self) -> JsValue {
        // 存储层无 Vm：promise 工厂在 Vm 侧（waitAsync 登记路径）；本方法只
        // 服务宿主侧不经 Vm 的登记路径，返回 undefined 占位。占位被登记门
        // 丢弃：用它的登记为静默 no-op，唤醒计数为 0。
        JsValue::undefined()
    }
    fn atomics_register_waiter(
        &mut self, buffer: &Arc<SharedBuffer>, offset: usize, promise: JsValue, timeout_ms: f64,
    ) {
        self.waiters
            .register(buffer, offset, promise, self.core, self.realm, timeout_ms);
    }
    fn atomics_wake_waiters(&mut self, buffer: &Arc<SharedBuffer>, offset: usize, count: f64) -> usize {
        // 存储层无 Vm：只出队计数，不结算，不发 Wake 邮件。真实结算经同 core
        // 身份的 Vm：wake 以 "ok"，超时 expire 以 "timed-out"；无 Vm 可匹配时
        // 登记的 Promise 保持 pending。
        oxide_async::atomics::host_waiters_drain_realm(
            Arc::as_ptr(buffer) as usize,
            offset,
            count,
            self.core,
            self.realm,
        )
    }
    fn agent_can_block(&self) -> bool {
        // 存储层无 realm 旗标：恒可挂起（CanBlockIsFalse 经 Vm 字段生效）。
        true
    }
}

/// EventTarget 监听器存储的宿主侧包装：在自有存储实例上实现 `HostEventTarget`。
#[derive(Default)]
pub struct HostListenerHost {
    /// 监听器存储实例。
    pub targets: HostListenerStore,
}

impl HostListenerHost {
    /// 建空包装。
    pub fn new() -> Self {
        Self::default()
    }
}

impl HostEventTarget for HostListenerHost {
    fn et_register(&self, target: *mut JsObject, entry: ListenerEntry) {
        self.targets.register(target, entry);
    }
    fn et_unregister(&self, target: *mut JsObject, type_si: u32, callback: JsValue, capture: bool) {
        self.targets.unregister(target, type_si, callback, capture);
    }
    fn et_lookup(&self, target: *mut JsObject) -> Vec<ListenerEntry> {
        self.targets.lookup(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 无 Vm 宿主路径的 undefined 占位不可登记：登记门丢弃，wake 计数为 0，
    /// 不 panic。
    #[test]
    fn placeholder_undefined_dropped_wake_zero() {
        let mut host = HostWaiterHost::with_realm(7, 3);
        let placeholder = host.atomics_new_waiter_promise();
        assert!(placeholder.is_undefined(), "无 Vm 路径占位应为 undefined");
        let buf = Arc::new(SharedBuffer::new(Arc::new(oxide_kernel::SharedBufferLedger::new()), vec![0u8; 64]));
        let off = 40;
        host.atomics_register_waiter(&buf, off, placeholder, 0.0);
        let n = host.atomics_wake_waiters(&buf, off, 1.0);
        assert_eq!(n, 0, "undefined 占位被登记门丢弃，wake 应返 0");
    }
}
