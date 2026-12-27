//! `Vm` 的状态子结构分组。
//!
//! `Vm` 以字段持有这些子结构（`realm` 内的 `gc`、`symbols`、`iters`、`profiling`），
//! 使各子系统维护者只需改动一个结构而非庞大的 `Vm` 主结构。约定：
//! Symbol/Iter/Profiling 为完整子模块（逻辑自包含）；`GcState` 仅做字段分类——
//! GC 的 mark/sweep 需扫描跨全部子结构的根（regs、frames、迭代器等），
//! 驻留 `SessionGc`，由安全点经 `&mut Vm` 驱动；分配与释放入口归
//! `crate::heap::Heap`。
//!
//! 本文件只定义字段；方法随 `Vm` 存放。

use std::cell::Cell;
use std::collections::HashMap;

use crate::vm::ForInIter;
use oxide_builtins_iterators::iterator::BuiltinIterKind;
use oxide_types::private_key::WELL_KNOWN_SYMBOL_COUNT;
use oxide_types::value::JsValue;

pub use oxide_heap::frames::ForOfEntry;
pub use oxide_heap::gc_state::GcState;

/// 每 realm 一份的 Symbol intern 状态。
///
/// 符号下标是 realm 内局部下标：`0..WELL_KNOWN_SYMBOL_COUNT` 保留给
/// well-known symbol（描述取内建名表），用户 `Symbol()`/`Symbol.for()` 的
/// 局部下标自此区间之后递增，`symbol_descriptions` 只存用户符号描述。
/// 局部下标由描述槽数自然递增，每 realm 独立计数。
pub struct SymbolState {
    pub symbol_descriptions: Vec<Option<String>>,
    pub symbol_registry: HashMap<String, u32>,
}

impl SymbolState {
    pub fn reset(&mut self) {
        self.symbol_descriptions.clear();
        self.symbol_registry.clear();
    }

    pub fn intern(&mut self, description: Option<String>) -> u32 {
        // 用户符号局部下标顺延到 well-known 保留区间之后，与 well-known 下标空间不重叠。
        let idx = WELL_KNOWN_SYMBOL_COUNT + self.symbol_descriptions.len() as u32;
        self.symbol_descriptions.push(description);
        idx
    }

    pub fn register_global(&mut self, key: String, id: u32) {
        self.symbol_registry.insert(key, id);
    }

    pub fn lookup_global(&self, key: &str) -> Option<u32> {
        self.symbol_registry.get(key).copied()
    }

    pub fn description(&self, id: u32) -> Option<&str> {
        // well-known 下标区间取内建名表，用户区间按偏移查描述槽。
        if id < WELL_KNOWN_SYMBOL_COUNT {
            return oxide_runtime_api::well_known_symbol_name(id);
        }
        self.symbol_descriptions
            .get((id - WELL_KNOWN_SYMBOL_COUNT) as usize)
            .and_then(|s| s.as_deref())
    }

    pub fn key_for_id(&self, id: u32) -> Option<String> {
        self.symbol_registry.iter().find(|(_, &v)| v == id).map(|(k, _)| k.clone())
    }

    pub fn registry_len(&self) -> usize {
        self.symbol_registry.len()
    }
}

/// for-in / for-of 的活跃迭代器状态。
pub struct IterState {
    pub for_in_iters: Vec<*mut ForInIter>,
    pub for_of_iters: Vec<ForOfEntry>,
}

impl IterState {
    pub fn reset(&mut self) {
        for iter in self.for_in_iters.drain(..) {
            if iter.is_null() {
                continue;
            }
            // SAFETY: 指针是堆上迭代器体，表独占持有，清表释放恰好一次。
            unsafe {
                drop(Box::from_raw(iter));
            }
        }
        self.for_of_iters.clear();
    }

    pub fn push_for_in(&mut self, iter: *mut ForInIter) {
        self.for_in_iters.push(iter);
    }

    pub fn pop_for_in(&mut self) {
        if let Some(iter) = self.for_in_iters.pop() {
            if iter.is_null() {
                return;
            }
            // SAFETY: 指针是堆上迭代器体，表独占持有，出表释放恰好一次。
            unsafe {
                drop(Box::from_raw(iter));
            }
        }
    }

    pub fn last_for_in(&self) -> *mut ForInIter {
        self.for_in_iters.last().copied().unwrap_or(std::ptr::null_mut())
    }

    /// 压入新迭代器条目：`last_result` 初始为 undefined（尚未执行任何 next()）。
    /// `is_async` 标记 for-await-of 的异步迭代器（异步逃出关闭走独立机制）；
    /// `fast` 为内置包装器种类（None = 慢路径），`fast_inner` 为快路径 inner 快照
    /// （慢路径传 undefined，游标恒 0）。
    pub fn push_for_of(
        &mut self, iterator: JsValue, is_async: bool, fast: Option<BuiltinIterKind>, fast_inner: JsValue,
    ) {
        self.for_of_iters.push(ForOfEntry {
            iterator,
            last_result: JsValue::undefined(),
            is_async,
            fast,
            fast_value: JsValue::undefined(),
            fast_inner,
            fast_cursor: 0,
        });
    }

    pub fn last_for_of(&self) -> Option<JsValue> {
        self.for_of_iters.last().map(|e| e.iterator)
    }

    pub fn pop_for_of(&mut self) -> Option<ForOfEntry> {
        self.for_of_iters.pop()
    }

    /// 栈顶条目最近一次 DONE 结果；栈空时返回 undefined（防御）。
    pub fn last_result(&self) -> JsValue {
        self.for_of_iters.last().map(|e| e.last_result).unwrap_or(JsValue::undefined())
    }

    /// 写入栈顶条目的 DONE 结果（本迭代器自身的结果，不跨迭代器覆盖）。
    pub fn set_last_result(&mut self, val: JsValue) {
        if let Some(entry) = self.for_of_iters.last_mut() {
            entry.last_result = val;
        }
    }
}

/// 指令周期采样状态：采样周期（2 的幂）与样本记录表。
///
/// 开启时 dispatch 主循环每 `period` 条指令记一条样本（flat_id、pc、opcode、
/// frames 深度、表代际），run 末按 (flat_id, 表代际) 聚合并输出 top-K 直方图
/// （stderr）。关闭（`period == 0`）时热路径仅一次可预测分支，零写零分配。
pub struct SampleState {
    /// 采样周期（2 的幂，0 = 关闭）。
    pub period: u64,
    /// 直方图 top-K 大小（默认 10）。
    pub top_k: usize,
    /// 样本记录：(flat_id, pc, opcode, frames 深度, 表代际)，run 边界清空。
    pub records: Vec<(u32, u32, u8, u32, u32)>,
}

impl SampleState {
    /// 清空样本记录（run 边界）。只清记录：period 与 top_k 是调用方
    /// 设置的配置，不随 run 边界重置。
    pub fn clear_records(&mut self) {
        self.records.clear();
    }
}

/// inline cache 命中/未命中计数与指令计数。
pub struct ProfilingState {
    pub ic_hits: Cell<u64>,
    pub ic_misses: Cell<u64>,
    pub instruction_count: u64,
}

impl ProfilingState {
    pub fn record_ic_hit(&self) {
        self.ic_hits.set(self.ic_hits.get() + 1);
    }

    pub fn record_ic_miss(&self) {
        self.ic_misses.set(self.ic_misses.get() + 1);
    }

    pub fn set_instruction_count(&mut self, count: u64) {
        self.instruction_count = count;
    }

    pub fn ic_hit_rate(&self) -> f64 {
        let total = self.ic_hits.get() + self.ic_misses.get();
        if total == 0 {
            0.0
        } else {
            self.ic_hits.get() as f64 / total as f64
        }
    }
}
