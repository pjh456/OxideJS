//! `CompileCtx` 的成组子上下文。
//!
//! 把编译器中心 `CompileCtx` 拆开，语法域 worker 只借用所需切片：
//! `LabelCtx` 负责跳转目标解析，`ScopeCtx` 负责标识符绑定，
//! `BindingCtx` 负责函数作用域绑定与闭包捕获 cell，`DeclCtx` 负责
//! 声明预登记，`ControlFlowCtx` 负责完成值帧与 with/try 栈，
//! `ConstCtx` 负责常量池。`PatternCtx` 为解构工作预留。
//! 执行流字段（insts/registers/pc 等）仍平铺在 `CompileCtx` 上。

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::compile_ctx::{ConstantKey, WithSrc};
use crate::symbol_table::SymbolTable;
use oxide_bytecode::module::Constant;
use oxide_ir::operand::LabelId;
use oxide_parser::MethodDefinitionKind;

/// 循环语句类别：决定逃出计数是否计入 for-of / for-in 迭代器关闭。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoopKind {
    /// while / do-while / C 风格 for：无迭代器关闭语义。
    Plain,
    ForOf,
    ForAwaitOf,
    ForIn,
}

impl LoopKind {
    /// 是否计入 for-of 逃出关闭计数。同步 for-of 与 for-await-of 都计入：
    /// for-await-of 的逃出（labeled break / continue / return）经运行时异步关闭
    /// 机制 await 迭代器 return() 的 promise，逃出计数须含其条目，运行时据此
    /// 弹出并登记异步关闭。
    pub(crate) fn is_for_of(self) -> bool {
        matches!(self, LoopKind::ForOf | LoopKind::ForAwaitOf)
    }

    pub(crate) fn is_for_in(self) -> bool {
        matches!(self, LoopKind::ForIn)
    }
}

/// 循环打开时的词法快照：break/continue/return 逃出时据此计算需关闭的迭代器层数。
#[derive(Debug, Clone, Copy)]
pub(crate) struct LoopEntry {
    pub(crate) break_label: LabelId,
    pub(crate) continue_label: LabelId,
    /// 循环打开时嵌套的 finally 域数（finally 逃出计数用）。
    pub(crate) finally_depth_at_open: usize,
    /// 循环打开时已打开的 for-of/for-await-of 循环数。
    pub(crate) for_of_depth_at_open: usize,
    /// 循环打开时已打开的 for-in 循环数。
    pub(crate) for_in_depth_at_open: usize,
    pub(crate) kind: LoopKind,
    /// 循环出口结果寄存器：入口初始 undefined，体正常完成回写，break/continue
    /// 携值写入（空携值不写，保持前次累积值）。
    pub(crate) v_reg: u32,
    /// 循环打开时已打开的释放作用域数（break/continue/return 逃出时据此
    /// 计算需穿越释放的作用域层数）。
    pub(crate) dispose_depth_at_open: usize,
}

/// 完成值帧：编译期帧栈元素，承载「每语句列表独立累积」语义。
/// `List` 的 `last` 记源序最后非空语句的寄存器（空语句不覆写）；`Boundary`
/// 是 `UpdateEmpty(_, undefined)` 站点（if 支臂 / with 体），携值解析撞它物化
/// undefined；`Target` 是循环 / switch / 非迭代标签的出口结果寄存器。
#[derive(Debug, Clone, Copy)]
pub(crate) enum CompletionFrame {
    List { last: Option<u32> },
    Boundary,
    Target { v_reg: u32 },
}

/// break/continue 的携值：`Value(r)` 拷贝寄存器 `r`，`Undefined` 物化 undefined，
/// `Empty` 不写（出口目标寄存器保持既有累积值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompletionCarry {
    Value(u32),
    Undefined,
    Empty,
}

/// 标签语句作用域：编译期内登记 `break label` / `continue label` 的跳转目标。
/// `continue_label` 仅在标签直接包裹迭代语句时存在。
#[derive(Debug, Clone)]
pub struct LabelScope {
    pub(crate) name: String,
    pub(crate) break_label: LabelId,
    pub(crate) continue_label: Option<LabelId>,
    /// 标签打开时嵌套的 finally 域数：break/continue 跨越 finally 的计数依据。
    pub(crate) finally_depth_at_open: usize,
    /// 标签打开时已打开的 for-of 循环数：break/continue 逃出计数依据。
    pub(crate) for_of_depth_at_open: usize,
    /// 标签打开时已打开的 for-in 循环数。
    pub(crate) for_in_depth_at_open: usize,
    /// 标签打开时已打开的释放作用域数（break 逃出时据此计算需穿越释放的层数）。
    pub(crate) dispose_depth_at_open: usize,
    /// 标签目标出口结果寄存器：迭代标签取所包裹循环的 `v_reg`；非迭代标签仅当
    /// 体含指向本标签的 break 时分配（体正常完成回写、break 携值写入）。
    pub(crate) completion_reg: Option<u32>,
}

/// switch 打开时的词法快照：switch 内 break 的逃出计数以打开点为准，switch 之前
/// 已打开的循环不属于本次逃出；另记 CaseBlock 出口结果寄存器（`resultValue` 累积槽）。
#[derive(Debug, Clone, Copy)]
pub(crate) struct SwitchEntry {
    pub(crate) break_label: LabelId,
    pub(crate) finally_depth_at_open: usize,
    pub(crate) for_of_depth_at_open: usize,
    pub(crate) for_in_depth_at_open: usize,
    /// switch 打开时已打开的释放作用域数（switch 内 break 逃出时据此计算穿越层数）。
    pub(crate) dispose_depth_at_open: usize,
    pub(crate) result_reg: u32,
}

/// 跳转目标 / 标签语句解析状态。
pub(crate) struct LabelCtx {
    /// label id → 指令下标。id 连续递增，Vec 索引即 id；写入前须扩容。
    pub(crate) label_pos: Vec<Option<usize>>,
    /// 每个条目记录循环打开时的词法快照（finally/for-of/for-in 深度）。
    pub(crate) loop_stack: Vec<LoopEntry>,
    /// 每个条目记录 switch 打开时的词法快照与 CaseBlock 出口结果寄存器：
    /// switch 内 break 的逃出计数以打开点为准，switch 之前已打开的迭代器
    /// 不属于本次逃出。
    pub(crate) switch_stack: Vec<SwitchEntry>,
    /// 活动标签语句作用域（解析 `break label` / `continue label`）。
    pub(crate) label_scopes: Vec<LabelScope>,
    /// 等待绑定到下一个循环 continue 目标的标签名。
    pub(crate) pending_loop_labels: Vec<String>,
    /// 当前打开（正在 emit）的 try/finally 域数。
    pub(crate) finally_depth: usize,
    /// 当前打开的 for-of/for-await-of 循环数（逃出计数基数）。
    pub(crate) for_of_depth: usize,
    /// 当前打开的 for-in 循环数（逃出计数基数）。
    pub(crate) for_in_depth: usize,
    /// 当前打开的释放作用域数（DISPOSE_MARK 已发未 POP 的嵌套层数）：
    /// 编译期不变式是函数体收尾归零，break/continue/return 逃出穿越层数以此
    /// 与打开点快照之差计算。
    pub(crate) dispose_depth: usize,
    pub(crate) label_counter: u32,
}

impl LabelCtx {
    /// 按 id 扩容后写入 label 定义位置。
    pub(crate) fn set_label_pos(&mut self, id: LabelId, pos: usize) {
        if id as usize >= self.label_pos.len() {
            self.label_pos.resize(id as usize + 1, None);
        }
        self.label_pos[id as usize] = Some(pos);
    }
}

/// 标识符绑定状态：符号表、builtin 寄存器、私有名。
pub(crate) struct ScopeCtx {
    pub(crate) symbols: SymbolTable,
    pub(crate) builtin_reg_map: Vec<(String, u32)>,
    /// 私有名 → 私有名 id。
    pub(crate) private_name_map: HashMap<String, u32>,
    /// 私有元素类型（kind，static 标志，声明类 brand id）。kind=None 表示
    /// 字段；instance 字段的私有访问走 PrivateFieldFind 原型链查找，不加 brand
    /// 检查。brand_id 是声明该私有名的类的 brand id：跨类访问时 brand 检查须
    /// 定位声明类（而非访问发生处类）的 brand 对象。
    pub(crate) private_element_kinds: HashMap<String, (Option<MethodDefinitionKind>, bool, u32)>,
    /// 当前类的私有 brand 私有名 id：私有方法/访问器访问时对实例做 brand 检查。
    pub(crate) private_brand_id: Option<u32>,
    pub(crate) next_private_name_id: u32,
}

/// 预留的解构 pattern 状态。当前为空；为后续解构工作预留归属地，避免改动 `ScopeCtx`。
#[allow(dead_code)]
pub(crate) struct PatternCtx;

/// 绑定状态：函数作用域声明绑定、闭包捕获 cell、隐式全局槽、捕获 upvalue 的
/// 常量/不可写快照与函数名登记。`CompileCtx` 绑定组，经 Deref 保留旧字段名。
pub struct BindingCtx {
    /// 本函数作用域声明的绑定名（参数 + 变量/函数声明，AST 收集，emit 前确定）。
    pub(crate) own_bindings: HashSet<String>,
    /// 本函数被嵌套函数捕获的绑定名 → cell_idx（名字排序分配，稳定跨 run）。
    /// 捕获判断（MAKE_CELL / CELL_GET / CELL_SET）与子函数 upvalue cell_idx 统一查此映射，
    /// 消除符号表时序依赖与 cell 索引错位。
    pub(crate) captured_bindings: BTreeMap<String, u8>,
    /// 下一可用 cell 索引（计数器）：捕获分析后初始化为名字集大小（函数级索引
    /// 0..n-1 占满），块级遮蔽绑定预声明追加、catch 参数就地声明与合成 cell 经
    /// `alloc_cell_idx` 递增取号，保证与函数级名字排序索引及历次追加互不碰撞。
    pub(crate) next_cell_idx: u8,
    /// 未声明标识符读所分配的全局槽寄存器集合：标识符首次读未命中任何作用域时，
    /// `lookup_or_builtin` 按隐式全局登记并记录其寄存器，后续读取据此发射
    /// LOAD_GLOBAL（运行期查 global object 属性，缺失抛 ReferenceError）。
    /// 按寄存器而非名字记录：块作用域同名新绑定持不同槽位，不会被误判为隐式全局。
    pub(crate) implicit_global_reads: HashSet<u32>,
    /// 未声明标识符写所登记的全局槽寄存器集合：`lookup_or_global` 未命中任何作用域
    /// 时登记全局作用域绑定并记录其寄存器，写调用点据此（经 `is_implicit_global_reg`
    /// 与读集合取并）补全局对象属性写（sloppy）或抛 ReferenceError（strict）。
    /// 子函数 ctx 从父继承——继承绑定命中同一寄存器，补写/抛错判定跨嵌套函数一致。
    pub(crate) implicit_global_writes: HashSet<u32>,
    /// 从父函数继承的外层绑定名及其父帧作用域下标：它们与本子函数形参同住作用域 0，
    /// 但语义上是 with 环境**之外**的词法绑定（先查 with 对象再回退到它们）。
    /// `is_with_internal_binding` 据此把继承名按父帧下标与父帧 with 深度比较，
    /// 父帧下标 >= 父帧 with 深度时判为 with 内部（静态读），否则排除出静态面（动态读）。
    pub(crate) inherited_outer_names: HashMap<String, usize>,
    /// 本帧自声明绑定的作用域下标下界：脚本帧为 0，函数帧为函数作用域下标。
    /// 继承拷贝与内置镜像槽恒在作用域 0，低于此下界，据此排除出自声明判定。
    pub(crate) own_scope_floor: usize,
    /// 本函数从父函数捕获的 const 绑定名：子 ctx 不继承父函数作用域符号表，
    /// 捕获 const 信息随 upvalue 收集一并快照，供 const 写检查（编译期拦截）使用。
    pub(crate) upvalue_const_flags: HashSet<String>,
    /// 本函数从父函数捕获的函数名不可写绑定名：子 ctx 不继承父函数作用域符号表，
    /// 捕获不可写信息随 upvalue 收集一并快照，供写路径 non_writable 守卫（编译期拦截）使用。
    pub(crate) upvalue_non_writable_flags: HashSet<String>,
    /// 循环 update 段中应走寄存器（而非 cell）的被捕获绑定名：C 风格 for 的
    /// let/const 循环变量每迭代新分配一个 cell，update 写寄存器（不污染本迭代
    /// 闭包捕获的 cell），下一迭代把这个寄存器值拷入新分配的 cell。
    pub(crate) register_update_names: Vec<String>,
    /// 块入口已发每迭代 TDZ 占位 MAKE_CELL 的 cell 索引集：被捕获的块级
    /// let/const 在块入口每迭代新建未初始化 cell（循环体重执行即新 cell），
    /// 声明点据此改发原位 MAKE_CELL（闭包捕获占位 cell 后跟随初始化），
    /// 不发 MAKE_CELL_FRESH（替换会孤儿化声明前创建的闭包）。
    pub(crate) per_iter_predeclared_cells: HashSet<u8>,
    /// 本函数登记的函数名（非抑制面）：`assemble_ir` 回写到 IR 供调试与
    /// 帧槽写入判定。抑制面（形参/var 同名）不登记名绑定，此字段仍记名
    /// 供 `instantiate_var_bindings` 排除入口 undefined 写。
    pub(crate) function_name: Option<String>,
    /// 函数名不可写绑定的寄存器（帧槽写入目标）：压帧时把 callee 函数对象
    /// 写入该槽。非抑制面在名登记时分配；抑制面（var 同名）在
    /// `instantiate_var_bindings` 回填为 var 槽寄存器。
    pub(crate) function_name_reg: Option<u32>,
}

impl BindingCtx {
    pub(crate) fn new() -> Self {
        Self {
            own_bindings: HashSet::new(),
            captured_bindings: BTreeMap::new(),
            next_cell_idx: 0,
            implicit_global_reads: HashSet::new(),
            implicit_global_writes: HashSet::new(),
            inherited_outer_names: HashMap::new(),
            own_scope_floor: 0,
            upvalue_const_flags: HashSet::new(),
            upvalue_non_writable_flags: HashSet::new(),
            register_update_names: Vec::new(),
            per_iter_predeclared_cells: HashSet::new(),
            function_name: None,
            function_name_reg: None,
        }
    }
}

/// 声明登记状态：块级函数预声明门控、词法循环头、顶层 var 名、eval 声明与
/// 提升子 pass 标志。`CompileCtx` 声明组，旧平铺字段已删除，调用点走 `decl.` 路径。
pub(crate) struct DeclCtx {
    /// 块级函数名按 sloppy 模式下与浏览器/web 实现惯例兼容的行为建外层绑定的抑制集
    /// （形参 ∪ 函数作用域树内词法声明名）：抑制集内名字退化为纯块作用域；预声明期定稿，实例化与声明点写回两侧同查。
    pub(crate) block_fn_suppressed: HashSet<String>,
    /// 块函数名中至少存在一个未被词法压掉位置的名集（AST 位置收集，见
    /// `collect_unsuppressed_block_fn_positions`）：非 eval 承载创建侧与预声明
    /// 门控的承载检查同查此集，两侧判据同源。预声明期定稿。
    pub(crate) unsuppressed_block_fn_positions: HashSet<String>,
    /// if 支臂被位置词法压掉的函数声明节点地址集（预声明门控标记、声明点查）：
    /// 命中走 var_only 物化，闭包丢弃不写任何绑定（与门控跳过块级绑定配对）。
    /// 节点地址为解析产物 arena 地址，同一编译单元内稳定。
    pub(crate) if_arm_lex_suppressed_nodes: HashSet<usize>,
    /// 块函数预声明的携带词法名栈（按递归层级压/弹）：树根到当前列表外侧各层
    /// 列表的直接词法声明名并集。词法预声明排在函数预声明之后，当前列表的词法
    /// 名不在作用域栈上，门控的祖先半边由此栈补查。
    pub(crate) block_fn_carried_lex: Vec<HashSet<String>>,
    /// 块入口已物化声明登记表（按块层级压/弹）：块直接子与标签直接子体
    /// 的函数声明在块入口物化闭包后，按 名 → 声明节点 arena 指针 登记（同名
    /// 重复声明只登记首个节点，任一直接子声明点都复用块槽取入口当前值）。
    /// 声明点据此三分：同节点命中（本声明已入口物化）→ 复用块槽保闭包
    /// 同一；仅同名命中（支臂声明与直接子同名共享块槽）→ 闭包落 fresh
    /// 寄存器只写回外层 var、块槽不动；均未命中 → 执行期自物化入块槽。
    /// 节点指针解析产物 arena 地址，同一编译单元内稳定。
    pub(crate) block_fn_entry_mats: Vec<HashMap<String, *const ()>>,
    /// 顶层已声明 var 名与顶层函数声明名（脚本全局声明实例化提升名）：裸读走全局
    /// 对象属性（LOAD_GLOBAL）、裸写走感知全局对象属性描述符的写；值的唯一存储是
    /// 全局对象属性（顶层 var 的唯一存储），引擎侧不再保留镜像副本。
    /// 仅脚本顶层 emit_program 计算，逐层继承给嵌套函数（嵌套函数的局部同名遮蔽不属此集，由作用域索引判定）。
    pub(crate) global_tier_names: HashSet<String>,
    /// eval 自身的 var/顶层函数声明名集（声明实例化收集）：声明落 eval 帧本地
    /// 绑定——严格 eval 落自身声明式环境（PerformEval 的 variableEnv），sloppy
    /// 带环境 eval 落环境对象与 overlay。撞全局内置名不抛 TypeError、写不落全局
    /// 对象、读命中本地槽。仅 eval 脚本顶层帧置位。
    pub(crate) eval_local_var_names: HashSet<String>,
    /// 词法循环头（C-for / for-in / for-of）名集：头名索引由 ForHeadEnv 覆盖
    /// 捕获映射分配（TDZ 占位与体区 fresh cell），声明点据此走映射回退而非
    /// 就地追加新索引。begin 时并入、restore 时移除，嵌套循环成对。
    pub(crate) for_head_env_names: HashSet<String>,
    /// 正在发射的 C 风格 for 头 let/const 声明名（含解构叶）。头名不像块级
    /// let/const 那样在块入口预声明，init 表达式内创建的嵌套函数引用同头尚未
    /// declare 的前向名时，父捕获可见性过滤据此放行；init 发射完毕后移除，
    /// 嵌套 for 头取并集。
    pub(crate) pending_for_head_names: HashSet<String>,
    /// 正在发射的 C 风格 for 头词法绑定名（含解构叶）：这些头名在 init 中经覆盖
    /// cell 建 `MAKE_CELL`，但循环体/test/update 读的是绑定寄存器、每迭代 fresh
    /// 拷贝的源也是寄存器，故 `emit_bind_target` 对集合内名字在 cell 写之外补写
    /// 绑定寄存器。init 发射完毕后清空。
    pub(crate) for_head_store_registers: HashSet<String>,
    /// 词法循环头保留集：C-for 填被闭包引用或与顶层 var/函数同名的头名，
    /// for-in/for-of 填全头名（无撤出覆盖）。`emit_bind_target` 头名回填据此
    /// 门控，非保留头名不置位绑定字段（否则体区读命中陈旧 cell 致死循环）。
    /// C-for 在 init 发射完毕后清空；for-in/for-of 经 `restore_for_head_env`
    /// 逐头名移除。
    pub(crate) for_head_keep: HashSet<String>,
    /// 词法头声明所在作用域深度（`push_scope` 后的 `scopes.len()`）：头名回填
    /// 仅在该深度（for 语句自身作用域）的声明点执行；for 体内嵌套作用域的同名
    /// 遮蔽声明与 catch 参数不在此深度，不触发回填，防遮蔽绑定的追加索引被头名
    /// 索引覆写、声明写落入头绑定 cell。嵌套循环由 `ForHeadEnv` 保存前值并恢复。
    pub(crate) for_head_depth: Option<usize>,
    /// 是否处于首个 sub-pass（提升函数声明发射期）：声明点据此区分顶层函数
    /// 声明（名绑定恒不可写）与块级函数声明（Annex B.3.3 块绑定为可变 var 绑定）。
    /// 仅程序/函数体发射入口在提升 sub-pass 内置位，不跨嵌套函数继承。
    pub(crate) in_hoisting_subpass: bool,
}

impl DeclCtx {
    pub(crate) fn new() -> Self {
        Self {
            block_fn_suppressed: HashSet::new(),
            unsuppressed_block_fn_positions: HashSet::new(),
            if_arm_lex_suppressed_nodes: HashSet::new(),
            block_fn_carried_lex: Vec::new(),
            block_fn_entry_mats: Vec::new(),
            global_tier_names: HashSet::new(),
            eval_local_var_names: HashSet::new(),
            for_head_env_names: HashSet::new(),
            pending_for_head_names: HashSet::new(),
            for_head_store_registers: HashSet::new(),
            for_head_keep: HashSet::new(),
            for_head_depth: None,
            in_hoisting_subpass: false,
        }
    }
}

/// 控制流状态：完成值帧栈、打开中的 try handler 栈、with 作用域栈与子帧继承快照。
/// 字段在 1019.5.2.3 从 `CompileCtx` 平铺字段整体搬入。
#[allow(dead_code)]
pub(crate) struct ControlFlowCtx {
    /// 完成值帧栈（见 `CompletionFrame`）：每个活动语句列表独立累积、if 支臂 /
    /// with 体压边界帧、循环 / switch / 非迭代标签压出口目标帧；break/continue
    /// 发射跳转前据此解析携值。压弹须在所有非 Err 路径配对（Err 直接终止本次
    /// 编译、ctx 丢弃，不做 RAII）。
    pub(crate) completion_frames: Vec<CompletionFrame>,
    /// 打开中（尚未 emit 对应 END）的 try handler 栈，自底向上镜像运行时
    /// try_stack 组成。每项标记是否为纯 catch handler（TRY_BEGIN，由 TRY_END
    /// 弹出）：return 逃出 try 域时据此弹出栈顶连续纯 catch，防 handler 泄漏。
    pub(crate) open_try_handlers: Vec<bool>,
    /// with 语句作用域栈：元素为 (环境标识, 对象来源, 环境 cell 索引, 打开时的作用域深度)。
    /// 非空时 with 体内的自由标识符需动态解析（先查对象属性，回退外层）。
    /// 环境标识是编译树全局计数器，子帧继承条目与子自身新开层不撞名。
    /// 对象来源 Frame 时 cell 索引指向本帧 own cell 表物化的 with 对象（MAKE_CELL 写入），
    /// 子函数闭包捕获时经 upvalue 指同一 cell；Upvalue 时对象经 upvalue 取现值。
    pub(crate) with_stack: Vec<(u32, WithSrc, u8, usize)>,
    /// 子函数继承的 with 作用域栈休眠快照：编译子函数体时把父栈原样拷入，
    /// 子侧自身 with_stack 保持为空，故本层动态门看不到 with、行为不翻转。
    /// 闭包捕获接线时把快照唤醒为活 with 条目（对象来源换 upvalue 槽位）并消费。
    pub(crate) with_env_snapshot: Vec<(u32, WithSrc, u8, usize)>,
}

/// 常量池状态：常量序列、去重索引与溢出标志。字段在 1019.5.2.3 从 `CompileCtx`
/// 平铺字段整体搬入；`const_overflow` 置位时编译管线跳过优化链。
#[allow(dead_code)]
pub(crate) struct ConstCtx {
    pub(crate) constants: Vec<Constant>,
    constant_map: HashMap<ConstantKey, u16>,
    pub(crate) const_overflow: bool,
}
