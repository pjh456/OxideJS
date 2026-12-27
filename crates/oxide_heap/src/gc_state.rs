//! session 堆与 GC 簿记状态。

use std::cell::RefCell;
use std::collections::HashMap;

use oxide_types::object::{Cell as UpvalueCell, JsObject, JsString};

use crate::session_gc::SessionGc;

/// session 堆与 GC 簿记。
///
/// 仅做字段分类。分配、账目与释放收编进 [`crate::heap::Heap`]（`Vm` 实现
/// 委托 `SessionGc` 与 `Realm`）；mark/sweep 驻留 `SessionGc`：GC 需扫描
/// 所有子结构的根（regs、frames、for_in_iters、for_of_iters、
/// exception_value 等），无法限制在 GcState 内。
pub struct GcState {
    pub session_gc: SessionGc,
    pub session_object_ptrs: Vec<*mut JsObject>,
    pub session_string_ptrs: Vec<*mut JsString>,
    /// BigInt 堆 box 追踪表。`RefCell` 使 `&self` 的分配入口（常量池
    /// `convert_immutables`）也能登记新 box。BigInt 参与 mark/sweep 回收
    /// （死 BigInt 随收集释放，存活字节由 `run_alloc_bytes` 公式按表长
    /// 单列），full_reset 为收尾兜底（表已空时 no-op）。
    pub session_bigint_ptrs: RefCell<Vec<*mut num_bigint::BigInt>>,
    /// upvalue cell（`Box<Cell>`）追踪表。`RefCell` 使 `&self` 的分配入口也能
    /// 登记新 box。cell 独立堆分配、地址稳定，不参与对象搬移（原地 sweep
    /// 不触碰 cell，也不重写 `cell.value`）；参与 mark-sweep 回收（死 cell
    /// 随收集释放），full_reset 为收尾兜底（表已空时 no-op）。
    pub session_cell_ptrs: RefCell<Vec<*mut UpvalueCell>>,
    pub session_bytes_allocated: usize,
    /// 执行期 session 堆账目的峰值高水位（`session_bytes_allocated` 的采样上界），
    /// 顶层指令边界采样，全量重置清零。留存内存观测用。
    pub session_bytes_peak: usize,
    /// 单 run 分配包络（`run_alloc_bytes`）的高水位：顶层指令边界采样，
    /// run 边界（reset/full_reset）重起算。留存内存观测锚（churn 峰值主锚）。
    pub run_alloc_peak: usize,
    /// 执行期字符串 GC 的触发水位：本次收集后的存活字节 + 阈值增量。
    /// 仅当账目超过水位才在指令边界触发回收——活串超阈值时不会每指令重复
    /// 触发无死串可回收的白跑，且保证触发点恒在无 builtin 局部活值的边界。
    pub string_gc_watermark: usize,
    /// 缓存的 GC 阈值（从 config 读一次），热路径只做 usize 比较，免 Arc 解引用。
    pub gc_threshold_cached: usize,
    /// 执行期原地 sweep 收集的触发水位：本次收集后的分配包络 + 阈值增量。
    /// 仅当 `run_alloc_bytes` 超过水位才在指令边界触发——存活包络超阈值时
    /// 不每指令重复触发无死对象可回收的白跑。
    pub gc_watermark: usize,
    /// 宿主强制收集旗标（`$262.gc()`）：native 重入中置位，由下一个顶层
    /// 指令边界（完整收集的唯一安全点：无在途 builtin 局部裸指针）消费。
    pub pending_forced_collect: bool,
    /// GC 压力模式开关（构造时读环境变量 `OXIDE_GC_PRESSURE`，存在即开）：
    /// 开启后每个顶层指令边界做一次完整收集，与强制收集共用同一安全点入口，
    /// 同时跳过两个水位触发的档（完整收集已涵盖其全部工作）。
    pub gc_pressure_mode: bool,
    /// BroadcastChannel per-realm 弱引用注册表：通道名 → 通道对象裸指针列表
    /// （弱引用，不保活）。构造器分配后登记、close 注销、GC sweep 按 mark 位
    /// 剪枝、full_reset 随 session 对象一并清表。
    pub broadcast_channels: HashMap<String, Vec<*mut JsObject>>,
}
