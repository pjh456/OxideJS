//! 挂起执行上下文快照：生成器 / 异步函数 / 异步生成器 三份状态结构体共享的执行核心。
//!
//! 挂起时把 VM 的执行核心（regs/pc/bytecode/各栈段/在途异常与完成）整体搬入，
//! 恢复时搬回；GC 侧对快照的根收集统一走 for_each_value。
//! 约定：本结构是"值"的容器，不含调度标志（generator_dispatch/async_*_dispatch/
//! async_context 等仍由各恢复包装函数管理，避免跨状态机污染）。
//! VM 耦合的快照/恢复（save_from / restore_into）在 oxide_async 的 suspended 模块。

use std::sync::Arc;

use oxide_bytecode::opcode;
use oxide_types::object::Cell;
use oxide_types::value::JsValue;

use crate::async_pend::{DisposeResumeKind, PendingAsyncDispose, PendingAsyncEscape};
use crate::frames::{CallFrame, Completion, ForInIter, ForOfEntry, TryHandler};

/// 挂起执行上下文快照（三份状态结构体共享的执行核心）。
pub struct SuspendedFrame {
    pub regs: Box<[JsValue; 256]>,
    pub pc: usize,
    pub bytecode: Arc<[opcode::Instr]>,
    /// 模块 flat_id（callee 表代际平表中的下标；恢复时按 callee 记录的代际
    /// 解析平表并重激活 immutables）。
    pub sub_idx: u32,
    pub active_reg_limit: u8,
    pub root_reg_limit: u8,
    /// 挂起帧（push_bytecode_frame 压入，快照时弹出存此）。
    pub frame: Option<CallFrame>,
    pub spill_stack: Vec<JsValue>,
    pub save_stack: Vec<JsValue>,
    pub cell_stack: Vec<Vec<*mut Cell>>,
    pub try_stack: Vec<TryHandler>,
    pub for_in_iters: Vec<*mut ForInIter>,
    pub for_of_iters: Vec<ForOfEntry>,
    /// `yield*` 委托中的内层迭代器；异步函数恒为 None。
    pub delegated_iterator: Option<JsValue>,
    pub saved_bytecode_stack: Vec<Arc<[opcode::Instr]>>,
    pub saved_immutables_stack: Vec<*const [JsValue]>,
    pub exception_value: Option<JsValue>,
    pub pending_exception: Option<JsValue>,
    pub pending_error_kind: Option<&'static str>,
    pub pending_completion: Option<Completion>,
    /// 逃出 for-await-of 的异步关闭在途状态（随挂起快照跨微任务存活）。
    pub pending_async_escape: Option<PendingAsyncEscape>,
    /// `await using` 资源释放的异步挂起在途状态（随挂起快照跨微任务存活）。
    pub pending_async_dispose: Option<PendingAsyncDispose>,
}

impl SuspendedFrame {
    /// 全空帧（New 阶段构造状态盒时用）。
    pub fn new_empty() -> Self {
        SuspendedFrame {
            regs: Box::new([JsValue::undefined(); 256]),
            pc: 0,
            bytecode: Arc::default(),
            sub_idx: 0,
            active_reg_limit: 0,
            root_reg_limit: 0,
            frame: None,
            spill_stack: Vec::new(),
            save_stack: Vec::new(),
            cell_stack: Vec::new(),
            try_stack: Vec::new(),
            for_in_iters: Vec::new(),
            for_of_iters: Vec::new(),
            delegated_iterator: None,
            saved_bytecode_stack: Vec::new(),
            saved_immutables_stack: Vec::new(),
            exception_value: None,
            pending_exception: None,
            pending_error_kind: None,
            pending_completion: None,
            pending_async_escape: None,
            pending_async_dispose: None,
        }
    }

    /// GC 根遍历：产出全部 JsValue（对象与字符串都产出），含 cell/for_in 解引用。
    pub fn for_each_value(&self, mut f: impl FnMut(JsValue)) {
        for v in self.regs.iter() {
            f(*v);
        }
        if let Some(frame) = &self.frame {
            f(frame.saved_this);
            f(frame.saved_new_target);
            f(frame.callee);
            f(frame.arguments_obj);
            if frame.has_constructed_this {
                f(frame.constructed_this);
            }
        }
        for v in &self.spill_stack {
            f(*v);
        }
        for v in &self.save_stack {
            f(*v);
        }
        for cells in &self.cell_stack {
            for &p in cells {
                if p.is_null() {
                    continue;
                }
                // SAFETY: cell 经 alloc_cell 独立堆分配，本 session 内指针有效。
                f(unsafe { &*p }.value);
            }
        }
        for entry in &self.for_of_iters {
            f(entry.iterator);
            f(entry.last_result);
            f(entry.fast_value);
            f(entry.fast_inner);
        }
        if let Some(it) = self.delegated_iterator {
            f(it);
        }
        if let Some(v) = self.exception_value {
            f(v);
        }
        if let Some(v) = self.pending_exception {
            f(v);
        }
        if let Some(Completion::Return { value, .. }) = self.pending_completion {
            f(value);
        }
        if let Some(pend) = &self.pending_async_escape {
            f(pend.close_promise);
            if let Completion::Return { value, .. } = pend.completion {
                f(value);
            }
            for &v in &pend.remaining {
                f(v);
            }
        }
        if let Some(pend) = &self.pending_async_dispose {
            f(pend.dispose_promise);
            if let Some(v) = pend.completion {
                f(v);
            }
            if let DisposeResumeKind::Escape(Completion::Return { value, .. }) = pend.kind {
                f(value);
            }
        }
        for iter in &self.for_in_iters {
            if iter.is_null() {
                continue;
            }
            // SAFETY: for_in_iters 存放堆上迭代器体，状态盒独占持有。
            for (v, _si) in unsafe { (*(*iter)).keys.iter() } {
                f(*v);
            }
        }
    }

    /// 堆字节数（drop 记账用：bytecode + spill/save/for_of 容量）。
    pub fn heap_bytes(&self) -> u64 {
        self.bytecode.len() as u64 * std::mem::size_of::<opcode::Instr>() as u64
            + self.spill_stack.capacity() as u64 * std::mem::size_of::<JsValue>() as u64
            + self.save_stack.capacity() as u64 * std::mem::size_of::<JsValue>() as u64
            + self.for_of_iters.capacity() as u64 * std::mem::size_of::<ForOfEntry>() as u64
    }
}

impl Drop for SuspendedFrame {
    /// 释放状态盒持有的 for-in 迭代器体：体是堆上 `Box`，每个状态盒独占
    /// 持有自身体，随状态盒释放逐条释放（null 跳过）。restore 已把向量
    /// 移出时字段为空，Drop 不再触碰，无双放。
    fn drop(&mut self) {
        for iter in self.for_in_iters.drain(..) {
            if iter.is_null() {
                continue;
            }
            // SAFETY: 指针是堆上迭代器体，状态盒独占持有，释放恰好一次。
            unsafe {
                drop(Box::from_raw(iter));
            }
        }
    }
}
