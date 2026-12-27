//! Atomics waiter 子 trait（waitAsync 登记 / notify 唤醒）。

use std::sync::Arc;

use oxide_kernel::SharedBuffer;
use oxide_types::value::JsValue;

/// Atomics waiter 面（waitAsync 登记 / notify 唤醒）。
pub trait HostAtomics {
    /// 新建 pending Promise，供 `Atomics.waitAsync` 异步臂的 value 槽；结算不
    /// 经能力闭包，由 notify 唤醒直调引擎结算核。
    ///
    /// 无 Vm 的实现返回非 Promise 占位（如 undefined）：登记门丢弃非 Promise
    /// 值，用占位登记为静默 no-op，唤醒计数为 0。需要可登记的 waiter 时传入
    /// 真实原生 Promise。
    fn atomics_new_waiter_promise(&mut self) -> JsValue;
    /// 登记 waitAsync waiter：键 = (共享缓冲地址, 元素字节偏移)，同键 FIFO 追加，
    /// 条目带登记 realm。
    fn atomics_register_waiter(&mut self, buffer: &Arc<SharedBuffer>, offset: usize, promise: JsValue, timeout_ms: f64);
    /// 唤醒 (共享缓冲, 偏移) 处登记的前 `count` 个 waiter（`<= 0` 不唤醒、`+Inf`
    /// 全唤醒）：本 realm 逐个以 "ok" 结算（反应入队随 run 收尾 drain），远端
    /// realm 计数并发 Wake 邮件；返回唤醒数。
    ///
    /// 无 Vm 实现只出队计数，不结算，不发 Wake 邮件：出队条目移出全局表，
    /// 其余条目留表，同 (core, realm) 身份的 Vm 仍可结算（wake 以 "ok"，
    /// 超时 expire 以 "timed-out"）。宿主取缺省 core 0 时无 Vm 可结算，
    /// 登记的 Promise 永久 pending。
    fn atomics_wake_waiters(&mut self, buffer: &Arc<SharedBuffer>, offset: usize, count: f64) -> usize;
    /// 本 realm 的 `AgentCanSuspend`：`CanBlockIsFalse` 测试旗标下主 realm 为
    /// false（`Atomics.wait` 抛 TypeError），缺省 true。
    fn agent_can_block(&self) -> bool;
}
