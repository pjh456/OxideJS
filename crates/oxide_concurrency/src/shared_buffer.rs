//! 共享字节缓冲：SharedArrayBuffer 的跨线程共享存储。
//!
//! 关键约定：
//! - 字节区一次性预分配至真实上限并零填充，此后不再重分配；`grow` 只推进活长，O(1)。
//! - `write_range` 经 `&self` 裸写（字节区归本结构独占，类型不暴露 `&mut [u8]`），多线程并发写安全。
//! - 账目单位是预分配真实上限：构造时计入共享缓冲账本（`SharedBufferLedger`），`Drop` 减同值。
//! - 阻塞等待表按字节偏移登记 waiter 槽（condvar + 序号）；`notify` 唤醒前
//!   `count` 个槽并推进代际，`wait_block` 经代际判定醒来原因。

use std::collections::HashMap;
use std::mem::size_of;
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;
use thiserror::Error;

use parking_lot::{Condvar, Mutex};

/// 共享字节缓冲操作的越界错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum SharedBufferError {
    /// 写范围超出活长（offset + data 长度 > len）。
    #[error("共享缓冲越界")]
    OutOfRange,
}

/// 共享字节缓冲账本：存活 `SharedBuffer` 的预分配真实上限之和。
///
/// 核（`KernelCore`）与各 `SharedBuffer` 经 `Arc` 共持同一账本：构造加账、
/// `Drop` 减账都落在账本上，缓冲本体不依赖核类型。
#[derive(Debug)]
pub struct SharedBufferLedger {
    bytes: AtomicUsize,
}

impl SharedBufferLedger {
    /// 新建空账本（计数从 0 起）。
    pub fn new() -> Self {
        Self { bytes: AtomicUsize::new(0) }
    }

    /// 读取存活共享缓冲的预分配真实上限之和（字节）。
    pub fn bytes(&self) -> usize {
        self.bytes.load(Ordering::Relaxed)
    }

    /// 加账（`SharedBuffer` 构造调用；单位是预分配真实上限）。
    pub fn add(&self, bytes: usize) {
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    /// 减账（`SharedBuffer` 析构调用；单位是预分配真实上限）。
    pub fn sub(&self, bytes: usize) {
        self.bytes.fetch_sub(bytes, Ordering::Relaxed);
    }
}

impl Default for SharedBufferLedger {
    fn default() -> Self {
        Self::new()
    }
}

/// 单个阻塞 waiter 槽：序号（登记序标识）+ condvar + 已唤醒标志。
#[derive(Debug)]
struct WaitSlot {
    seq: u64,
    /// 堆上 Condvar：槽在列表里搬移（唤醒/注销重排）时堆地址不变，
    /// 并发 waiter 持有的裸指针与 notify 的 notify_one 恒指同一对象。
    condvar: Box<Condvar>,
    notified: bool,
}

/// 单偏移等待表：序号发号器 + waiter 槽列表（登记序）。
#[derive(Debug, Default)]
struct WaitList {
    next_seq: u64,
    slots: Vec<WaitSlot>,
}

/// 跨线程共享字节缓冲：预分配至真实上限，活长经原子推进。
///
/// 全部字段 `Send + Sync`，可经 `Arc` 跨线程共享；账目入口是结构持有的
/// `Arc<SharedBufferLedger>`，`Drop` 时从账本减预分配真实上限。
#[derive(Debug)]
pub struct SharedBuffer {
    /// 共享字节区，预分配至真实上限并零填充。
    bytes: Arc<Vec<u8>>,
    /// 活字节长（growable 经原子推进）。
    length: AtomicUsize,
    /// 预分配真实上限。
    max_length: usize,
    /// 账目入口。
    ledger: Arc<SharedBufferLedger>,
    /// 阻塞等待表：字节偏移 → 等待表。
    waits: Mutex<HashMap<usize, WaitList>>,
}

// 九操作乘四宽度 SeqCst 原子方法生成宏。
//
// 对齐前提：`AtomicU{16,32,64}::from_ptr` 要求指针按宽度对齐。字节区经全局
// 分配器分配（实返 16 字节对齐块），偏移恒为元素字节数倍数（规范保证视图
// byte_offset 是元素字节数倍数、索引为整数），与既有元素读写路径（`read_element`
// / `write_element` 对 u8 切片做按对齐读）同一前提。
macro_rules! impl_atomic_width {
    ($atomic:ty, $ty:ty,
     $load:ident, $store:ident, $swap:ident, $cas:ident,
     $fadd:ident, $fsub:ident, $fand:ident, $for:ident, $fxor:ident) => {
        /// 读取 `offset` 处的位宽整数值（SeqCst 序）。
        pub fn $load(&self, offset: usize) -> $ty {
            debug_assert!(offset + size_of::<$ty>() <= self.len(), "atomic load 越界");
            let ptr = unsafe { self.bytes.as_ptr().add(offset) as *mut $ty };
            // SAFETY: 字节区归本结构独占且类型不暴露 `&mut [u8]`，`from_ptr`
            // 不引入别名；对齐前提见宏注记。
            unsafe { <$atomic>::from_ptr(ptr).load(Ordering::SeqCst) }
        }

        /// 向 `offset` 处写入位宽整数值（SeqCst 序）。
        pub fn $store(&self, offset: usize, value: $ty) {
            debug_assert!(offset + size_of::<$ty>() <= self.len(), "atomic store 越界");
            let ptr = unsafe { self.bytes.as_ptr().add(offset) as *mut $ty };
            unsafe { <$atomic>::from_ptr(ptr).store(value, Ordering::SeqCst) }
        }

        /// 交换 `offset` 处值：写入 `value` 并返回操作前旧值（SeqCst 序）。
        pub fn $swap(&self, offset: usize, value: $ty) -> $ty {
            debug_assert!(offset + size_of::<$ty>() <= self.len(), "atomic swap 越界");
            let ptr = unsafe { self.bytes.as_ptr().add(offset) as *mut $ty };
            unsafe { <$atomic>::from_ptr(ptr).swap(value, Ordering::SeqCst) }
        }

        /// 比较交换：`offset` 处等于 `expected` 时写入 `replacement` 返
        /// `Ok(replacement)`，否则返 `Err(旧值)`（SeqCst 序）。
        pub fn $cas(&self, offset: usize, expected: $ty, replacement: $ty) -> Result<$ty, $ty> {
            debug_assert!(offset + size_of::<$ty>() <= self.len(), "atomic compare_exchange 越界");
            let ptr = unsafe { self.bytes.as_ptr().add(offset) as *mut $ty };
            match unsafe {
                <$atomic>::from_ptr(ptr).compare_exchange(expected, replacement, Ordering::SeqCst, Ordering::SeqCst)
            } {
                Ok(_) => Ok(replacement),
                Err(actual) => Err(actual),
            }
        }

        /// 原子加：返回操作前旧值（SeqCst 序，环绕语义）。
        pub fn $fadd(&self, offset: usize, value: $ty) -> $ty {
            debug_assert!(offset + size_of::<$ty>() <= self.len(), "atomic fetch_add 越界");
            let ptr = unsafe { self.bytes.as_ptr().add(offset) as *mut $ty };
            unsafe { <$atomic>::from_ptr(ptr).fetch_add(value, Ordering::SeqCst) }
        }

        /// 原子减：返回操作前旧值（SeqCst 序，环绕语义）。
        pub fn $fsub(&self, offset: usize, value: $ty) -> $ty {
            debug_assert!(offset + size_of::<$ty>() <= self.len(), "atomic fetch_sub 越界");
            let ptr = unsafe { self.bytes.as_ptr().add(offset) as *mut $ty };
            unsafe { <$atomic>::from_ptr(ptr).fetch_sub(value, Ordering::SeqCst) }
        }

        /// 原子按位与：返回操作前旧值（SeqCst 序）。
        pub fn $fand(&self, offset: usize, value: $ty) -> $ty {
            debug_assert!(offset + size_of::<$ty>() <= self.len(), "atomic fetch_and 越界");
            let ptr = unsafe { self.bytes.as_ptr().add(offset) as *mut $ty };
            unsafe { <$atomic>::from_ptr(ptr).fetch_and(value, Ordering::SeqCst) }
        }

        /// 原子按位或：返回操作前旧值（SeqCst 序）。
        pub fn $for(&self, offset: usize, value: $ty) -> $ty {
            debug_assert!(offset + size_of::<$ty>() <= self.len(), "atomic fetch_or 越界");
            let ptr = unsafe { self.bytes.as_ptr().add(offset) as *mut $ty };
            unsafe { <$atomic>::from_ptr(ptr).fetch_or(value, Ordering::SeqCst) }
        }

        /// 原子按位异或：返回操作前旧值（SeqCst 序）。
        pub fn $fxor(&self, offset: usize, value: $ty) -> $ty {
            debug_assert!(offset + size_of::<$ty>() <= self.len(), "atomic fetch_xor 越界");
            let ptr = unsafe { self.bytes.as_ptr().add(offset) as *mut $ty };
            unsafe { <$atomic>::from_ptr(ptr).fetch_xor(value, Ordering::SeqCst) }
        }
    };
}

impl SharedBuffer {
    /// 定长构造：字节序列即活内容，上限即字节序列长度。
    ///
    /// # 副作用
    /// - 账本加字节序列长度（真实上限）。
    pub fn new(ledger: Arc<SharedBufferLedger>, bytes: Vec<u8>) -> Self {
        let bytes = Arc::new(bytes);
        let len = bytes.len();
        ledger.add(len);
        Self {
            bytes,
            length: AtomicUsize::new(len),
            max_length: len,
            ledger,
            waits: Mutex::new(HashMap::new()),
        }
    }

    /// 可增长构造：预分配至 `max_len` 并零填充，初始活长 `initial_len`。
    ///
    /// # 边界与前提
    /// - `initial_len` 不得超过 `max_len`（debug 构建 fail-fast）。
    ///
    /// # 副作用
    /// - 账本加 `max_len`（真实上限），而非 `initial_len`。
    pub fn new_growable(ledger: Arc<SharedBufferLedger>, initial_len: usize, max_len: usize) -> Self {
        debug_assert!(initial_len <= max_len, "initial_len must not exceed max_len");
        let bytes = Arc::new(vec![0u8; max_len]);
        ledger.add(max_len);
        Self {
            bytes,
            length: AtomicUsize::new(initial_len),
            max_length: max_len,
            ledger,
            waits: Mutex::new(HashMap::new()),
        }
    }

    /// 读取当前活字节长。
    pub fn len(&self) -> usize {
        self.length.load(Ordering::SeqCst)
    }

    /// 判断活区是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 读取预分配真实上限。
    pub fn max_len(&self) -> usize {
        self.max_length
    }

    /// 活长区只读切片。
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len()]
    }

    /// 把 `data` 写入活长区 `offset` 起（经 `&self` 裸写）。
    ///
    /// # 边界与前提
    /// - `offset + data.len()` 超过活长时返回 `OutOfRange`，不做任何写入；
    /// - 写入不改变活长。
    ///
    /// # 注意事项
    /// - 字节区归本结构独占且类型不暴露 `&mut [u8]`，经 `&self` 裸写不构成别名；
    ///   不得新增 `bytes_mut` 一类方法，否则该前提失效。
    pub fn write_range(&self, offset: usize, data: &[u8]) -> Result<(), SharedBufferError> {
        let end = offset.checked_add(data.len()).ok_or(SharedBufferError::OutOfRange)?;
        if end > self.len() {
            return Err(SharedBufferError::OutOfRange);
        }
        unsafe {
            // 字节区归本结构独占，裸写目标即其内部可变区。
            let dest = self.bytes.as_ptr().add(offset) as *mut u8;
            std::ptr::copy_nonoverlapping(data.as_ptr(), dest, data.len());
        }
        Ok(())
    }

    /// 把活长推进到 `new_len`（只增不缩），返回操作后活长。
    ///
    /// # 边界与前提
    /// - 缩长（`new_len` 不大于当前活长）与超上限（`new_len` 大于 `max_len`）均被拒绝，
    ///   返回当前活长；
    /// - 字节区已预分配，推进只改原子计数，O(1)。
    ///
    /// # 副作用
    /// - 经 CAS 循环推进 `length`；并发调用各自至多推进一次。
    pub fn grow(&self, new_len: usize) -> usize {
        let mut cur = self.length.load(Ordering::SeqCst);
        loop {
            // 缩长与超上限统一拒绝，返回当前活长。
            if new_len <= cur || new_len > self.max_length {
                return cur;
            }
            match self
                .length
                .compare_exchange_weak(cur, new_len, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return new_len,
                Err(next) => cur = next,
            }
        }
    }

    /// 在 `offset` 登记一个阻塞 waiter，返回登记序号（`wait_block` /
    /// `wait_unregister` 的钥匙）。
    pub fn wait_register(&self, offset: usize) -> u64 {
        let mut waits = self.waits.lock();
        let list = waits.entry(offset).or_default();
        list.next_seq += 1;
        let seq = list.next_seq;
        list.slots.push(WaitSlot {
            seq,
            condvar: Box::new(Condvar::new()),
            notified: false,
        });
        seq
    }

    /// 注销 `offset` 处序号 `seq` 的 waiter；该偏移等待表空时移除条目。
    pub fn wait_unregister(&self, offset: usize, seq: u64) {
        let mut waits = self.waits.lock();
        let Some(list) = waits.get_mut(&offset) else { return };
        if let Some(pos) = list.slots.iter().position(|s| s.seq == seq) {
            list.slots.remove(pos);
        }
        if list.slots.is_empty() {
            waits.remove(&offset);
        }
    }

    /// 阻塞等待 `offset` 处序号 `seq` 的 waiter 被唤醒：被 `notify` 唤醒返
    /// `true`，到达 `deadline`（`None` 为无限期）返 `false`。醒来即移除本槽。
    pub fn wait_block(&self, offset: usize, seq: u64, deadline: Option<Instant>) -> bool {
        let mut waits = self.waits.lock();
        loop {
            let Some(list) = waits.get_mut(&offset) else { return true };
            let Some(pos) = list.slots.iter().position(|s| s.seq == seq) else {
                return true;
            };
            if list.slots[pos].notified {
                list.slots.remove(pos);
                if list.slots.is_empty() {
                    waits.remove(&offset);
                }
                return true;
            }
            // condvar 堆上分配：槽搬移时堆地址不变，waiter 裸指针与 notify
            // 的 notify_one 恒指同一对象（锁守卫移交 wait 期间表不经本锁变更）。
            let condvar: &Condvar = &list.slots[pos].condvar;
            let condvar_ptr: *const Condvar = condvar;
            match deadline {
                None => unsafe { (*condvar_ptr).wait(&mut waits) },
                Some(deadline) => {
                    if Instant::now() >= deadline {
                        return false;
                    }
                    unsafe { (*condvar_ptr).wait_until(&mut waits, deadline) };
                }
            }
        }
    }

    /// 唤醒 `offset` 处登记序前 `count` 个 waiter（`usize::MAX` 为全部），
    /// 返回唤醒数。
    pub fn notify(&self, offset: usize, count: usize) -> usize {
        let mut waits = self.waits.lock();
        let Some(list) = waits.get_mut(&offset) else { return 0 };
        let n = count.min(list.slots.len());
        for slot in list.slots.iter_mut().take(n) {
            slot.notified = true;
            slot.condvar.notify_one();
        }
        n
    }

    // 九操作乘四宽度（u8 / u16 / u32 / u64）SeqCst 原子方法，宏生成。
    impl_atomic_width!(
        AtomicU8,
        u8,
        load_u8,
        store_u8,
        swap_u8,
        compare_exchange_u8,
        fetch_add_u8,
        fetch_sub_u8,
        fetch_and_u8,
        fetch_or_u8,
        fetch_xor_u8
    );
    impl_atomic_width!(
        AtomicU16,
        u16,
        load_u16,
        store_u16,
        swap_u16,
        compare_exchange_u16,
        fetch_add_u16,
        fetch_sub_u16,
        fetch_and_u16,
        fetch_or_u16,
        fetch_xor_u16
    );
    impl_atomic_width!(
        AtomicU32,
        u32,
        load_u32,
        store_u32,
        swap_u32,
        compare_exchange_u32,
        fetch_add_u32,
        fetch_sub_u32,
        fetch_and_u32,
        fetch_or_u32,
        fetch_xor_u32
    );
    impl_atomic_width!(
        AtomicU64,
        u64,
        load_u64,
        store_u64,
        swap_u64,
        compare_exchange_u64,
        fetch_add_u64,
        fetch_sub_u64,
        fetch_and_u64,
        fetch_or_u64,
        fetch_xor_u64
    );
}

impl Drop for SharedBuffer {
    fn drop(&mut self) {
        // 账目单位与构造时加账一致：预分配真实上限。
        self.ledger.sub(self.bytes.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_ledger() -> Arc<SharedBufferLedger> {
        Arc::new(SharedBufferLedger::new())
    }

    #[test]
    fn shared_buffer_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<SharedBuffer>();
    }

    #[test]
    fn new_fixed_size_len_and_accounting() {
        let ledger = new_ledger();
        let buf = SharedBuffer::new(ledger.clone(), vec![1, 2, 3, 4]);
        assert_eq!(buf.len(), 4);
        assert_eq!(buf.max_len(), 4);
        assert_eq!(buf.as_slice(), &[1, 2, 3, 4]);
        assert_eq!(ledger.bytes(), 4);
    }

    #[test]
    fn new_growable_preallocates_to_max() {
        let ledger = new_ledger();
        let buf = SharedBuffer::new_growable(ledger.clone(), 2, 8);
        assert_eq!(buf.len(), 2);
        assert_eq!(buf.max_len(), 8);
        assert_eq!(buf.as_slice(), &[0, 0]);
        // 账目单位是预分配真实上限，而非初始活长。
        assert_eq!(ledger.bytes(), 8);
    }

    #[test]
    fn write_range_updates_live_region() {
        let ledger = new_ledger();
        let buf = SharedBuffer::new(ledger, vec![0u8; 8]);
        buf.write_range(2, &[9, 8, 7]).unwrap();
        assert_eq!(buf.as_slice(), &[0, 0, 9, 8, 7, 0, 0, 0]);
        assert_eq!(buf.len(), 8);
    }

    #[test]
    fn write_range_rejects_out_of_range() {
        let ledger = new_ledger();
        let buf = SharedBuffer::new(ledger, vec![0u8; 4]);
        assert_eq!(buf.write_range(3, &[1, 2]), Err(SharedBufferError::OutOfRange));
        // offset 溢出加法同样按越界处理。
        assert_eq!(buf.write_range(usize::MAX, &[1]), Err(SharedBufferError::OutOfRange));
        // 拒绝时活长不变。
        assert_eq!(buf.len(), 4);
    }

    #[test]
    fn grow_only_increases_and_caps_at_max() {
        let ledger = new_ledger();
        let buf = SharedBuffer::new_growable(ledger, 2, 8);
        assert_eq!(buf.grow(5), 5);
        assert_eq!(buf.as_slice(), &[0, 0, 0, 0, 0]);
        // 缩长被拒绝，活长不变。
        assert_eq!(buf.grow(3), 5);
        // 超上限被拒绝，活长不变。
        assert_eq!(buf.grow(9), 5);
        // 恰好到上限成功。
        assert_eq!(buf.grow(8), 8);
    }

    #[test]
    fn drop_returns_accounting_to_zero() {
        let ledger = new_ledger();
        {
            let fixed = SharedBuffer::new(ledger.clone(), vec![0u8; 4]);
            // 作用域末隐式析构，验证减账归零。
            let _growable = SharedBuffer::new_growable(ledger.clone(), 0, 16);
            assert_eq!(ledger.bytes(), 20);
            drop(fixed);
            assert_eq!(ledger.bytes(), 16);
        }
        assert_eq!(ledger.bytes(), 0);
    }

    #[test]
    fn arc_shared_across_threads() {
        let ledger = new_ledger();
        let buf = Arc::new(SharedBuffer::new_growable(ledger, 0, 16));
        let child = {
            let buf = Arc::clone(&buf);
            std::thread::spawn(move || {
                buf.grow(8);
                buf.write_range(4, &[0xAB, 0xCD]).unwrap();
                buf.len()
            })
        };
        let len = child.join().unwrap();
        assert_eq!(len, 8);
        assert_eq!(buf.as_slice(), &[0, 0, 0, 0, 0xAB, 0xCD, 0, 0]);
    }

    #[test]
    fn fetch_add_atomicity_8_threads() {
        let ledger = new_ledger();
        let buf = Arc::new(SharedBuffer::new(ledger, vec![0u8; 4]));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let buf = Arc::clone(&buf);
                std::thread::spawn(move || {
                    for _ in 0..1000 {
                        buf.fetch_add_u32(0, 1);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        // 真原子性判别：8 线程各 1000 次自增，终值恰为 8000（读-改-写会丢更新）。
        assert_eq!(buf.load_u32(0), 8000);
    }

    #[test]
    fn compare_exchange_contention_exactly_one_wins() {
        let ledger = new_ledger();
        let buf = Arc::new(SharedBuffer::new(ledger, vec![0u8; 4]));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let buf = Arc::clone(&buf);
                std::thread::spawn(move || buf.compare_exchange_u32(0, 0, 1).is_ok())
            })
            .collect();
        let winners = handles.into_iter().map(|h| h.join().unwrap()).filter(|won| *won).count();
        assert_eq!(winners, 1);
        assert_eq!(buf.load_u32(0), 1);
    }

    #[test]
    fn load_store_cross_thread_visibility() {
        let ledger = new_ledger();
        let buf = Arc::new(SharedBuffer::new(ledger, vec![0u8; 8]));
        let child = {
            let buf = Arc::clone(&buf);
            std::thread::spawn(move || {
                buf.store_u64(0, 0x1122_3344_5566_7788);
            })
        };
        child.join().unwrap();
        assert_eq!(buf.load_u64(0), 0x1122_3344_5566_7788);
    }

    #[test]
    fn fetch_add_wraps_u8() {
        let ledger = new_ledger();
        let buf = SharedBuffer::new(ledger, vec![255u8; 1]);
        // 255 + 255 环绕：返回操作前旧值 255，槽值 254。
        let old = buf.fetch_add_u8(0, 255);
        assert_eq!(old, 255);
        assert_eq!(buf.load_u8(0), 254);
    }

    #[test]
    fn fetch_add_all_widths() {
        let ledger = new_ledger();
        let buf = SharedBuffer::new(ledger, vec![0u8; 16]);
        assert_eq!(buf.fetch_add_u8(0, 5), 0);
        assert_eq!(buf.fetch_add_u16(2, 7), 0);
        assert_eq!(buf.fetch_add_u32(4, 9), 0);
        assert_eq!(buf.fetch_add_u64(8, 11), 0);
        assert_eq!(buf.load_u8(0), 5);
        assert_eq!(buf.load_u16(2), 7);
        assert_eq!(buf.load_u32(4), 9);
        assert_eq!(buf.load_u64(8), 11);
    }

    #[test]
    fn error_display_string() {
        assert_eq!(SharedBufferError::OutOfRange.to_string(), "共享缓冲越界");
    }

    #[test]
    fn wait_notify_wakes_blocked_thread() {
        let ledger = new_ledger();
        let buf = Arc::new(SharedBuffer::new(ledger, vec![0u8; 8]));
        let seq = buf.wait_register(0);
        let waiter = {
            let buf = Arc::clone(&buf);
            std::thread::spawn(move || {
                let notified = buf.wait_block(0, seq, None);
                (notified, buf.load_u32(0))
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(20));
        buf.store_u32(0, 7);
        assert_eq!(buf.notify(0, 1), 1);
        let (notified, value) = waiter.join().unwrap();
        assert!(notified, "waiter 应被唤醒");
        assert_eq!(value, 7, "醒后应读到对端写入值");
    }

    #[test]
    fn wait_block_times_out_without_notify() {
        let ledger = new_ledger();
        let buf = SharedBuffer::new(ledger, vec![0u8; 4]);
        let seq = buf.wait_register(0);
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(30);
        assert!(!buf.wait_block(0, seq, Some(deadline)), "无唤醒应超时返回");
        // 超时注销后重登记：旧槽移除，新槽可被唤醒。
        buf.wait_unregister(0, seq);
        let seq2 = buf.wait_register(0);
        assert_eq!(buf.notify(0, 1), 1);
        assert!(buf.wait_block(0, seq2, None), "重登记槽应被唤醒");
    }

    #[test]
    fn notify_count_limits_woken_waiters() {
        let ledger = new_ledger();
        let buf = SharedBuffer::new(ledger, vec![0u8; 4]);
        let seq_a = buf.wait_register(0);
        let seq_b = buf.wait_register(0);
        assert_eq!(buf.notify(0, 1), 1, "count=1 只唤醒登记序第一个");
        assert!(buf.wait_block(0, seq_a, None), "被唤醒者应返回 true");
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(20);
        assert!(!buf.wait_block(0, seq_b, Some(deadline)), "未唤醒者应超时");
        buf.wait_unregister(0, seq_b);
    }
}
