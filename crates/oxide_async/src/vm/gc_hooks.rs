//! GC 根遍历与执行期收集钩子：根统一枚举、执行期两档
//! 收集入口（安全点门控）与 session GC 账目统计访问器。

use std::sync::Arc;

use oxide_heap::{GcDriver, GcState};
use oxide_types::object::{Cell, JsObject};
use oxide_types::value::JsValue;

use super::frames::Completion;
use super::Vm;
use crate::session_gc::{RootGroup, SessionGc};

impl Vm {
    /// GC 根收集的统一遍历（对象与字符串都产出）。
    /// 覆盖执行核心的全部 JsValue 持有点：regs/帧/各栈段/cell/在途异常与完成/
    /// 挂起信号/迭代器/微任务/global/Worker 对象注册表。
    ///
    /// 闭包接收根组来源（`RootGroup`）与根值：组是枚举顺序中的 30 根组之一，
    /// 调用方按组计数（如 `SessionGc` 的逐组计数）。
    pub fn for_each_value(&self, mut f: impl FnMut(RootGroup, JsValue)) {
        for value in &self.regs {
            f(RootGroup::Regs, *value);
        }
        // 模块级装载缓存的常量池含 BigInt（条目自持存储，不在 session_bigint_ptrs
        // 内）：未入根则逐组计数失真（BigInt 不在串表内、sweep 不触达，无悬垂）。
        // perm 字符串无害（不在 session 集合中）。
        for entry in self.module_cache.values() {
            for &value in entry.immutables.iter() {
                f(RootGroup::Immutables, value);
            }
        }
        for frame in &self.frames {
            f(RootGroup::Frames, frame.saved_this);
            f(RootGroup::Frames, frame.saved_new_target);
            f(RootGroup::Frames, frame.callee);
            f(RootGroup::Frames, frame.arguments_obj);
            f(
                RootGroup::Frames,
                if frame.has_constructed_this {
                    frame.constructed_this
                } else {
                    JsValue::undefined()
                },
            );
        }
        for &v in &self.save_stack {
            f(RootGroup::SaveStack, v);
        }
        // spill 栈是 session GC 根（漏根 → 溢出值被回收 → use-after-free）。
        for &v in &self.spill_stack {
            f(RootGroup::SpillStack, v);
        }
        // 释放栈持 using 声明的资源值：漏根 → sweep 释放 → 释放点解引用悬垂。
        for (v, _) in &self.dispose_stack {
            f(RootGroup::DisposeStack, *v);
        }
        for cell_vec in &self.cell_stack {
            for &cell_ptr in cell_vec {
                if cell_ptr.is_null() {
                    continue;
                }
                // SAFETY: cell 经 alloc_cell 独立堆分配，本 session 内指针有效。
                f(RootGroup::CellStack, unsafe { &*cell_ptr }.value);
            }
        }
        f(RootGroup::ExceptionValue, self.exception_value.unwrap_or(JsValue::undefined()));
        f(RootGroup::PendingException, self.pending_exception.unwrap_or(JsValue::undefined()));
        f(RootGroup::LastUncaught, self.last_uncaught_value.unwrap_or(JsValue::undefined()));
        f(
            RootGroup::PendingLengthException,
            self.pending_length_exception.unwrap_or(JsValue::undefined()),
        );
        // 悬挂的 return 完成持有返回值，是 GC 根。
        if let Some(Completion::Return { value, .. }) = self.pending_completion {
            f(RootGroup::PendingCompletion, value);
        }
        f(RootGroup::GeneratorSuspended, self.generator_suspended.unwrap_or(JsValue::undefined()));
        f(RootGroup::DelegatedIterator, self.delegated_iterator.unwrap_or(JsValue::undefined()));
        f(RootGroup::AsyncContext, self.async_context.unwrap_or(JsValue::undefined()));
        f(RootGroup::AsyncGenContext, self.async_gen_context.unwrap_or(JsValue::undefined()));
        // 在途异步逃出的 promise/完成值/剩余迭代器都是 GC 根。
        if let Some(pend) = &self.pending_async_escape {
            f(RootGroup::PendingAsyncEscape, pend.close_promise);
            if let Completion::Return { value, .. } = pend.completion {
                f(RootGroup::PendingAsyncEscape, value);
            }
            for &v in &pend.remaining {
                f(RootGroup::PendingAsyncEscape, v);
            }
        }
        // 在途异步释放的 promise/合并错误/完成值都是 GC 根。
        if let Some(pend) = &self.pending_async_dispose {
            f(RootGroup::PendingAsyncDispose, pend.dispose_promise);
            if let Some(v) = pend.completion {
                f(RootGroup::PendingAsyncDispose, v);
            }
            if let super::DisposeResumeKind::Escape(Completion::Return { value, .. }) = pend.kind {
                f(RootGroup::PendingAsyncDispose, value);
            }
        }
        f(RootGroup::InlineCallee, self.inline_callee.unwrap_or(JsValue::undefined()));
        // 标签模板对象缓存：命中的模板对象是 GC 根（未根 → sweep 搬移/回收悬垂）。
        for &cached in self.template_objects.values() {
            f(RootGroup::TemplateObjects, cached);
        }
        // f64→string 缓存槽值是 session 串，是 GC 根（漏根 → 串清扫释放 → 命中悬垂）。
        for &v in &self.number_to_string_cache_vals {
            if v.is_string() {
                f(RootGroup::NumberToStringCache, v);
            }
        }
        for &entry in &self.iters.for_of_iters {
            f(RootGroup::ForOfIters, entry.iterator);
            f(RootGroup::ForOfIters, entry.last_result);
            f(RootGroup::ForOfIters, entry.fast_value);
            f(RootGroup::ForOfIters, entry.fast_inner);
        }
        // 微任务队列中的处理器/能力/值都是 GC 根。
        for job in &self.job_queue {
            oxide_types::promise::for_each_job_value(job, RootGroup::JobQueue, &mut f);
        }
        // Atomics waiter 表登记的 promise 是 GC 根（run 内跨调用存活）。
        #[cfg(feature = "host")]
        if let Some(slot) = self.host_atomics {
            (slot.mark_waiters)(self, &mut |v| f(RootGroup::AtomicsWaiters, v));
        } else {
            self.host_waiters
                .mark(Arc::as_ptr(&self.kernel_core) as usize, self.realm_id(), |v| {
                    f(RootGroup::AtomicsWaiters, v)
                });
        }
        for iter in &self.iters.for_in_iters {
            if iter.is_null() {
                continue;
            }
            // SAFETY: for_in_iters 存放堆上迭代器体，VM 表独占持有。
            unsafe {
                for (v, _si) in (*(*iter)).keys.iter() {
                    f(RootGroup::ForInIters, *v);
                }
            }
        }
        f(
            RootGroup::Global,
            JsValue::from_js_object(self.realm.session.borrow().global_object().as_ptr() as *mut JsObject),
        );
        // 全局词法环境镜子是 GC 根：顶层 let/const/class 绑定值与隐藏 const 集
        // 只挂在镜面上，漏根会让 sweep 释放后留下悬垂引用。
        f(
            RootGroup::Global,
            JsValue::from_js_object(self.realm.session.borrow().global_lexical().as_ptr() as *mut JsObject),
        );
        // Worker 对象注册表：Worker 对象是 GC 根（注册表保活至 terminate /
        // full_reset 清表），漏根 → sweep 释放 → 事件循环反查悬垂。
        #[cfg(feature = "host")]
        for &worker_obj in self.worker_objects.values() {
            f(RootGroup::WorkerObjects, worker_obj);
        }
        // ShadowRealm 实例注册表：实例对象是 GC 根（注册表保活至 full_reset
        // 清表），漏根 → sweep 释放 → brand 校验解引用悬垂。
        for (instance_obj, _) in self.shadow_realm_objects.values() {
            f(RootGroup::ShadowRealmObjects, *instance_obj);
        }
        // EventTarget 监听器注册表：监听器回调是 GC 根（存活目标的回调随目标存活，
        // 漏根 → 回调被 sweep 释放 → 派发解引用悬垂）。弱键剪枝见 sweep；此处
        // 无条件标活全部回调（死目标的回调多活一轮收集，非泄漏，sweep 已剪其条目）。
        #[cfg(feature = "host")]
        if let Some(slot) = self.host_events {
            (slot.mark_callbacks)(self, &mut |v| f(RootGroup::EventTargets, v));
        } else {
            self.host_listeners.mark(|v| f(RootGroup::EventTargets, v));
        }
        // per-module 求值状态表持命名空间对象与 capability promise：漏根 →
        // session GC 回收 → 后续读点（缓存命名空间取回 / 再查）解引用悬垂。
        for state in self.module_eval_states.values() {
            f(RootGroup::ModuleEvalStates, state.namespace);
        }
        for record in self.module_registry.values() {
            f(RootGroup::ModuleEvalStates, record.namespace);
            if let Some(error) = record.error {
                f(RootGroup::ModuleEvalStates, error);
            }
            // import.meta 元数据对象随记录存活：漏根 → sweep 回收后二次读取悬垂。
            if let Some(meta) = record.import_meta {
                f(RootGroup::ModuleEvalStates, meta);
            }
            // 来源模块 ModuleSource 缓存对象随记录存活：漏根 → sweep 回收后哨兵读点悬垂。
            if let Some(src) = record.source_object {
                f(RootGroup::ModuleEvalStates, src);
            }
        }
        // WrappedFunction 保活表（影子 realm 侧）：原函数是 GC 根，漏根 →
        // 影子 GC 回收 → WrappedFunction 持悬垂引用。
        for &value in &self.shadow_keepalive {
            f(RootGroup::ShadowKeepalive, value);
        }
        // WrappedFunction 状态表（主 realm 侧）：键（WrappedFunction 对象）是 GC 根，
        // 漏根 → sweep 释放 → 调用点反查悬垂。
        for &wrapped_ptr in self.wrapped_function_state.keys() {
            if wrapped_ptr.is_null() {
                continue;
            }
            f(RootGroup::WrappedFunctionState, JsValue::from_js_object(wrapped_ptr));
        }
    }

    /// GC 根统一枚举入口：遍历的字段清单与 `for_each_value` 相同。
    pub fn for_each_root(&self, f: impl FnMut(RootGroup, JsValue)) {
        self.for_each_value(f);
    }

    /// 执行一次 session GC（是否真正回收由 `SessionGc` 的水位门控决定）。
    ///
    /// `session_gc` 经 `mem::take` 借出后再放回：收集需要 `&mut Vm`，而
    /// `SessionGc` 是 `Vm` 的内部字段，借出以避开借用冲突。
    pub fn maybe_collect_session_gc(&mut self) {
        let mut session_gc = std::mem::take(&mut self.realm.gc.borrow_mut().session_gc);
        session_gc.maybe_collect(self);
        self.realm.gc.borrow_mut().session_gc = session_gc;
    }

    /// 执行期字符串阈值回收：仅回收 session 字符串（跳过对象搬移）。热路径只在
    /// 超阈值后进入，`mem::take` 不承担每次分配的开销。
    pub fn maybe_collect_session_strings(&mut self) {
        let mut session_gc = std::mem::take(&mut self.realm.gc.borrow_mut().session_gc);
        session_gc.maybe_collect_strings_only(self);
        self.realm.gc.borrow_mut().session_gc = session_gc;
    }

    /// 执行期原地 sweep 收集的 dispatch 安全点入口：仅在循环顶
    /// （`native_call_depth == 0`，无 builtin 局部裸指针、dispatch 未重入）
    /// 由触发块在水位命中后调用，无门控直接收集。
    ///
    /// # 边界与前提
    /// - for-in 迭代器体是堆上 Box：活跃形经 VM 表、挂起形经状态盒边进入
    ///   根收集，键引用被 mark 标活，原地清扫不搬移对象、不误释放，
    ///   无需拦截；
    /// - 无对象可回收时仍跑一轮（mark + 原地清扫），水位同点抬高，
    ///   触发间距由包络增量控制。
    pub fn maybe_collect_in_run(&mut self) {
        let mut session_gc = std::mem::take(&mut self.realm.gc.borrow_mut().session_gc);
        session_gc.collect_in_run(self);
        self.realm.gc.borrow_mut().session_gc = session_gc;
    }

    /// 只读访问 session GC 的统计（回收次数、存活/死亡对象数、释放字节等）。
    ///
    /// 返回 `Ref` 守卫（`session_gc` 入 `RefCell` 后无法再给稳定 `&`）：
    /// 调用方在单表达式内消费，不跨 `borrow_mut` 长存。
    pub fn session_gc_stats(&self) -> std::cell::Ref<'_, SessionGc> {
        std::cell::Ref::map(self.realm.gc.borrow(), |gc| &gc.session_gc)
    }

    /// 当前 session arena 中存活（已晋升）的对象数量。
    pub fn session_object_count(&self) -> usize {
        self.realm.gc.borrow().session_object_ptrs.len()
    }

    /// session 当前分配的字节数（对象 + 存活字符串）。
    pub fn session_bytes_allocated(&self) -> usize {
        self.realm.gc.borrow().session_bytes_allocated
    }

    /// 执行期 session 堆账目的峰值高水位（顶层指令边界采样，全量重置清零）。
    pub fn session_bytes_peak(&self) -> usize {
        self.realm.gc.borrow().session_bytes_peak
    }

    /// 本 run 累计分配字节的高水位：`run_alloc_bytes` 的顶层指令边界
    /// 采样上界，run 边界（reset/full_reset）重起算。留存内存观测锚。
    pub fn run_alloc_peak(&self) -> usize {
        self.realm.gc.borrow().run_alloc_peak
    }

    /// 本 run 累计分配字节：session 手工堆账目（session 对象及其属性向量 +
    /// session 串）+ BigInt 表长 × `size_of::<BigInt>` + cell 表长 ×
    /// `size_of::<Cell>`。三分量两两不相交（BigInt 与 cell 不在手工账目内），
    /// O(1) 读，供单 run 分配上限判定。收集释放后读数回落存活集量级；
    /// 轻量 reset 保留账目与表（仅复位峰值与水位），full_reset 清零重起算。
    ///
    /// 注意：BigInt 表长分量不含模块级装载缓存的常量 BigInt（条目自持存储，
    /// 一次性装载成本、非 run 内分配），单 run 分配上限语义为此略放宽，可接受。
    ///
    /// 注意：手工堆账目只在对象分配/字符串分配/GC 回收点更新，执行期对象
    /// 属性区（元素/属性向量扩容）增长对其不可见——上限判定须配合
    /// [`Self::run_alloc_bytes_full`] 的深采样层。
    pub fn run_alloc_bytes(&self) -> usize {
        crate::heap::Heap::run_alloc_bytes(self)
    }

    /// 本 run 累计分配字节（O(1) 读）。
    ///
    /// 公开包装，供 profiling 统一出口跨 crate 读取：与 `run_alloc_bytes` 同一读
    /// 口径，零行为变化。
    pub fn run_alloc_bytes_total(&self) -> usize {
        self.run_alloc_bytes()
    }

    /// 本 run 累计分配字节的全量重算版：各分量按当前值各计一次、互不相交——
    /// 存活对象头加堆数据（属性/元素/meta 向量容量、upvalue 列表容量、native
    /// 状态盒）+ 存活串（头加 payload）+ BigInt 表长 × 尺寸 + cell 表长 ×
    /// 尺寸。重算即属性区扩容等账目盲区的兜底，读数为当前真实总量，零增长时
    /// 与 [`Self::run_alloc_bytes`] 的轻层公式逐位相等。BigInt 表长分量同
    /// 轻层口径：不含模块级装载缓存的常量 BigInt（条目自持存储）。
    pub fn run_alloc_bytes_full(&self) -> u64 {
        crate::heap::Heap::run_alloc_bytes_full(self)
    }

    /// 无条件执行一次完整 session GC（mark + 对象原地清扫 + 串/BigInt 清扫）。
    ///
    /// # 副作用
    /// - 存活对象地址不变、根与原生盒免改写；
    ///   `session_bytes_allocated` 重置为清扫后的存活字节。
    ///
    /// # 注意事项
    /// - 须在执行外的安全点调用（无在途 builtin 局部裸指针、dispatch 未重入）；
    ///   执行期触发仍走水位路径，本入口供事后观测（如基准测 workload 后留存堆）。
    pub fn collect_session_gc(&mut self) {
        let mut session_gc = std::mem::take(&mut self.realm.gc.borrow_mut().session_gc);
        session_gc.collect(self);
        self.realm.gc.borrow_mut().session_gc = session_gc;
    }

    /// 当前 epoch 中已分配并跟踪的对象数量。对象分配统一入口 Box 化后
    /// 全部对象入 session 表，epoch 表退役，恒返 0（采集点保留，恒零口径）。
    pub fn epoch_object_count(&self) -> usize {
        0
    }

    /// inline cache 命中率（0.0~1.0），用于观测 IC 预热效果。
    pub fn ic_hit_rate(&self) -> f64 {
        self.profiling.ic_hit_rate()
    }

    /// 累计执行的指令数（profiling）。
    pub fn instruction_count(&self) -> u64 {
        self.profiling.instruction_count
    }

    /// 全局 symbol 注册表中已注册的 key 数量。
    pub fn symbol_registry_len(&self) -> usize {
        self.realm.symbols.borrow().registry_len()
    }

    /// inline cache 命中次数。
    pub fn ic_hit_count(&self) -> u64 {
        self.profiling.ic_hits.get()
    }

    /// inline cache 未命中次数。
    pub fn ic_miss_count(&self) -> u64 {
        self.profiling.ic_misses.get()
    }
}

impl GcDriver for Vm {
    fn gc(&self) -> &std::cell::RefCell<GcState> {
        &self.realm.gc
    }

    fn cell_stack(&self) -> &[Vec<*mut Cell>] {
        &self.cell_stack
    }

    fn for_each_root(&self, f: impl FnMut(RootGroup, JsValue)) {
        self.for_each_value(f);
    }

    fn is_session_ptr(&self, obj_ptr: *mut JsObject) -> bool {
        Vm::is_session_ptr(self, obj_ptr)
    }

    fn prune_listeners(&mut self) {
        #[cfg(feature = "host")]
        {
            if let Some(slot) = self.host_events {
                (slot.prune_targets)(self);
                return;
            }
            self.host_listeners.prune();
        }
    }

    fn gc_threshold(&self) -> usize {
        self.kernel_core().config().session_gc_threshold
    }
}
