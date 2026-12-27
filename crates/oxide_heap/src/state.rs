//! 执行状态盒与 native 载荷盒的 GC 核算：生成器 / 异步函数 / 异步生成器 /
//! mapped arguments / Proxy 五族的状态结构、边收集、字节核算与释放。
//!
//! 状态盒存于对象 `native_data`（`Box::into_raw` 分配），生命周期与宿主对象
//! 一致；本模块只读其布局做 GC 接线（mark 边、size、drop），运行时语义
//! （挂起/恢复、调度）在 oxide_async 对应模块。

use std::collections::VecDeque;
use std::mem::size_of;

use oxide_builtins_core::proxy::{proxy_state_ref, ProxyState};
use oxide_types::arguments_map::ArgumentsMapState;
use oxide_types::object::{Cell, JsObject, JsString};
use oxide_types::value::JsValue;

use crate::suspended::SuspendedFrame;

/// 生成器执行阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeneratorPhase {
    /// 尚未开始执行（首次 next 前）。
    New,
    /// 正在执行（body 运行在嵌套 dispatch 循环中）。
    Running,
    /// 已在 `yield` 挂起。
    Suspended,
    /// 已正常返回 / 被 `return()` 提前结束。
    Completed,
}

/// 生成器挂起时的完整执行上下文快照。
///
/// 存在生成器对象 `native_data`（`Box`），跨 `next()` 调用存活；其中所有
/// `JsValue` 由 session GC 经生成器对象边追踪（见 `session_gc`）。
pub struct GeneratorState {
    pub phase: GeneratorPhase,
    /// 生成器函数对象（首次执行时压帧用）。
    pub callee: JsValue,
    /// 首次调用实参。
    pub args: Vec<JsValue>,
    /// 首次调用时的方法接收者（`obj.g()` 的 `obj`），压帧时作 `this` 绑定。
    pub this_value: JsValue,
    /// 完成后返回值。
    pub result: JsValue,
    /// 挂起时的执行上下文（regs/pc/bytecode/各栈段/迭代器/在途异常）。
    pub suspended: SuspendedFrame,
}

/// `next()/return()/throw()` 的注入模式。
#[derive(Debug, Clone, Copy)]
pub enum GeneratorResumeMode {
    /// 普通恢复：`next(v)` 的 v 作为 `yield` 表达式结果（写 reg 0）。
    Next(JsValue),
    /// 提前结束：等价于在挂起点执行 `return v`（触发 finally）。
    Return(JsValue),
    /// 注入异常：等价于在挂起点抛错（被 catch/finally 捕获）。
    Throw(JsValue),
}

/// 异步函数执行阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsyncPhase {
    /// 尚未开始执行（调用时压帧前）。
    New,
    /// 正在执行（body 运行在嵌套 dispatch 循环中）。
    Running,
    /// 已在 `await` 挂起。
    Suspended,
    /// 已正常返回 / 异常结束。
    Completed,
}

/// 异步函数挂起时的完整执行上下文快照 + capability。
///
/// 存在异步上下文对象 `native_data`（`Box`），跨 await 微任务存活；其中所有
/// `JsValue` 由 session GC 经上下文对象边追踪（见 `session_gc`）。
pub struct AsyncState {
    pub phase: AsyncPhase,
    /// 异步函数对象（首次执行时压帧用）。
    pub callee: JsValue,
    /// 首次调用实参。
    pub args: Vec<JsValue>,
    /// 首次调用时的方法接收者（`obj.g()` 的 `obj`），压帧时作 `this` 绑定。
    pub this_value: JsValue,
    /// 完成后返回值。
    pub result: JsValue,
    /// 调用返回给调用方的 capability promise。
    pub promise: JsValue,
    /// capability 上的 resolve/reject 闭包（完成时结算用）。
    pub resolve: JsValue,
    pub reject: JsValue,
    /// 挂起时的执行上下文（regs/pc/bytecode/各栈段/迭代器/在途异常）。
    pub suspended: SuspendedFrame,
}

/// 异步生成器执行阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsyncGenPhase {
    /// 尚未开始执行（参数初始化已完成，首次 next 前）。
    New,
    /// 正在执行（body 运行在嵌套 dispatch 循环中）。
    Running,
    /// 已在 `yield` 挂起，next/return/throw 可恢复。
    YieldSuspended,
    /// 已在 `await` 挂起，仅微任务恢复。
    AwaitSuspended,
    /// 已正常返回 / 被 `return()` 提前结束。
    Completed,
}

/// 一次 next/return/throw 请求：注入模式 + 结算能力（promise/resolve/reject）。
pub struct AsyncGenRequest {
    pub mode: GeneratorResumeMode,
    pub promise: JsValue,
    pub resolve: JsValue,
    pub reject: JsValue,
}

/// `yield*` 委托协议步（异步生成器）：内层 next/return/throw 的 promise 结算后，
/// 步进取续闭包按步推进协议状态机。纯枚举（零 JsValue 字段，零 GC 面）：
/// 结算值经反应实参传递，跨微任务存活由 job 队列 GC 根保证。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelegateStep {
    /// 等内层 next(v) 或 throw(e) 的 promise 结算（两者结算逻辑同构）。
    Inner,
    /// 等内层 return(v) 的 promise 结算（外层 return 请求）。
    Return,
    /// 等内层 return()（close）的 promise 结算（外层 throw 请求，内层无 throw 方法）。
    Close,
    /// 等请求值 promise 结算（外层 return 请求，内层无 return 方法，规范 Await 步）。
    ReturnAwait,
}

/// 异步生成器挂起时的完整执行上下文快照 + 请求队列。
///
/// 存在异步生成器对象 `native_data`（`Box`），跨 next()/微任务存活；其中所有
/// `JsValue` 由 session GC 经异步生成器对象边追踪（见 `session_gc`）。
pub struct AsyncGeneratorState {
    pub phase: AsyncGenPhase,
    /// 异步生成器函数对象（首次执行时压帧用）。
    pub callee: JsValue,
    /// 首次调用实参。
    pub args: Vec<JsValue>,
    /// 首次调用时的方法接收者（`obj.g()` 的 `obj`），压帧时作 `this` 绑定。
    pub this_value: JsValue,
    /// 完成后返回值。
    pub result: JsValue,
    /// next/return/throw 请求队列（FIFO，逐条处理）。
    pub queue: VecDeque<AsyncGenRequest>,
    /// 正在处理的请求：yield 让出 / await 挂起 / 完成时结算。
    pub current: Option<AsyncGenRequest>,
    /// 委托协议步：步进取续闭包消费后恢复；恢复入口恒为 None（纯枚举，零 GC 面）。
    pub delegate_pending: Option<DelegateStep>,
    /// 挂起时的执行上下文（regs/pc/bytecode/各栈段/迭代器/在途异常）。
    pub suspended: SuspendedFrame,
}

// ── 生成器 GC 支撑：状态快照中的 JsValues 作为生成器对象边追踪 ──

#[expect(clippy::mut_from_ref)]
fn generator_state_mut(obj: &JsObject) -> Option<&mut GeneratorState> {
    let ptr = obj.native_data() as *mut GeneratorState;
    if ptr.is_null() {
        None
    } else {
        // SAFETY: native_data 在 create_generator_object 中由 Box::into_raw 分配，
        // 生命周期与生成器对象一致；GC 路径（mark 边收集）只读状态盒。
        Some(unsafe { &mut *ptr })
    }
}

/// 生成器状态内全部引用边的扁平列表（GC mark 边）：对象/字符串/BigInt 均产出，
/// 消费侧按值类型分发到对象栈与存活集。
pub fn generator_native_edges(obj: &JsObject) -> Vec<JsValue> {
    let Some(state) = generator_state_mut(obj) else {
        return Vec::new();
    };
    let mut edges = Vec::new();
    edges.push(state.callee);
    edges.extend(state.args.iter().copied());
    edges.push(state.result);
    state.suspended.for_each_value(|v| edges.push(v));
    edges
}

/// 生成器状态内所有 session 字符串的扁平列表（GC mark 字符串边）。
/// 与 `generator_native_edges` 的对象收集互补，经同一字段清单（自身字段 +
/// `suspended.for_each_value`）产出字符串。
pub fn generator_native_string_edges(obj: &JsObject) -> Vec<*mut JsString> {
    let Some(state) = generator_state_mut(obj) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let push_str = |v: JsValue, out: &mut Vec<*mut JsString>| {
        if v.is_string() {
            out.push(v.as_string_ptr_mut());
        }
    };
    push_str(state.callee, &mut out);
    for &v in &state.args {
        push_str(v, &mut out);
    }
    push_str(state.result, &mut out);
    state.suspended.for_each_value(|v| {
        if v.is_string() {
            out.push(v.as_string_ptr_mut());
        }
    });
    out
}

/// 生成器挂起帧 cell_stack 的 cell 指针扁平列表（GC mark cell 边）。
/// 与 `generator_native_string_edges` 经同一字段清单（`suspended.cell_stack`）
/// 产出，cell 指针不经对象图、须独立入存活集。
pub fn generator_native_cell_edges(obj: &JsObject) -> Vec<*mut Cell> {
    let Some(state) = generator_state_mut(obj) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for cells in &state.suspended.cell_stack {
        for &cell_ptr in cells {
            if !cell_ptr.is_null() {
                out.push(cell_ptr);
            }
        }
    }
    out
}

/// 只读核算生成器状态盒字节（不释放），供 GC 账目核算。
pub fn generator_native_size(obj: &JsObject) -> u64 {
    if !obj.is_generator_obj() {
        return 0;
    }
    let ptr = obj.native_data() as *mut GeneratorState;
    if ptr.is_null() {
        return 0;
    }
    // SAFETY: 通过裸指针读取 capacity 字段，不解引用整个 Box（不移动/释放）。
    unsafe {
        std::mem::size_of::<GeneratorState>() as u64
            + (*ptr).suspended.heap_bytes()
            + (*ptr).args.capacity() as u64 * std::mem::size_of::<JsValue>() as u64
    }
}

/// 释放生成器状态盒（对象被 GC 回收时），返回释放字节数。
pub fn drop_generator_native(obj: &JsObject) -> u64 {
    let bytes = generator_native_size(obj);
    if bytes == 0 {
        return 0;
    }
    let ptr = obj.native_data() as *mut GeneratorState;
    // SAFETY: ptr 非空（generator_native_size 已验证），Box::from_raw 恰好释放一次。
    let state = unsafe { Box::from_raw(ptr) };
    drop(state);
    bytes
}

// ── 异步函数 GC 支撑：状态快照中的 JsValues 作为异步上下文对象边追踪 ──

#[expect(clippy::mut_from_ref)]
fn async_state_mut(obj: &JsObject) -> Option<&mut AsyncState> {
    let ptr = obj.native_data() as *mut AsyncState;
    if ptr.is_null() {
        None
    } else {
        // SAFETY: native_data 在 create_async_context 中由 Box::into_raw 分配，
        // 生命周期与异步上下文对象一致；GC 路径（mark 边收集）只读状态盒。
        Some(unsafe { &mut *ptr })
    }
}

/// 异步上下文状态内全部引用边的扁平列表（GC mark 边）：对象/字符串/BigInt 均产出。
pub fn async_native_edges(obj: &JsObject) -> Vec<JsValue> {
    let Some(state) = async_state_mut(obj) else {
        return Vec::new();
    };
    let mut edges = Vec::new();
    edges.push(state.callee);
    edges.extend(state.args.iter().copied());
    edges.push(state.result);
    edges.push(state.promise);
    edges.push(state.resolve);
    edges.push(state.reject);
    state.suspended.for_each_value(|v| edges.push(v));
    edges
}

/// 异步上下文状态内所有 session 字符串的扁平列表（GC mark 字符串边）。
pub fn async_native_string_edges(obj: &JsObject) -> Vec<*mut JsString> {
    let Some(state) = async_state_mut(obj) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let push_str = |v: JsValue, out: &mut Vec<*mut JsString>| {
        if v.is_string() {
            out.push(v.as_string_ptr_mut());
        }
    };
    push_str(state.callee, &mut out);
    for &v in &state.args {
        push_str(v, &mut out);
    }
    push_str(state.result, &mut out);
    push_str(state.promise, &mut out);
    push_str(state.resolve, &mut out);
    push_str(state.reject, &mut out);
    state.suspended.for_each_value(|v| {
        if v.is_string() {
            out.push(v.as_string_ptr_mut());
        }
    });
    out
}

/// 异步挂起帧 cell_stack 的 cell 指针扁平列表（GC mark cell 边）。
pub fn async_native_cell_edges(obj: &JsObject) -> Vec<*mut Cell> {
    let Some(state) = async_state_mut(obj) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for cells in &state.suspended.cell_stack {
        for &cell_ptr in cells {
            if !cell_ptr.is_null() {
                out.push(cell_ptr);
            }
        }
    }
    out
}

/// 只读核算异步状态盒字节（不释放），供 GC 账目核算。
pub fn async_native_size(obj: &JsObject) -> u64 {
    if !obj.is_async_obj() {
        return 0;
    }
    let ptr = obj.native_data() as *mut AsyncState;
    if ptr.is_null() {
        return 0;
    }
    unsafe {
        std::mem::size_of::<AsyncState>() as u64
            + (*ptr).suspended.heap_bytes()
            + (*ptr).args.capacity() as u64 * std::mem::size_of::<JsValue>() as u64
    }
}

/// 释放异步状态盒（对象被 GC 回收时），返回释放字节数。
pub fn drop_async_native(obj: &JsObject) -> u64 {
    let bytes = async_native_size(obj);
    if bytes == 0 {
        return 0;
    }
    let ptr = obj.native_data() as *mut AsyncState;
    // SAFETY: ptr 非空（async_native_size 已验证），Box::from_raw 恰好释放一次。
    let state = unsafe { Box::from_raw(ptr) };
    drop(state);
    bytes
}

// ── 异步生成器 GC 支撑：状态快照中的 JsValues 作为异步生成器对象边追踪 ──

#[expect(clippy::mut_from_ref)]
fn async_gen_state_mut(obj: &JsObject) -> Option<&mut AsyncGeneratorState> {
    let ptr = obj.native_data() as *mut AsyncGeneratorState;
    if ptr.is_null() {
        None
    } else {
        // SAFETY: native_data 在 create_async_generator_object 中由 Box::into_raw
        // 分配，生命周期与异步生成器对象一致；GC 路径（mark 边收集）只读状态盒。
        Some(unsafe { &mut *ptr })
    }
}

/// 异步生成器状态内全部引用边的扁平列表（GC mark 边）：请求队列与当前请求的
/// promise/resolve/reject 加状态快照边。
pub fn async_generator_native_edges(obj: &JsObject) -> Vec<JsValue> {
    let Some(state) = async_gen_state_mut(obj) else {
        return Vec::new();
    };
    let mut edges = Vec::new();
    edges.push(state.callee);
    edges.extend(state.args.iter().copied());
    edges.push(state.result);
    for req in state.queue.iter() {
        edges.push(req.promise);
        edges.push(req.resolve);
        edges.push(req.reject);
    }
    if let Some(req) = &state.current {
        edges.push(req.promise);
        edges.push(req.resolve);
        edges.push(req.reject);
    }
    state.suspended.for_each_value(|v| edges.push(v));
    edges
}

/// 异步生成器状态内所有 session 字符串的扁平列表（GC mark 字符串边）。
pub fn async_generator_native_string_edges(obj: &JsObject) -> Vec<*mut JsString> {
    let Some(state) = async_gen_state_mut(obj) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let push_str = |v: JsValue, out: &mut Vec<*mut JsString>| {
        if v.is_string() {
            out.push(v.as_string_ptr_mut());
        }
    };
    push_str(state.callee, &mut out);
    for &v in &state.args {
        push_str(v, &mut out);
    }
    push_str(state.result, &mut out);
    for req in state.queue.iter() {
        push_str(req.promise, &mut out);
        push_str(req.resolve, &mut out);
        push_str(req.reject, &mut out);
    }
    if let Some(req) = &state.current {
        push_str(req.promise, &mut out);
        push_str(req.resolve, &mut out);
        push_str(req.reject, &mut out);
    }
    state.suspended.for_each_value(|v| {
        if v.is_string() {
            out.push(v.as_string_ptr_mut());
        }
    });
    out
}

/// 异步生成器挂起帧 cell_stack 的 cell 指针扁平列表（GC mark cell 边）。
pub fn async_generator_native_cell_edges(obj: &JsObject) -> Vec<*mut Cell> {
    let Some(state) = async_gen_state_mut(obj) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for cells in &state.suspended.cell_stack {
        for &cell_ptr in cells {
            if !cell_ptr.is_null() {
                out.push(cell_ptr);
            }
        }
    }
    out
}

/// 只读核算异步生成器状态盒字节（不释放），供 GC 账目核算。
pub fn async_generator_native_size(obj: &JsObject) -> u64 {
    if !obj.is_async_generator_obj() {
        return 0;
    }
    let ptr = obj.native_data() as *mut AsyncGeneratorState;
    if ptr.is_null() {
        return 0;
    }
    unsafe {
        std::mem::size_of::<AsyncGeneratorState>() as u64
            + (*ptr).suspended.heap_bytes()
            + (*ptr).args.capacity() as u64 * std::mem::size_of::<JsValue>() as u64
    }
}

/// 释放异步生成器状态盒（对象被 GC 回收时），返回释放字节数。
pub fn drop_async_generator_native(obj: &JsObject) -> u64 {
    let bytes = async_generator_native_size(obj);
    if bytes == 0 {
        return 0;
    }
    let ptr = obj.native_data() as *mut AsyncGeneratorState;
    // SAFETY: ptr 非空（async_generator_native_size 已验证），Box::from_raw 恰好释放一次。
    let state = unsafe { Box::from_raw(ptr) };
    drop(state);
    bytes
}

// ── mapped arguments GC 支撑：同步状态盒的 size 核算与 drop 释放 ──
//
// 状态盒存于对象 `native_data`（`Box::into_raw`），无引用边（位图与帧身份均为
// 原始值），仅 size/drop 链消费。

/// 只读核算 mapped arguments 同步状态盒字节（不释放），供 GC 账目核算。
pub fn arguments_native_size(obj: &JsObject) -> u64 {
    if !obj.is_arguments_obj() {
        return 0;
    }
    let ptr = obj.native_data() as *mut ArgumentsMapState;
    if ptr.is_null() {
        return 0;
    }
    // SAFETY: 通过裸指针读取 capacity 字段，不解引用整个 Box（不移动/释放）。
    unsafe { size_of::<ArgumentsMapState>() as u64 + (*ptr).mapped_mask.capacity() as u64 * size_of::<u64>() as u64 }
}

/// 释放 mapped arguments 同步状态盒（对象被 GC 回收时），返回释放字节数。
pub fn drop_arguments_native(obj: &JsObject) -> u64 {
    let bytes = arguments_native_size(obj);
    if bytes == 0 {
        return 0;
    }
    let ptr = obj.native_data() as *mut ArgumentsMapState;
    // SAFETY: ptr 非空（arguments_native_size 已验证），Box::from_raw 恰好释放一次。
    let state = unsafe { Box::from_raw(ptr) };
    drop(state);
    bytes
}

// ── Proxy GC 支撑：状态盒的边、核算与释放 ──
//
// 状态盒本体（`ProxyState`）定义在 `oxide_builtins_core::proxy`（构造器侧分配），
// 本模块只读其布局做 GC 接线；撤销函数（独立 tag）的边函数在
// `oxide_builtins_core::proxy::proxy_revoker_native_edges`。

/// Proxy 状态盒内全部值边（GC mark 边）：target 与 handler。
pub fn proxy_native_edges(obj: &JsObject) -> Vec<JsValue> {
    let Some(state) = proxy_state_ref(obj) else {
        return Vec::new();
    };
    vec![state.target, state.handler]
}

/// 只读核算 Proxy 状态盒字节（不释放），供 GC 账目核算。
pub fn proxy_native_size(obj: &JsObject) -> u64 {
    if !obj.is_proxy_obj() {
        return 0;
    }
    let ptr = obj.native_data() as *mut ProxyState;
    if ptr.is_null() {
        return 0;
    }
    // SAFETY: 非 Proxy 与空指针已早退，ptr 非空且指向存活 Box<ProxyState>，此处只读不释放。
    std::mem::size_of::<ProxyState>() as u64
}

/// 释放 Proxy 状态盒（对象被 GC 回收时），返回释放字节数。
pub fn drop_proxy_native(obj: &JsObject) -> u64 {
    let bytes = proxy_native_size(obj);
    if bytes == 0 {
        return 0;
    }
    let ptr = obj.native_data() as *mut ProxyState;
    // SAFETY: ptr 非空（proxy_native_size 已验证），Box::from_raw 恰好释放一次。
    let state = unsafe { Box::from_raw(ptr) };
    drop(state);
    bytes
}
