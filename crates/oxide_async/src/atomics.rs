//! Atomics.waitAsync waiter 核：进程全局按 (SharedBuffer 地址, 偏移) 键控的
//! promise FIFO 表、登记与 notify 唤醒（本 realm 直调 `fulfill_promise` 结算
//! "ok"，远端 realm 计数并Wake 邮件，反应入队随 run 收尾 FIFO drain）。
//!
//! 存储本体在 `HostWaiterStore`（无字段薄壳，表在进程级静态），oxide_host 经
//! `HostAtomicsSlot` 注入实现读写与清表；未注入槽时本模块直读直写存储，语义相同。
//!
//! 键 = 登记时刻共享缓冲的 `Arc<SharedBuffer>` 地址：跨 realm 恒同值（SAB 经
//! `MessageValue` Arc 共享）；条目持 `Arc<SharedBuffer>` 强引用（条目在表期间
//! 缓冲不释放，地址不被复用），并以 `woken` 标记区分已计数的远端条目。

use std::sync::Arc;

use oxide_kernel::SharedBuffer;
use oxide_types::value::JsValue;

use crate::vm::Vm;

impl Vm {
    /// 新建 pending Promise（waitAsync 异步臂的 value 槽）。
    ///
    /// resolve/reject 闭包弃用：结算路径是 notify 唤醒直调 [`Self::fulfill_promise`]，
    /// 不经闭包。
    pub fn atomics_new_waiter_promise(&mut self) -> JsValue {
        let (promise, _resolve, _reject) = self.new_promise_capability();
        promise
    }

    /// 登记 waitAsync waiter：键 = (共享缓冲地址, 元素字节偏移)，同键 FIFO 追加，
    /// 条目带本 realm 编号（Wake 邮件按 realm 分流结算）。
    ///
    /// # 注意事项
    /// 调用方须传登记时刻视图的 `buffer` 共享缓冲；run 边界清本 realm 条目
    /// （`clear_execution_state`），清位后 promise 无强根自然回收。
    pub fn atomics_register_waiter(
        &mut self, buffer: &Arc<SharedBuffer>, offset: usize, promise: JsValue, timeout_ms: f64,
    ) {
        if let Some(slot) = self.host_atomics {
            (slot.register_waiter)(self, buffer, offset, promise, timeout_ms);
            return;
        }
        self.host_waiters.register(
            buffer,
            offset,
            promise,
            Arc::as_ptr(&self.kernel_core) as usize,
            self.realm_id(),
            timeout_ms,
        );
    }

    /// 唤醒 (共享缓冲, 偏移) 处登记的前 `count` 个 waiter（`<= 0` 不唤醒、`+Inf`
    /// 全唤醒）：只计未标记条目；本 realm 条目逐个直调 `fulfill_promise` 结算
    /// "ok"（反应入队随 run 收尾 drain 执行），远端条目标记留表并向全部 worker
    /// 发 `WorkerMail::Wake`（worker 只结算本 realm 已标记条目）。
    ///
    /// # 返回
    /// 实际唤醒数（本 realm 结算数 + 远端计数；队列不存在或不足时为 0 / 队列长）。
    pub fn atomics_wake_waiters(&mut self, buffer: &Arc<SharedBuffer>, offset: usize, count: f64) -> usize {
        if let Some(slot) = self.host_atomics {
            return (slot.wake_waiters)(self, buffer, offset, count);
        }
        // 存储借用与结算用的 Vm 借用是不相干字段，经裸指针拆开双借。
        let this: *mut Vm = self;
        // SAFETY: self 独占借用，wake 期间 Vm 不移动。
        unsafe { (*this).host_waiters.wake(&mut *this, buffer, offset, count) }
    }

    /// worker 收到 `WorkerMail::Wake`：结算全局表中本 realm 在 (共享缓冲地址,
    /// 偏移) 处已标记的前 `count` 个 waiter（逐个 "ok"），并 drain 微任务
    /// 跑结算反应。
    pub fn atomics_wake_realm_waiters(&mut self, buffer_addr: usize, offset: usize, count: f64) {
        // 存储借用与结算用的 Vm 借用是不相干字段，经裸指针拆开双借。
        let this: *mut Vm = self;
        // SAFETY: self 独占借用，wake 期间 Vm 不移动。
        unsafe { (*this).host_waiters.wake_realm(buffer_addr, offset, count, &mut *this) };
        self.drain_microtasks();
    }
}

/// 宿主侧包装入口（无 Vm）：出队并计数键下 `realm` 登记的前 `count` 个条目，
/// 不结算（真实结算经 Vm 槽路径）。
pub fn host_waiters_drain_realm(buffer_addr: usize, offset: usize, count: f64, core: usize, realm: u32) -> usize {
    use crate::vm::host::GLOBAL_WAITERS;
    let key = (buffer_addr, offset);
    let mut table = GLOBAL_WAITERS.lock();
    let Some(entries) = table.get_mut(&key) else { return 0 };
    let pool: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.core == core && e.realm == realm && !e.woken)
        .map(|(i, _)| i)
        .collect();
    let n = if count <= 0.0 {
        0
    } else if count.is_infinite() {
        pool.len()
    } else {
        (count as usize).min(pool.len())
    };
    // 逆序出队前 n 个（保前序条目下标稳定）。
    pool.iter().take(n).rev().for_each(|&i| {
        entries.remove(i);
    });
    n
}
