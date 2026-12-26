//! session 堆能力接口：分配入口、堆账目、收集、清扫与释放入口。
//!
//! [`Heap`] 把 session 堆的四类分配（对象、字符串、BigInt、cell）、堆账目、
//! 收集、逐表清扫与整堆释放收成一个能力面，调用方经接口操作 session 堆，
//! 不必触碰 `realm.gc` 的内部簿记。[`Vm`] 的实现逐个委托既有入口；
//! 堆统计直接复用 [`SessionGc`] 的公开字段，不建平行结构。对象账目算式
//! 「对象头 + 堆数据」与单 run 分配包络（轻层 / 全量）都收在本接口，调用点
//! 不再内联同一算式。

use oxide_builtins_collections::weak_map;
use oxide_types::object::{Cell, JsObject, JsString};
use oxide_types::value::JsValue;

use crate::session_gc::SessionGc;
use crate::vm::Vm;

/// session 堆能力接口。
///
/// 能力面：分配入口（对象、字符串、BigInt、cell 各一条）、堆账目（单对象、
/// 对象表整表、单 run 轻层 / 全量）、堆统计、收集入口、逐表清扫（字符串、
/// BigInt、cell）与整堆释放。全部方法单次借用进入委托目标，不跨收集持有
/// 借用。
pub trait Heap {
    /// 分配一个 session 对象：置 session 归属位与堆载体位，本体经 `Box::into_raw`
    /// 堆分配，登记 session 对象表并计入堆账目（对象头 + 堆数据），返回裸指针。
    fn alloc_object(&mut self, obj: JsObject) -> *mut JsObject;

    /// 分配一个 session 字符串：move 接收 `String`，返回字符串 `JsValue`。
    fn alloc_string(&mut self, s: String) -> JsValue;

    /// 分配一个 session BigInt box：指针登记 BigInt 表，返回携带指针的
    /// `JsValue`。`&self` 入口。
    fn alloc_bigint(&self, v: num_bigint::BigInt) -> JsValue;

    /// 登记一个已分配的 BigInt box 指针进 BigInt 表。单次借用：外层 `realm.gc`
    /// 不可变借用，内层嵌套 `RefCell` 才 `borrow_mut`。
    fn register_bigint(&self, ptr: *mut num_bigint::BigInt);

    /// 分配一个 upvalue cell：独立堆分配，指针登记 cell 表，返回裸指针。
    /// `&self` 入口。
    fn alloc_cell(&self, value: JsValue, initialized: bool) -> *mut Cell;

    /// 释放全部 session 堆 upvalue cell box（幂等）。仅在完全隔离重置
    /// （`full_reset`）时调用，此时没有存活的 cell_stack / 函数对象 upvalues
    /// 引用它们。
    fn free_cells(&self);

    /// 单对象堆账目：对象头 + 堆数据（属性/元素/meta 向量容量、upvalue 列表
    /// 容量、native 状态盒）。
    fn object_bytes(&self, obj: &JsObject) -> u64;

    /// 对象表整表账目：`session_object_ptrs` 逐条 `object_bytes` 求和，跳过空指针。
    fn object_table_bytes(&self) -> u64;

    /// 本 run 累计分配字节（轻层）：手工账目 + BigInt 表长 × 尺寸 + cell 表长 ×
    /// 尺寸。`realm.gc` 单次借用，三分量两两不相交，O(1) 读。
    fn run_alloc_bytes(&self) -> usize;

    /// 本 run 累计分配字节（全量重算）：存活对象头 + 堆数据 + 存活串（头加
    /// payload）+ BigInt 表长 × 尺寸 + cell 表长 × 尺寸。零增长时与轻层逐位相等。
    fn run_alloc_bytes_full(&self) -> u64;

    /// 堆统计：返回借用的 [`SessionGc`]，13 个公开字段即统计面。
    ///
    /// # 注意事项
    /// - 返回 `Ref` 守卫，调用方在单表达式内消费，不跨 `borrow_mut` 长存。
    fn heap_stats(&self) -> std::cell::Ref<'_, SessionGc>;

    /// 无条件执行一次完整 session GC（mark + 对象原地清扫 + 串/BigInt/cell 清扫）。
    ///
    /// # 边界与前提
    /// - 须在执行外的安全点调用（无在途 builtin 局部裸指针、dispatch 未重入）。
    fn collect(&mut self);

    /// 清扫 session 字符串：保留 mark 存活集，其余经 `Box::from_raw` 释放，
    /// 存活字节补回手工账目。返回释放字节数。委托 [`SessionGc::sweep_session_strings`]。
    fn sweep_strings(&mut self) -> u64;

    /// 清扫 session BigInt box：保留 mark 存活集，其余释放。返回释放字节数。
    /// 委托 [`SessionGc::sweep_session_bigints`]。
    fn sweep_bigints(&mut self) -> u64;

    /// 清扫 session upvalue cell：保留 mark 存活集，其余释放。返回释放字节数。
    /// 委托 [`SessionGc::sweep_session_cells`]。
    fn sweep_cells(&mut self) -> u64;

    /// 释放全部 session 堆数据：对象（本体 + 堆区 + upvalue 列表）、字符串、
    /// BigInt box、cell box。单次 gc 借用逐表排空，每表恰好一次。委托
    /// [`crate::realm::Realm::teardown_session_heap_data`]，full_reset 收尾
    /// 与池回收路径共用。
    fn free_session_heap(&mut self);

    /// 全量隔离重置（池回收路径）：终止 worker、按脏集重建内建与 global、
    /// 拆 session 堆、复位水位与账目。委托 [`Vm::full_reset`]。
    fn full_reset(&mut self);
}

impl Heap for Vm {
    fn alloc_object(&mut self, mut obj: JsObject) -> *mut JsObject {
        obj.set_session_epoch(true);
        obj.set_heap_alloc(true);
        let ptr = Box::into_raw(Box::new(obj));
        // 直 session 分配计入堆账目（与 promote 同式：对象头 + 对象堆数据）：
        // 表登记与账目更新合并进同一次借用。
        // SAFETY: ptr 由上一行 Box::into_raw 产生，登记前有效。
        let bytes = self.object_bytes(unsafe { &*ptr }) as usize;
        let gc = &mut self.realm.gc.borrow_mut();
        gc.session_object_ptrs.push(ptr);
        gc.session_bytes_allocated += bytes;
        ptr
    }

    fn alloc_string(&mut self, s: String) -> JsValue {
        self.new_string_owned(s)
    }

    fn alloc_bigint(&self, v: num_bigint::BigInt) -> JsValue {
        self.new_bigint(v)
    }

    fn register_bigint(&self, ptr: *mut num_bigint::BigInt) {
        self.realm.gc.borrow().session_bigint_ptrs.borrow_mut().push(ptr);
    }

    fn alloc_cell(&self, value: JsValue, initialized: bool) -> *mut Cell {
        self.realm.alloc_cell(value, initialized)
    }

    fn free_cells(&self) {
        self.realm.free_cell_heap_data();
    }

    fn object_bytes(&self, obj: &JsObject) -> u64 {
        std::mem::size_of::<JsObject>() as u64 + SessionGc::object_heap_data_bytes(obj)
    }

    fn object_table_bytes(&self) -> u64 {
        let mut bytes = 0u64;
        for &ptr in self.realm.gc.borrow().session_object_ptrs.iter() {
            if ptr.is_null() {
                continue;
            }
            // SAFETY: ptr 来自 session 对象表登记，对象存活期内有效。
            bytes += self.object_bytes(unsafe { &*ptr });
        }
        bytes
    }

    fn run_alloc_bytes(&self) -> usize {
        let gc = self.realm.gc.borrow();
        let manual = gc.session_bytes_allocated;
        let bigint_len = gc.session_bigint_ptrs.borrow().len();
        let cell_len = gc.session_cell_ptrs.borrow().len();
        manual + bigint_len * std::mem::size_of::<num_bigint::BigInt>() + cell_len * std::mem::size_of::<Cell>()
    }

    fn run_alloc_bytes_full(&self) -> u64 {
        let mut bytes = self.object_table_bytes();
        let gc = self.realm.gc.borrow();
        for &ptr in gc.session_string_ptrs.iter() {
            if ptr.is_null() {
                continue;
            }
            // SAFETY: ptr 在字符串表登记，收尾前有效。
            bytes += (std::mem::size_of::<JsString>() + unsafe { (*ptr).payload_bytes() }) as u64;
        }
        bytes += (gc.session_bigint_ptrs.borrow().len() * std::mem::size_of::<num_bigint::BigInt>()) as u64;
        bytes += (gc.session_cell_ptrs.borrow().len() * std::mem::size_of::<Cell>()) as u64;
        bytes
    }

    fn heap_stats(&self) -> std::cell::Ref<'_, SessionGc> {
        self.session_gc_stats()
    }

    fn collect(&mut self) {
        self.collect_session_gc()
    }

    fn sweep_strings(&mut self) -> u64 {
        let mut gc = std::mem::take(&mut self.realm.gc.borrow_mut().session_gc);
        let freed = gc.sweep_session_strings(self);
        self.realm.gc.borrow_mut().session_gc = gc;
        freed
    }

    fn sweep_bigints(&mut self) -> u64 {
        let mut gc = std::mem::take(&mut self.realm.gc.borrow_mut().session_gc);
        let freed = gc.sweep_session_bigints(self);
        self.realm.gc.borrow_mut().session_gc = gc;
        freed
    }

    fn sweep_cells(&mut self) -> u64 {
        let mut gc = std::mem::take(&mut self.realm.gc.borrow_mut().session_gc);
        let freed = gc.sweep_session_cells(self);
        self.realm.gc.borrow_mut().session_gc = gc;
        freed
    }

    fn free_session_heap(&mut self) {
        self.realm.teardown_session_heap_data();
    }

    fn full_reset(&mut self) {
        Vm::full_reset(self);
    }
}

/// 原地 sweep 的弱键判定：session 键按 mark 位定生死（已标 = 强可达保留，
/// 未标 = 死键丢弃），非 session 键（perm 对象等）不可死、恒保留；symbol
/// 键按值恒等、恒保留。
///
/// # 边界与前提
/// - 时序前提：定夺须先于死对象本体释放执行——判定要读键对象本体的 mark
///   位域，调用点（sweep 弱键定夺相）位于死对象释放相之前，全部键对象（含
///   死键）此刻仍分配，位域读取安全；死键指针此后只作被丢弃的表项内容，
///   不再被解引用。
/// - 死键指针只读对象头位域，不解引用其堆数据（属性区等随释放销毁）。
pub(crate) fn resolve_weak_key_sweep(key: weak_map::WeakKey) -> Option<weak_map::WeakKey> {
    let weak_map::WeakKey::Obj(ptr) = key else {
        return Some(key);
    };
    let mut_ptr = ptr as *mut JsObject;
    // SAFETY: 见时序前提——定夺相键对象仍分配，对象头位域可读。
    let old = unsafe { &*mut_ptr };
    if old.is_session_epoch() && !old.is_gc_marked() {
        return None;
    }
    Some(key)
}
