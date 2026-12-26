//! session 堆能力接口：分配入口、堆统计与收集入口。
//!
//! [`Heap`] 把 session 堆的四类分配（对象、字符串、BigInt、cell）、堆统计与
//! 收集收成一个能力面，调用方经接口操作 session 堆，不必触碰 `realm.gc` 的
//! 内部簿记。[`Vm`] 的实现逐个委托既有入口；堆统计直接复用 [`SessionGc`]
//! 的公开字段，不建平行结构。

use oxide_types::object::{Cell, JsObject};
use oxide_types::value::JsValue;

use crate::session_gc::SessionGc;
use crate::vm::Vm;

/// session 堆能力接口。
///
/// 三类能力面：分配入口（对象、字符串、BigInt、cell 各一条）、堆统计、
/// 收集入口。全部方法单次借用进入委托目标，不跨收集持有借用。
pub trait Heap {
    /// 分配一个 session 对象：登记对象表并计入堆账目，返回裸指针。
    fn alloc_object(&mut self, obj: JsObject) -> *mut JsObject;

    /// 分配一个 session 字符串：move 接收 `String`，返回字符串 `JsValue`。
    fn alloc_string(&mut self, s: String) -> JsValue;

    /// 分配一个 session BigInt box：指针登记 BigInt 表，返回携带指针的
    /// `JsValue`。`&self` 入口。
    fn alloc_bigint(&self, v: num_bigint::BigInt) -> JsValue;

    /// 分配一个 upvalue cell：指针登记 cell 表，返回裸指针。`&self` 入口。
    fn alloc_cell(&self, value: JsValue, initialized: bool) -> *mut Cell;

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
}

impl Heap for Vm {
    fn alloc_object(&mut self, obj: JsObject) -> *mut JsObject {
        self.alloc_object(obj)
    }

    fn alloc_string(&mut self, s: String) -> JsValue {
        self.new_string_owned(s)
    }

    fn alloc_bigint(&self, v: num_bigint::BigInt) -> JsValue {
        self.new_bigint(v)
    }

    fn alloc_cell(&self, value: JsValue, initialized: bool) -> *mut Cell {
        self.realm.gc.borrow().alloc_cell(value, initialized)
    }

    fn heap_stats(&self) -> std::cell::Ref<'_, SessionGc> {
        self.session_gc_stats()
    }

    fn collect(&mut self) {
        self.collect_session_gc()
    }
}
