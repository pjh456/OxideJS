//! Promise 运行时：Promise 状态盒 + resolve/reject 闭包 + 微任务队列。
//!
//! Promise 对象把 `PromiseState` 状态盒（Box）挂在 `native_data`；resolve/reject
//! 是携带目标 promise 的 native 闭包函数（函数对象 prop 存 promise 引用）。
//! 反应（reaction）与 thenable 委托以 `Microtask` 入队 `Vm::job_queue`，
//! 由 `drain_microtasks` 在 `run()` 末尾与事件循环每个 turn 边界 FIFO 执行。
//! 所有盒内 JsValue 由 session GC
//! 经 Promise 对象边追踪（见 `promise_native_edges` / `drop_promise_native`）。

use crate::vm::Vm;
use oxide_types::error::VmError;
use oxide_types::object::JsObject;
use oxide_types::value::JsValue;

mod aggregate;
mod constructor;
mod gc_edges;
mod jobs;
mod reactions;
mod settlement;

pub use oxide_types::promise::{
    drop_promise_native, for_each_job_value, promise_native_edges, promise_native_size, promise_settled_value,
    promise_state_ref, Microtask, PromiseReaction, PromiseState, PromiseStateKind,
};

/// 是否原生 Promise 对象（纯值判定，不依赖 VM 状态；登记门与 `Vm::is_promise_value` 共用）。
pub(crate) fn is_native_promise(v: JsValue) -> bool {
    v.is_object() && {
        let ptr = v.as_js_object_ptr();
        // SAFETY: `is_object` 与 `ptr` 非空双守卫保证可解引用；只读 type_tag 判定，立即消费。
        !ptr.is_null() && unsafe { &*ptr }.is_promise_obj()
    }
}

/// 单次 drain 的微任务处理上限，防止无终止的自我产生链导致活锁。
const MAX_DRAIN_JOBS: usize = 1_000_000;

/// 闭包函数对象上存目标 promise 的属性名。
const PROMISE_PROP: &str = "__oxide_promise__";
/// thenable 委托结算代理标志：绕过 alreadyResolved（委托是真正结算路径）。
const DELEGATED_PROP: &str = "__oxide_delegated__";
/// finally 处理器上存 onFinally 回调的属性名。
const ON_FINALLY_PROP: &str = "__oxide_on_finally__";
/// finally 处理器上区分 reject 角色的属性名。
const FINALLY_REJECT_PROP: &str = "__oxide_finally_reject__";
/// finally 处理器上存派生构造器的属性名。
const FINALLY_CTOR_PROP: &str = "__oxide_finally_ctor__";
/// finally 直通 thunk 上存透传值/拒绝原因的属性名。
const FINALLY_THUNK_VALUE_PROP: &str = "__oxide_finally_thunk_value__";
/// 能力 executor 上捕获 resolve/reject 的属性名。
const CAP_RESOLVE_PROP: &str = "__oxide_cap_resolve__";
const CAP_REJECT_PROP: &str = "__oxide_cap_reject__";

// ── 聚合静态方法（all/race/allSettled/any）内部状态属性 ──
/// 元素处理器函数上存共享记录对象的属性名。
const AGG_RECORD_PROP: &str = "__oxide_agg_record__";
/// 元素处理器函数上存元素下标的属性名。
const AGG_INDEX_PROP: &str = "__oxide_agg_index__";
/// 元素处理器函数上存"已调用一次"标志的属性名。
const AGG_ALREADY_PROP: &str = "__oxide_agg_already__";
/// 记录对象上存剩余未结算元素计数（含尾部哨兵 1）。
const AGG_REMAINING_PROP: &str = "__oxide_agg_remaining__";
/// 记录对象上存结果数组（all 的 values，any 的 errors）。
const AGG_VALUES_PROP: &str = "__oxide_agg_values__";
/// 记录对象上存结果键平行数组（keyed 族：JS 键值序列，与 values 按下标对齐）。
const AGG_KEYS_PROP: &str = "__oxide_agg_keys__";
/// 记录对象上存能力 resolve 闭包。
const AGG_RESOLVE_PROP: &str = "__oxide_agg_resolve__";
/// 记录对象上存能力 reject 闭包。
const AGG_REJECT_PROP: &str = "__oxide_agg_reject__";

// ── Promise.try 包装闭包（W）状态属性 ──
/// W 上存用户 executor 函数。
const TRY_EXECUTOR_PROP: &str = "__oxide_try_executor__";
/// W 上存转发实参数组（resolve/reject 经调用实参传入，不落属性）。
const TRY_ARGS_PROP: &str = "__oxide_try_args__";

/// 聚合静态方法的语义模式（决定元素处理器与结算方式）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum AggregateKind {
    All,
    Race,
    AllSettled,
    Any,
}

/// IsConstructor 近似判定：可调用、非 arrow，且 native 函数须带构造器 tag
/// （与 `construct_ctor` 的校验一致）；bound 包装恒接受（target 可构造性在
/// `dispatch_new_bound` 入口复核）。
fn is_constructor_value(c: JsValue) -> bool {
    if !c.is_object() {
        return false;
    }
    // SAFETY: is_object 保证指针非空且指向存活 arena 对象，此处只读函数标志并立即消费。
    let c_obj = unsafe { &*c.as_js_object_ptr() };
    c_obj.is_function()
        && !c_obj.is_arrow()
        && !(c_obj.native_fn().is_some()
            && c_obj.type_tag != JsObject::OBJ_TYPE_CONSTRUCTOR
            && c_obj.type_tag != JsObject::OBJ_TYPE_BOUND)
}

// ── session GC 支撑：状态盒中的 JsValues 作为 Promise 对象边追踪 ──
// 边函数与状态盒引用本体在 oxide_types::promise（执行核心与运行时共用），
// 此处经 mod.rs 再导出保持 `super::` 路径不变。

/// 执行核心经此 trait 调 oxide_async 的 Promise 入口，避免包级循环依赖。
impl oxide_types::promise::PromiseVmExt for Vm {
    fn init_promise_intrinsics(&mut self) {
        Vm::init_promise_intrinsics(self);
    }
    fn perform_promise_then(
        &mut self, this_val: JsValue, on_fulfilled: JsValue, on_rejected: JsValue,
    ) -> Result<JsValue, JsValue> {
        Vm::perform_promise_then(self, this_val, on_fulfilled, on_rejected)
    }
    fn drain_microtasks(&mut self) {
        Vm::drain_microtasks(self);
    }
    fn new_promise_capability(&mut self) -> (JsValue, JsValue, JsValue) {
        Vm::new_promise_capability(self)
    }
    fn add_fn_name_length(&mut self, obj: &mut JsObject, name: &str, length: u8) {
        Vm::add_fn_name_length(self, obj, name, length);
    }
    fn fulfill_promise(&mut self, promise: JsValue, value: JsValue) -> Result<(), VmError> {
        Vm::fulfill_promise(self, promise, value)
    }
    fn module_wait_all(&mut self, args: &[u8]) -> oxide_runtime_api::NativeResult {
        Vm::module_wait_all(self, args)
    }
    fn promise_resolve(&mut self, value: JsValue) -> Result<JsValue, JsValue> {
        Vm::promise_resolve(self, value)
    }
    fn reject_promise(&mut self, promise: JsValue, reason: JsValue) -> Result<(), VmError> {
        Vm::reject_promise(self, promise, reason)
    }
    fn resolve_promise(&mut self, promise: JsValue, x: JsValue) -> Result<(), VmError> {
        Vm::resolve_promise(self, promise, x)
    }
    fn is_promise_value(&self, v: JsValue) -> bool {
        Vm::is_promise_value(self, v)
    }
}
