//! 调用帧与完成值类型：帧续行方式、压帧实参来源、调用帧、for-in 迭代游标、
//! try/catch/finally 处理记录、for-of 迭代器栈条目，以及 break/continue/return
//! 完成值（含访问器）。

use oxide_builtins_iterators::iterator::BuiltinIterKind;
use oxide_types::object::Cell;
use oxide_types::value::JsValue;

/// 调用帧被挂起后，恢复时需要继续的执行方式。
///
/// `AccessorGet` 表示 accessor getter 返回后需把结果写回 `target_reg`；
/// `AccessorSet` 表示 setter 调用完成；`None` 为普通调用返回。
#[derive(Debug, Clone, Copy)]
pub enum FrameContinuation {
    None,
    AccessorGet { target_reg: u8 },
    AccessorSet,
}

/// 压帧实参来源：已物化切片或寄存器连续区间。
///
/// `RegRange` 直接引用调用方寄存器文件（CALL/NEW/SUPER_CALL 的实参在寄存器中
/// 天然连续排列），免去临时堆 `Vec<JsValue>` 物化，每次调用省 1 次分配/释放。
#[derive(Clone, Copy)]
pub enum FrameArgs<'a> {
    /// 已物化实参：spread 展开、TailCall、accessor 与初始执行路径。
    Slice(&'a [JsValue]),
    /// 寄存器连续区间 `regs[first .. first+count)`。
    RegRange { first: u8, count: usize },
}

impl FrameArgs<'_> {
    /// 实参总数。
    pub fn len(&self) -> usize {
        match self {
            FrameArgs::Slice(s) => s.len(),
            FrameArgs::RegRange { count, .. } => *count,
        }
    }

    /// 是否无实参。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 一次函数调用的调用帧：记录返回地址、调用方寄存器窗口与 `this`/`new.target`。
///
/// 调用方寄存器窗口在 `save_stack` 中按 `saved_reg_offset` 保存，返回时由
/// `restore_frame` 恢复；`continuation` 描述 getter/setter 场景的恢复方式。
pub struct CallFrame {
    pub return_addr: usize,
    pub function_name: u32,
    /// 帧身份（VM 级单调计数器，压帧时分配）：mapped arguments 状态盒按此判定
    /// 创建帧是否仍在栈上（帧弹出后映射失效）。
    pub frame_id: u64,
    /// 压帧保存的调用方寄存器窗口长度（= save_stack 中本帧段大小）。
    /// 普通字节码调用按调用点存活上界截断；运行时发起（accessor/内联）为
    /// 调用方 `active_reg_limit` 全量。
    pub caller_reg_limit: u8,
    /// 压帧时刻调用方 `active_reg_limit`（真实值）：帧恢复时据此还原，与
    /// `caller_reg_limit`（可能被存活上界截断的窗口）解耦。
    pub caller_active_reg_limit: u8,
    pub saved_reg_offset: u32,
    /// 记录本帧 spill 栈起始长度，作为 SPILL/UNSPILL 的帧边界基址（push 时快照）。
    pub spill_offset: u32,
    /// 本帧完整实参在 spill 栈的起始下标（帧恢复时随 spill 区一起截断丢弃）。
    pub arguments_base: u32,
    /// 实际传入的实参个数（可大于形参个数）。
    pub arguments_count: u16,
    pub saved_this: JsValue,
    pub saved_new_target: JsValue,
    pub callee: JsValue,
    /// 本帧的 mapped arguments 对象（参数寄存器与存储值双向同步的锚点）；
    /// 无 mapped arguments 时为 undefined。GC 根（帧遍历期标记）。
    pub arguments_obj: JsValue,
    pub construct_result_reg: Option<u8>,
    /// derived 构造器构造出的 this 值；仅当 `has_constructed_this` 为真时有效，
    /// 标志为假时该槽为 undefined。
    ///
    /// 判别位并入结构体尾部 bool 组（单字节容纳四个 bool），字段本体只占
    /// 裸 JsValue 的 8 字节，帧整体比 Option 包装省 8 字节。
    pub constructed_this: JsValue,
    pub has_constructed_this: bool,
    pub is_derived_constructor: bool,
    /// derived 构造帧是否已成功调用 super()（父构造器正常返回后置位）。
    ///
    /// 置位识别依赖 ABI 不变量：`construct_result_reg == Some(254)` 仅 SUPER_CALL
    /// 压帧产生（emit 从寄存器 ≥1 分配，254 保留给 this）；父构造器抛错走 unwind
    /// 弹帧不进 do_return，不置位。此标志取代依赖 regs[254] 值判定 super 状态的
    /// 旧方案——多层继承时中间 derived 帧由 SUPER_CALL 以构造 this 压入，
    /// regs[254] 恒非 undefined，值判定三重失效。
    pub super_called: bool,
    /// 本帧函数的严格模式标志（来源：模块编译产物 `is_strict`）。
    /// 属性写失败时据此分派：严格模式抛 TypeError，sloppy 静默 no-op。
    pub strict: bool,
    pub continuation: FrameContinuation,
    /// 被调函数 upvalue cell 表（压帧时从 callee 对象固化，非闭包为 null 空切片）。
    ///
    /// SAFETY 前提：`callee` 是 GC 根（根遍历经该字段），其 `upvalues` Box
    /// 创建后不替换（`set_upvalues` 仅 CREATE_CLOSURE 调用一次），故指针跨 GC
    /// 恒有效；写路径经 `*mut` 转可变切片
    /// 与 `upvalues_slice_mut` 同口径（Box 单所有权）。
    pub upvalues: *const [*mut Cell],
}

/// 一次 `for-in` 迭代的游标：已收集的 key 列表与当前下标。
///
/// 体是堆上 `Box`：迭代器表与挂起状态盒各独占持有体，出表/状态盒释放时
/// 逐条释放。
/// 每个 key 与它的 intern id 配对保存，使整型下标 key 无需重新 intern 即可排到字符串 key 之前。
pub struct ForInIter {
    /// 每个 key 与其字符串 intern id 配对，使 for-in 排序时整型下标 key 无需
    /// 重新 intern 即可排到字符串 key 之前。
    pub keys: Vec<(JsValue, u32)>,
    pub index: usize,
}

/// for-of 迭代器栈条目：迭代器对象与其最近一次 `next()` 结果对象配对存放。
///
/// `last_result` 只属于本迭代器（嵌套 for-of / 数组解构 / spread 各自持有自己的
/// 结果），`FOR_OF_CLOSE`/`FOR_AWAIT_OF_CLOSE` 据此判定本迭代器是否自然 done，
/// 避免共享单槽被其它迭代器覆盖导致漏调/多调 `return()`。
#[derive(Debug, Clone, Copy)]
pub struct ForOfEntry {
    /// 迭代器对象（同步迭代器 / 异步迭代器 / AsyncFromSyncIterator 包装）。
    pub iterator: JsValue,
    /// 本迭代器最近一次 DONE 返回的结果对象（CLOSE 判 done 用）。
    pub last_result: JsValue,
    /// 是否为 for-await-of 的异步迭代器：异步逃出关闭须 await return() 的
    /// promise（独立异步机制），同步逃出路径（break/continue/return 计数关闭）
    /// 不得同步调用其 return()。
    pub is_async: bool,
    /// 内置包装器快路径：迭代器为 Array/String/TA/Map/Set 内置包装器时非 None，
    /// DONE/NEXT 直步不经 native 调用。
    pub fast: Option<BuiltinIterKind>,
    /// 快路径本迭代产出的元素值（仅 DONE→NEXT 之间有效，不跨迭代）。
    pub fast_value: JsValue,
    /// 快路径 inner 快照：init 期读 `__inner__` 槽后固化，步内不重读槽。
    /// 是 GC 边（session 对象指针），须随 fast_value 接 mark。
    pub fast_inner: JsValue,
    /// 快路径游标：步内推进的迭代下标，替代每步读写 `__index__` 槽。
    /// Map/Set 族耗尽哨兵为 i3::MAX（口径与慢路径槽一致）。
    pub fast_cursor: usize,
}

/// try/catch/finally 处理记录，异常展开时用于定位跳转目标与清理范围。
#[derive(Debug, Clone, Copy)]
pub struct TryHandler {
    pub catch_pc: Option<usize>,
    pub finally_pc: Option<usize>,
    /// finally 体是否已进入（normal JMP / 异常展开 / 完成穿越都会置位）。
    /// 用标志而非 pc 范围判定"当前是否执行 finally 体"：try 体末指令可能因 DCE
    /// 紧贴 finally 入口，pc 边界会误判。
    pub finally_active: bool,
    pub frame_depth: usize,
    /// try 入口时 for_of_iters 的长度，界定异常展开时哪些迭代器需要 IteratorClose。
    pub for_of_depth: usize,
    /// try 入口时释放栈（dispose_stack）的长度，界定异常展开时哪些资源需要
    /// DisposeResources（逆序释放并截断到本水位）。
    pub dispose_depth: usize,
}

/// 控制流完成：break/continue/return 逃出 finally 域时暂存的完成目标。
///
/// 仿 `pending_exception` 的侧通道：finally 执行期间悬挂在此，由 TRY_FINALLY_END
/// 逐个恢复（`remaining_finally` 为仍需穿越的 finally 体数，进入一个递减一个）。
/// `for_of_count`/`for_in_count` 为逃出时需关闭的迭代器层数，`dispose_count` 为
/// 逃出时需释放的资源条数：在全部 finally 穿越之后、跳转/返回之前执行（规范序
/// IteratorClose 先、DisposeResources 后）。
#[derive(Debug, Clone, Copy)]
pub enum Completion {
    Break {
        target_pc: usize,
        remaining_finally: usize,
        for_of_count: usize,
        for_in_count: usize,
        dispose_count: usize,
    },
    Continue {
        target_pc: usize,
        remaining_finally: usize,
        for_of_count: usize,
        for_in_count: usize,
        dispose_count: usize,
    },
    Return {
        value: JsValue,
        remaining_finally: usize,
        for_of_count: usize,
        for_in_count: usize,
        dispose_count: usize,
    },
}

impl Completion {
    /// 仍需穿越的 finally 体数。
    pub fn remaining_finally(&self) -> usize {
        match *self {
            Completion::Break { remaining_finally, .. }
            | Completion::Continue { remaining_finally, .. }
            | Completion::Return { remaining_finally, .. } => remaining_finally,
        }
    }

    /// 逃出时需关闭的 for-of 迭代器层数。
    pub fn for_of_count(&self) -> usize {
        match *self {
            Completion::Break { for_of_count, .. }
            | Completion::Continue { for_of_count, .. }
            | Completion::Return { for_of_count, .. } => for_of_count,
        }
    }

    /// 逃出时需弹出的 for-in 迭代器层数。
    pub fn for_in_count(&self) -> usize {
        match *self {
            Completion::Break { for_in_count, .. }
            | Completion::Continue { for_in_count, .. }
            | Completion::Return { for_in_count, .. } => for_in_count,
        }
    }

    /// 逃出时需释放的资源条数（释放栈顶部连续条数）。
    pub fn dispose_count(&self) -> usize {
        match *self {
            Completion::Break { dispose_count, .. }
            | Completion::Continue { dispose_count, .. }
            | Completion::Return { dispose_count, .. } => dispose_count,
        }
    }

    /// 复制并改写剩余 finally 计数（进入一个 finally 后递减）。
    pub fn with_remaining(&self, remaining: usize) -> Completion {
        match *self {
            Completion::Break {
                target_pc,
                for_of_count,
                for_in_count,
                dispose_count,
                ..
            } => Completion::Break {
                target_pc,
                remaining_finally: remaining,
                for_of_count,
                for_in_count,
                dispose_count,
            },
            Completion::Continue {
                target_pc,
                for_of_count,
                for_in_count,
                dispose_count,
                ..
            } => Completion::Continue {
                target_pc,
                remaining_finally: remaining,
                for_of_count,
                for_in_count,
                dispose_count,
            },
            Completion::Return {
                value,
                for_of_count,
                for_in_count,
                dispose_count,
                ..
            } => Completion::Return {
                value,
                remaining_finally: remaining,
                for_of_count,
                for_in_count,
                dispose_count,
            },
        }
    }
}
