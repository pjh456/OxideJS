//! `Heap` 接口在 oxide_heap（[`oxide_heap::Heap`]）；本模块只留 `impl Heap for
//! Vm`：逐个委托既有入口（session 对象表、字符串/BigInt/cell 分配、`SessionGc`
//! 收集与清扫、realm 堆释放与全量重置）。

use oxide_heap::{Heap, SessionGc};
use oxide_types::object::{Cell, JsObject, JsString};
use oxide_types::value::JsValue;

use crate::vm::Vm;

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
