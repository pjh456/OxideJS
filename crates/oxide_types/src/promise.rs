//! Promise 状态盒与微任务类型：oxide_async 的执行核心与 Promise 运行时
//! 共用的数据本体。状态盒存于 Promise 对象 `native_data`，
//! 盒内 JsValue 全部由 session GC 按 Promise 对象边追踪。

use crate::error::VmError;
use crate::native_result::NativeResult;
use crate::object::JsObject;
use crate::value::JsValue;

/// Promise 的 settled 状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromiseStateKind {
    Pending,
    Fulfilled,
    Rejected,
}

/// `then` 注册的一条反应：派生 promise 的能力（promise + resolve/reject）+ 处理器。
#[derive(Clone)]
pub struct PromiseReaction {
    pub promise: JsValue,
    pub resolve: JsValue,
    pub reject: JsValue,
    pub handler: JsValue,
    pub is_fulfill: bool,
}

/// Promise 状态盒：存于 Promise 对象 `native_data`，所有 JsValue 是 GC 边。
pub struct PromiseState {
    pub state: PromiseStateKind,
    pub result: JsValue,
    pub reactions: Vec<PromiseReaction>,
    /// 本 promise 能力上的 resolve/reject 闭包（thenable 委托入队时取用）。
    pub resolve_fn: JsValue,
    pub reject_fn: JsValue,
    /// resolve/reject 是否已被调用过（Resolve Promise Functions 的 alreadyResolved）。
    /// 首次调用后置位，后续任何 resolve/reject（含 thenable 委托期间）均 no-op。
    pub already_resolved: bool,
}

/// 一条微任务（job）。
pub enum Microtask {
    /// 反应任务：调 `handler(argument)`，结果经能力 resolve/reject 交付；空处理器直通。
    Reaction {
        is_fulfill: bool,
        handler: JsValue,
        argument: JsValue,
        resolve: JsValue,
        reject: JsValue,
    },
    /// thenable 委托任务：调 `then(thenable, resolve, reject)`。
    Thenable {
        thenable: JsValue,
        then: JsValue,
        resolve: JsValue,
        reject: JsValue,
    },
}

/// 状态盒引用：`native_data` 为空返 `None`。
pub fn promise_state_ref(obj: &JsObject) -> Option<&PromiseState> {
    let ptr = obj.native_data() as *const PromiseState;
    if ptr.is_null() {
        None
    } else {
        // SAFETY: native_data 由 Box::into_raw 分配，生命周期与 Promise 对象一致。
        Some(unsafe { &*ptr })
    }
}

/// Promise 状态盒内全部值边（GC mark 边）：对象/字符串/BigInt 均产出，
/// 消费侧按值类型分发到对象栈与存活集。
pub fn promise_native_edges(obj: &JsObject) -> Vec<JsValue> {
    let Some(state) = promise_state_ref(obj) else {
        return Vec::new();
    };
    let mut edges = Vec::new();
    edges.push(state.result);
    edges.push(state.resolve_fn);
    edges.push(state.reject_fn);
    for r in &state.reactions {
        edges.push(r.promise);
        edges.push(r.resolve);
        edges.push(r.reject);
        edges.push(r.handler);
    }
    edges
}

/// 只读核算 Promise 状态盒字节（不释放），供 GC 账目核算。
pub fn promise_native_size(obj: &JsObject) -> u64 {
    if !obj.is_promise_obj() {
        return 0;
    }
    let ptr = obj.native_data() as *mut PromiseState;
    if ptr.is_null() {
        return 0;
    }
    // SAFETY: !is_promise_obj 与 ptr.is_null 已早退，ptr 非空且指向存活 Box<PromiseState>，此处只读容量不释放。
    unsafe {
        std::mem::size_of::<PromiseState>() as u64
            + (*ptr).reactions.capacity() as u64 * std::mem::size_of::<PromiseReaction>() as u64
    }
}

/// 释放 Promise 状态盒（对象被回收时），返回释放字节数。
pub fn drop_promise_native(obj: &JsObject) -> u64 {
    let bytes = promise_native_size(obj);
    if bytes == 0 {
        return 0;
    }
    let ptr = obj.native_data() as *mut PromiseState;
    // SAFETY: ptr 非空（promise_native_size 已验证），Box::from_raw 恰好释放一次。
    let state = unsafe { Box::from_raw(ptr) };
    drop(state);
    bytes
}

/// 读取 Promise 的 settled 值（CLI 格式化用）：`Some((is_fulfilled, value))`，
/// Pending 返回 `None`。
pub fn promise_settled_value(obj: &JsObject) -> Option<(bool, JsValue)> {
    let state = promise_state_ref(obj)?;
    match state.state {
        PromiseStateKind::Pending => None,
        PromiseStateKind::Fulfilled => Some((true, state.result)),
        PromiseStateKind::Rejected => Some((false, state.result)),
    }
}

/// 供外部遍历微任务队列（GC mark/rewrite 用）。
///
/// `group` 是调用方传入的根组来源（微任务队列属 `JobQueue` 组），原样透传给
/// 内层闭包。
pub fn for_each_job_value<G: Copy>(job: &Microtask, group: G, mut f: impl FnMut(G, JsValue)) {
    match job {
        Microtask::Reaction {
            handler,
            argument,
            resolve,
            reject,
            ..
        } => {
            f(group, *handler);
            f(group, *argument);
            f(group, *resolve);
            f(group, *reject);
        }
        Microtask::Thenable {
            thenable,
            then,
            resolve,
            reject,
        } => {
            f(group, *thenable);
            f(group, *then);
            f(group, *resolve);
            f(group, *reject);
        }
    }
}

/// Promise 运行时挂到 Vm 上的四个入口。执行核心（oxide_async）经此 trait 调用
/// 本文件的实现，避免 oxide_async ↔ oxide_types 的包级循环依赖。
pub trait PromiseVmExt {
    /// 安装 %Promise% 内建（构造器、原型方法与静态方法），VM 创建与 full_reset 后调用。
    fn init_promise_intrinsics(&mut self);
    /// `PerformPromiseThen` 入口（内置能力）：注册 fulfill/reject 反应并返回派生 promise。
    fn perform_promise_then(
        &mut self, this_val: JsValue, on_fulfilled: JsValue, on_rejected: JsValue,
    ) -> Result<JsValue, JsValue>;
    /// FIFO drain 微任务队列到清空或上限。
    fn drain_microtasks(&mut self);
    /// 新建 Promise 能力 `(promise, resolve, reject)`。
    fn new_promise_capability(&mut self) -> (JsValue, JsValue, JsValue);
    /// 给函数对象补 name/length 属性（Promise 内建安装用）。
    fn add_fn_name_length(&mut self, obj: &mut JsObject, name: &str, length: u8);
    /// 以值 `value` fulfill promise（已 settle 则 no-op）。
    fn fulfill_promise(&mut self, promise: JsValue, value: JsValue) -> Result<(), VmError>;
    /// `__moduleWaitAll` gate：聚合等待全部 promise 到静止。
    fn module_wait_all(&mut self, args: &[u8]) -> NativeResult;
    /// `Promise.resolve(value)`：value 为 promise 时原样返回，否则新建已 fulfill 能力。
    fn promise_resolve(&mut self, value: JsValue) -> Result<JsValue, JsValue>;
    /// 以原因 `reason` reject promise（已 settle 则 no-op）。
    fn reject_promise(&mut self, promise: JsValue, reason: JsValue) -> Result<(), VmError>;
    /// 以值 `x` resolve promise（经 PromiseResolve 解包 thenable）。
    fn resolve_promise(&mut self, promise: JsValue, x: JsValue) -> Result<(), VmError>;
    /// 是否原生 Promise 对象。
    fn is_promise_value(&self, v: JsValue) -> bool;
}
