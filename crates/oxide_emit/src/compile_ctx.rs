//! `CompileCtx` 中心状态族：单函数编译上下文与其常量池键、类字段缓冲。
//!
//! 执行流字段（insts/registers/labels）平铺在 `CompileCtx` 上，常量池下沉
//! `ConstCtx`，标识符绑定与闭包捕获分别下沉到 `SymbolTable` / `captured_bindings`。
//! `assemble_ir`
//! 组装产出分域组合的 `IRFunction`，由 `oxide_ir::lower` 降为 bytecode。

use std::collections::{BTreeMap, HashMap, HashSet};

use oxide_bytecode::module::{Constant, UpvalueCapture};
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::{LabelId, Operand};
use oxide_ir::IRFunction;

use crate::capture::{collect_binding_pattern_names, collect_for_left_decl_names};
use crate::emit_ctx::{
    BindingCtx, CompletionCarry, CompletionFrame, ConstCtx, ControlFlowCtx, DeclCtx, LabelCtx, LabelScope, LoopEntry,
    LoopKind, ScopeCtx, SwitchEntry,
};
use crate::program::{BUILTIN_GLOBALS, NON_WRITABLE_GLOBAL_BUILTINS};
use crate::shared::env_record::{EnvKind, EnvRecordId, EnvRecordTable};
use crate::symbol_table::{ScopeKind, SymbolTable};
use oxide_parser::{Statement, VariableDeclarationKind};

pub(crate) type StringMap = HashMap<String, String>;

pub(crate) struct FieldBuffer {
    pub(crate) insts: Vec<Inst>,
    pub(crate) labels: Vec<(LabelId, usize)>,
}

/// with 对象来源：本帧物化的稳定寄存器，或子帧继承快照经 upvalue 指向的定义帧 cell。
/// 本帧读直接取寄存器；子帧读须先 LOAD_UPVALUE 取 cell 现值落临时寄存器。
#[derive(Clone, Copy, Debug)]
pub(crate) enum WithSrc {
    /// 本帧 with 对象：ToObject 后的稳定本地寄存器。
    Frame { reg: u32 },
    /// 子帧继承 with 对象：本帧 upvalue 表下标（LOAD_UPVALUE 取 cell 现值）。
    Upvalue { pos: u8 },
}

/// 单函数编译上下文：执行流 + 作用域 + 闭包捕获的聚合状态。
/// 指令与寄存器分配平铺于此，常量池见 `consts: ConstCtx`，作用域见 `ScopeCtx`，
/// 跳转见 `LabelCtx`，绑定组（own_bindings/captured_bindings 等 13 字段）见
/// `bindings: BindingCtx`，声明组（块函数门控、词法循环头、全局层名集等 13 字段）
/// 见 `decl: DeclCtx`，控制流组（完成值帧栈、try handler 栈、with 栈与继承快照）
/// 见 `control_flow: ControlFlowCtx`。
pub struct CompileCtx {
    pub(crate) insts: Vec<Inst>,
    /// 常量池组：常量序列、去重索引与溢出标志。
    pub(crate) consts: ConstCtx,
    pub(crate) next_reg: u32,
    pub(crate) max_regs: u32,
    pub(crate) reserved_reg_start: u32,
    pub(crate) labels: LabelCtx,
    pub(crate) scopes: ScopeCtx,
    /// 本帧帧环境记录 ID：脚本帧为根环境，函数帧为函数作用域环境。
    pub(crate) frame_env: EnvRecordId,
    /// 环境记录表：随作用域压弹同步分配/弹出，0 号恒为全局环境。
    pub(crate) env_records: EnvRecordTable,
    pub(crate) nested: Vec<IRFunction>,
    /// 外层函数上下文中持有 `this` 的寄存器。
    /// 箭头函数用它捕获词法 `this`；顶层初始化为 254（约定 this 寄存器）。
    pub(crate) enclosing_this_reg: u8,
    pub(crate) in_derived_constructor: bool,
    pub(crate) in_instance_method: bool,
    pub(crate) in_static_method: bool,
    /// 本函数是否为生成器函数体（`function*`），`assemble_ir` 回写到 IR。
    pub(crate) is_generator: bool,
    /// 本函数是否为异步函数体（`async function` / async 箭头），`assemble_ir` 回写到 IR。
    pub(crate) is_async: bool,
    /// 本函数是否为严格模式函数体：自身 directive ‖ 外层严格继承（编译入口设置 +
    /// 嵌套继承，见 compile_function_body），`assemble_ir` 回写到 IR。
    pub(crate) is_strict: bool,
    /// 是否为脚本顶层模块（emit_program 的根上下文）。顶层 var/function 声明需
    /// 同步写全局对象属性（脚本环境记录的 var 可经 globalThis 反射）；函数体为 false。
    pub(crate) is_global_scope: bool,
    /// 是否为 REPL 持久模式：脚本顶层 let/const 也写全局对象属性，使跨轮次
    /// 读取（LOAD_GLOBAL）可见变量绑定。仅 `eval_repl` 设置。
    pub(crate) repl_persist: bool,
    /// 是否为直接 eval 脚本且带调用方词法环境对象：调用方帧存在时直接调用
    /// 形态携带环境对象（eval 内置转传动态编译入口）。接收后声明单个合成形参
    /// 承接环境对象，自由标识符读取经环境对象属性优先解析。仅动态编译入口
    /// 设置；调用方帧不存在时环境对象恒 undefined，不接收。
    pub(crate) is_eval_script_with_env: bool,
    /// 合成形参名（如 `@@env`）：接收环境对象的形参登记名，与符号表
    /// 作用域 0 绑定同名。物化发射器按名排除，不进调用方环境对象。
    pub(crate) eval_env_param: Option<String>,
    /// 接收调用方 with 对象链的合成形参名（如 `@@with_chain`）：链是
    /// 调用点 with 栈打包的域对象数组（恒 2 号寄存器，压帧实参拷贝写入）。
    /// 与 `eval_env_param` 独立置位：调用方帧不存在时环境对象为 undefined，
    /// 但 with 链仍可携带。物化发射器按名排除，不进环境对象。
    pub(crate) eval_with_chain_param: Option<String>,
    /// eval 帧环境层是否压在最外：调用点 with 栈最内非环境层为帧自有 with 语句
    /// （Frame 层且深度 >= 1）时 with 对象在调用方帧环境之内，环境层先压（最外）、
    /// 链层后压（最内）；继承层（Upvalue 或物化深度 0）时环境层最内（缺省 false）。
    /// `emit_eval_with_chain` 的嵌套打包按此位置跳过环境层。
    pub(crate) eval_env_outermost: bool,
    /// 是否为 eval 脚本：脚本顶层 var/function 声明落全局对象时属性
    /// configurable:true（普通脚本顶层为 false）。仅动态脚本入口设置。
    pub(crate) is_eval_script: bool,
    /// 编译树是否源自 eval 脚本：eval 代码自身顶层 var/function 名物化 c:true
    /// 全局属性、可删，本标志随嵌套函数继承，供 delete 分类判定。不直接继承
    /// `is_eval_script`——该标志只标识当前顶层程序，且还控制顶层全局写点与块级
    /// 函数门控，整体传播语义过宽。
    pub(crate) is_eval_origin: bool,
    /// 帧入口预置的 eval 声明 overlay cell：含直接 eval 调用点的帧在入口把空
    /// overlay 对象放进该 cell（dominate 全帧）。调用点物化真实 overlay 对象后
    /// CELL_SET 原位覆写；消费端（调用点之后的自由读写）经 CELL_GET 读该 cell，
    /// 不依赖调用点指令被执行——switch case 等分支跳转可跳过调用点，入口预置
    /// 保证 cell 恒已初始化，跳过路径读到空对象（无声明落下，语义正确）。
    pub(crate) eval_overlay_cell: Option<u8>,
    /// 直接 eval 帧环境对象的承载 cell：非链式形态是环境层的背书 cell（push_with
    /// 分配、程序头部 MAKE_CELL_FRESH 初始化）；链式形态环境对象占链数组 0 号槽、
    /// 帧无独立环境层，另为合成形参分配专用 cell。嵌套帧把它注入为 @@env
    /// upvalue 并在帧入口物化环境对象，写回守卫据此访问环境对象。仅 eval 帧置位。
    pub(crate) eval_env_cell: Option<u8>,
    /// 嵌套帧入口物化的环境对象专用寄存器：@@env upvalue 经 LOAD_UPVALUE
    /// 落该寄存器，[`CompileCtx::eval_env_reg`] 嵌套帧优先返回它。eval 帧为 None
    /// （环境对象即合成形参寄存器），仅嵌套帧置位。
    pub(crate) eval_env_mat_reg: Option<u32>,
    /// eval 帧入口为 lex/nodel/const/overlay 四个辅助合成形参分配的 cell：
    /// 嵌套帧经 upvalue 捕获时以 cell 为来源。仅带环境的 eval 帧置位。
    pub(crate) eval_lex_cell: Option<u8>,
    pub(crate) eval_nodel_cell: Option<u8>,
    pub(crate) eval_const_cell: Option<u8>,
    pub(crate) eval_overlay_param_cell: Option<u8>,
    /// 嵌套帧入口物化的四个辅助合成形参寄存器：对应 upvalue 经 LOAD_UPVALUE
    /// 落位，`eval_*_reg` 辅助器嵌套帧优先返回。仅嵌套帧置位。
    pub(crate) eval_lex_mat: Option<u32>,
    pub(crate) eval_nodel_mat: Option<u32>,
    pub(crate) eval_const_mat: Option<u32>,
    pub(crate) eval_overlay_mat: Option<u32>,
    /// 环境通道所属 eval 帧的严格性：驻留名写回判定据此裁决（严格 eval 帧的 var
    /// 绑定是局部的不写回；sloppy eval 帧内的严格嵌套闭包仍写回，node 口径——
    /// 嵌套帧自身指令的严格性不改变环境通道落点）。仅 eval 帧置位，随嵌套继承。
    pub(crate) eval_env_frame_strict: bool,
    /// 根帧是否为宿主脚本（主脚本 + 宿主 evalScript）：宿主脚本顶层词法绑定
    /// 落全局词法镜像，嵌套函数帧作用域 0 的继承词法名据此回退镜像路径
    /// （直接 eval 环境对象排除）。eval 脚本与模块的顶层词法无镜像存储，
    /// 为 false；随嵌套函数继承（与 `is_eval_origin` 同传播规则）。
    pub(crate) global_lexical_root: bool,
    /// 源码是否为 `source_escape` 产物（动态编译入口）：正则字面量源文本切片
    /// 的池键形态据此选择（见 [`Emitter::source_encoded`]）。
    pub(crate) source_encoded: bool,
    /// 静态块内 `this` 的构造器寄存器（vreg 号，无 u8 上限，RegAlloc 期压缩到物理域）。
    /// None 表示非静态块上下文，`this` 走常规 this 槽。
    pub(crate) static_block_this_reg: Option<u32>,
    pub(crate) field_buffer: Option<FieldBuffer>,
    /// 类构造器模块中 `@@field_keys` upvalue 下标（实例字段 computed key 数组）。
    /// 类定义期求值一次存入 cell，构造器经此 upvalue 读取。
    pub(crate) field_keys_uv: Option<u8>,
    /// 类定义期全部 computed key 数组寄存器（方法/静态字段阶段按 slot 读取）。
    pub(crate) class_keys_reg: Option<u32>,
    pub(crate) current_upvalue_captures: Vec<UpvalueCapture>,
    /// 嵌套类私有 brand 链：每类一条 `(brand_id, cell_idx, parent_uv_idx)`，
    /// 描述本帧如何到达该类的 brand cell——`parent_uv_idx` 为 None 时 cell 在
    /// 本帧 own cell 表（cell_idx），为 Some(k) 时经本帧第 k 个 upvalue 可达。
    /// 子函数体编译时按父链逐条追加为链式 upvalue 捕获，使内类方法能对
    /// 外类声明的私有名做跨类 brand 检查。
    pub(crate) brand_chain: Vec<(u32, u8, Option<u8>)>,
    /// 绑定组：函数作用域绑定、闭包捕获 cell、隐式全局槽与函数名登记。
    pub(crate) bindings: BindingCtx,
    /// 本函数形参名集（含解构形参叶子与 rest，编译入口收集）：块级函数名与
    /// 形参同名时不建外层绑定、不求值写回（规范 paramNames 守卫面）。子函数
    /// ctx 为新建，不继承。
    pub(crate) param_names: HashSet<String>,
    /// 参数序言默认值发射期的形参名 TDZ 集：当前形参自身名（含解构叶）加其后
    /// 全部形参名。发射期临时置位，每形参处理完即清空；重名形参不建集（规范
    /// 变量环境面无 TDZ）。标识符静态读入口命中此集时发射运行时 ReferenceError。
    pub(crate) param_tdz_names: HashSet<String>,
    /// 声明组：块级函数预声明门控、词法循环头、全局层名集、eval 声明与提升
    /// sub-pass 标志。
    pub(crate) decl: DeclCtx,
    /// 函数 `length` 属性值：首个带默认值形参之前的形参数（rest 不计）。
    /// emit_params_prologue 前由编译入口从 param_specs 计算。
    pub(crate) function_length: u32,
    /// 形参列表是否 simple（全部无初始值标识符且无 rest）：arguments 对象
    /// callee 形态（数据属性 vs 受限访问器）按 strict ‖ !simple 分流。
    pub(crate) has_simple_params: bool,
    /// 控制流组：完成值帧栈、打开中 try handler 栈、with 作用域栈与子帧继承快照。
    pub(crate) control_flow: ControlFlowCtx,
    /// 模块编译上下文：当前模块规范路径（字符串形态，工厂入口赋值，嵌套函数
    /// ctx 继承）。`import.meta` 发射据此物化路径常量调 `__moduleMeta`；非模块
    /// 上下文为 None（`import.meta` 报 SyntaxError）。
    pub(crate) module_path: Option<String>,
    /// 模块编译上下文：当前模块命名空间对象寄存器（`__moduleObject` 返回值）。
    pub(crate) module_ns_reg: Option<u32>,
    /// 模块规范路径寄存器（记录协议）：工厂入口物化，`__moduleBegin`/`__moduleEnd`
    /// 与记录读写共用；非模块上下文恒 None。
    pub(crate) module_path_reg: Option<u32>,
    /// 写穿反演表：本模块源绑定槽寄存器 → 引用它的导出名集合。仅自导入 ns 的
    /// live 模块填充；顶层赋值按解析后的绑定槽命中此表时同步命名空间条目。
    /// 以槽位而非名字为键，块级/catch 同名遮蔽解析到不同槽位，天然不误触发。
    /// 嵌套函数 ctx 为新建，不继承本字段，写穿只作用于模块顶层。
    pub(crate) module_local_export_regs: HashMap<u32, Vec<String>>,
    /// 已求值依赖模块的命名空间对象寄存器（按 import/export source 字符串索引）。
    pub(crate) module_dep_ns_regs: HashMap<String, u32>,
    /// defer 依赖的 deferred namespace 对象寄存器（按 import source 字符串索引）：
    /// `import defer * as ns` 绑定此对象（`__moduleDeferObject` 产物），eager 命名空间
    /// 绑定仍走 `module_dep_ns_regs`。仅含 defer 导入的 spec 登记。
    pub(crate) module_defer_ns_regs: HashMap<String, u32>,
    /// 依赖模块规范路径（按 import/export source 字符串索引）：再导出来源身份用。
    pub(crate) module_dep_paths: StringMap,
    /// 非自导入的导入局部名 → (依赖模块规范路径, 导入名)。命名空间导入的导入名为
    /// `oxide_types::MODULE_NAMESPACE_BINDING`；再导出据此重分类为间接导出。
    pub(crate) module_import_origins: HashMap<String, (String, String)>,
    /// 依赖 source 字符串 → 依赖模块是否含可重赋导出（`compile_js_dep` 回传；
    /// Json/Text 数据模块恒 false）。导入方据此把命名/默认导入登记为活读。
    pub(crate) module_dep_reassignable: HashMap<String, bool>,
    /// 依赖含再导出语句（`export ... from`）的 spec：导入方对它的绑定登记活读，
    /// TDZ 语义经链解析在读取点承担。
    pub(crate) module_dep_has_reexport: HashMap<String, bool>,
    /// 本模块导出声明表四元组（导出名, 来源路径, 来源绑定, varlike），
    /// 供依赖编译方提前发射（链接检查须先于依赖本体求值见导出条目）。
    pub(crate) module_declared_triples: Vec<(String, String, String, String)>,
    /// 导入本地名 → (依赖命名空间对象寄存器, 导出名)：可重赋依赖的命名/默认导入
    /// 活读映射。顶层读点据此改发 `__moduleGet` 活读；仅模块顶层 ctx 填充，嵌套
    /// 函数 ctx 不继承，闭包内读退化为链接期快照。
    pub(crate) module_live_imports: HashMap<String, (u32, String)>,
    /// 活读导入名 → 来源模块路径：嵌套函数帧无模块寄存器，读取改走
    /// `__moduleGetPath` 按路径取命名空间。
    pub(crate) module_live_import_paths: HashMap<String, String>,
    /// 提前铺垫登记的活读局部名：嵌套函数帧继承活读（TDZ 与依赖求值期读），
    /// 覆盖环回导入、可重赋依赖与 const 非环依赖。
    pub(crate) module_cycle_live_names: HashSet<String>,
    /// 再导出链绑定局部名：来源依赖含 `export ... from`，导入名解析为跨模块链
    /// （可回指本模块自身导出），嵌套函数继承活读以保链上 TDZ；与环回名同待遇。
    pub(crate) module_reexport_live_names: HashSet<String>,
    /// 当前发射处于嵌套函数帧：live 导入读按路径解析命名空间。
    pub(crate) in_function_frame: bool,
    /// 本模块是否含可重赋导出。仅在依赖模块（`top_level == false`）且捕获/写穿
    /// 消费者需要时置真；入口模块恒假，保证纯导出入口 IR 零变化。
    pub(crate) module_live_dep: bool,
    /// live 命名空间激活：自导入 ns 或本模块含可重赋导出时为真。写穿反演与
    /// 导出预注册据此发射；非 live 模块编译产物逐字节不变。
    pub(crate) module_live_ns_active: bool,
    /// 自导入（import from 自身）的 source 字符串集合：绑定走别名语义，不能链接期快照。
    pub(crate) module_self_import_specs: HashSet<String>,
    /// 环回依赖（编译 path_stack 上的祖先）的 source 字符串集合：命名空间经
    /// `__moduleNsByPath` 取得，导出语句与 star 据此走声明表预注册通道。
    pub(crate) module_cycle_dep_specs: HashSet<String>,
    /// 自导入别名：导出名 → 本地绑定槽寄存器（export 语句执行时回写绑定值）。
    /// 仅承载无法静态解析源绑定的退化占位路径（star 转发的自导入名）；同名多绑定
    /// （如 default 双绑定）经 Vec 并列回写。
    pub(crate) module_self_aliases: HashMap<String, Vec<u32>>,
    /// 自导入别名（本地名，基源绑定名）：供别名捕获后处理合并源/别名 cell。
    pub(crate) module_alias_pairs: Vec<(String, String)>,
    /// 标签模板 site 计数器：本编译树内全局唯一（子 ctx 继承父值继续递增）。
    /// 运行时与模块 flat_id 组成模板对象缓存键，保证同一编译树同 site 恒返回
    /// 同一对象、不同编译树（eval 每次编译）互不共享。
    pub(crate) next_template_site: u32,
    /// with 环境标识计数器：本编译树内全局唯一（子 ctx 继承父值继续递增）。
    /// 闭包捕获合成名 `@@with_{env_id}` 与子侧按名回查 with 条目据此不跨层撞名。
    pub(crate) next_with_env_id: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum ConstantKey {
    Number(u64),
    Int(i32),
    BigInt(num_bigint::BigInt),
    String(String),
    Boolean(bool),
    Null,
    Undefined,
}

impl CompileCtx {
    pub(crate) fn new() -> Self {
        Self {
            insts: Vec::new(),
            consts: ConstCtx {
                constants: Vec::new(),
                constant_map: HashMap::new(),
                const_overflow: false,
            },
            next_reg: 1,
            max_regs: 1,
            reserved_reg_start: 1,
            labels: LabelCtx {
                label_pos: Vec::new(),
                loop_stack: Vec::new(),
                switch_stack: Vec::new(),
                label_scopes: Vec::new(),
                pending_loop_labels: Vec::new(),
                finally_depth: 0,
                for_of_depth: 0,
                for_in_depth: 0,
                dispose_depth: 0,
                label_counter: 0,
            },
            scopes: ScopeCtx {
                symbols: SymbolTable::new(),
                builtin_reg_map: Vec::new(),
                private_name_map: HashMap::new(),
                private_element_kinds: HashMap::new(),
                private_brand_id: None,
                next_private_name_id: 1,
            },
            frame_env: EnvRecordId::ROOT,
            env_records: EnvRecordTable::new(),
            nested: Vec::new(),
            enclosing_this_reg: 254, // conventional this register at top level
            in_derived_constructor: false,
            in_instance_method: false,
            in_static_method: false,
            is_generator: false,
            is_async: false,
            is_strict: false,
            is_global_scope: false,
            repl_persist: false,
            is_eval_script: false,
            is_eval_script_with_env: false,
            eval_env_param: None,
            eval_with_chain_param: None,
            eval_env_outermost: false,
            is_eval_origin: false,
            eval_overlay_cell: None,
            eval_env_cell: None,
            eval_env_mat_reg: None,
            eval_lex_cell: None,
            eval_nodel_cell: None,
            eval_const_cell: None,
            eval_overlay_param_cell: None,
            eval_lex_mat: None,
            eval_nodel_mat: None,
            eval_const_mat: None,
            eval_overlay_mat: None,
            eval_env_frame_strict: false,
            global_lexical_root: false,
            source_encoded: false,
            static_block_this_reg: None,
            field_buffer: None,
            field_keys_uv: None,
            class_keys_reg: None,
            current_upvalue_captures: Vec::new(),
            brand_chain: Vec::new(),
            bindings: BindingCtx::new(),
            param_names: HashSet::new(),
            param_tdz_names: HashSet::new(),
            decl: DeclCtx::new(),
            function_length: 0,
            has_simple_params: false,
            control_flow: ControlFlowCtx {
                completion_frames: Vec::new(),
                open_try_handlers: Vec::new(),
                with_stack: Vec::new(),
                with_env_snapshot: Vec::new(),
            },
            module_path: None,
            module_ns_reg: None,
            module_path_reg: None,
            module_local_export_regs: HashMap::new(),
            module_dep_ns_regs: HashMap::new(),
            module_defer_ns_regs: HashMap::new(),
            module_dep_paths: HashMap::new(),
            module_import_origins: HashMap::new(),
            module_dep_reassignable: HashMap::new(),
            module_dep_has_reexport: HashMap::new(),
            module_declared_triples: Vec::new(),
            module_live_imports: HashMap::new(),
            module_live_import_paths: HashMap::new(),
            module_cycle_live_names: HashSet::new(),
            module_reexport_live_names: HashSet::new(),
            in_function_frame: false,
            module_live_dep: false,
            module_live_ns_active: false,
            module_self_import_specs: HashSet::new(),
            module_cycle_dep_specs: HashSet::new(),
            module_self_aliases: HashMap::new(),
            module_alias_pairs: Vec::new(),
            next_template_site: 0,
            next_with_env_id: 0,
        }
    }

    pub(crate) fn inst(&mut self, inst: Inst) {
        self.insts.push(inst);
    }

    pub(crate) fn alloc_reg(&mut self) -> u32 {
        let r = self.next_reg;
        // vreg 化：寄存器号无上限，RegAlloc 阶段负责压缩到物理域（≤253）。
        // 254/255 是 VM 保留的 this/new.target，vreg 世界允许虚拟号越过它们，
        // 只有 RegAlloc 完成映射后 lower 的物理域检查才相关。
        self.next_reg += 1;
        if self.next_reg > self.max_regs {
            self.max_regs = self.next_reg;
        }
        r
    }

    pub(crate) fn reset_regs(&mut self) {
        self.next_reg = self.builtin_reg_floor().max(self.reserved_reg_start);
        self.labels.label_counter = 0;
    }

    pub(crate) fn reserve_reg(&mut self, reg: u32) {
        let next = reg.wrapping_add(1);
        if self.next_reg <= reg {
            self.next_reg = next;
        }
        if self.max_regs < next {
            self.max_regs = next;
        }
    }

    pub(crate) fn add_constant(&mut self, c: Constant) -> u16 {
        if let Some(key) = ConstantKey::from_constant(&c) {
            if let Some(&idx) = self.consts.constant_map.get(&key) {
                return idx;
            }

            if self.consts.constants.len() >= u16::MAX as usize {
                self.consts.const_overflow = true;
                return u16::MAX;
            }
            let idx = self.consts.constants.len() as u16;
            self.consts.constants.push(c);
            self.consts.constant_map.insert(key, idx);
            return idx;
        }

        let idx = self.consts.constants.len();
        if idx >= u16::MAX as usize {
            self.consts.const_overflow = true;
            return u16::MAX;
        }
        self.consts.constants.push(c);
        idx as u16
    }

    pub(crate) fn push_scope(&mut self) {
        let env = self.env_records.alloc(EnvKind::Block, Some(self.current_env()));
        self.scopes.symbols.push_scope(env);
    }

    pub(crate) fn pop_scope(&mut self) {
        if self.scopes.symbols.pop_scope() {
            self.env_records.pop();
        }
    }

    /// 当前最内层作用域的环境记录 ID。
    fn current_env(&self) -> EnvRecordId {
        self.scopes.symbols.current_env()
    }

    /// 按作用域下标查其环境记录 ID，供环境层级遍历消费。
    pub(crate) fn env_of_scope(&self, scope_idx: usize) -> Option<EnvRecordId> {
        self.scopes.symbols.scopes.get(scope_idx).map(|scope| scope.env)
    }

    /// 环境父链，自内向外含自身。
    pub(crate) fn env_chain(&self, env: EnvRecordId) -> impl Iterator<Item = EnvRecordId> + '_ {
        self.env_records.walk(env)
    }

    /// 本帧帧环境记录 ID。
    pub(crate) fn frame_env(&self) -> EnvRecordId {
        self.frame_env
    }

    /// 环境记录种类；下标越界回退全局环境。
    pub(crate) fn env_kind(&self, env: EnvRecordId) -> EnvKind {
        self.env_records.kind_of(env).unwrap_or(EnvKind::Global)
    }

    /// 给定环境是否为本帧帧环境。
    pub(crate) fn is_frame_env(&self, env: EnvRecordId) -> bool {
        env == self.frame_env
    }

    /// 给定环境是否为块环境。
    pub(crate) fn is_block_env(&self, env: EnvRecordId) -> bool {
        matches!(self.env_kind(env), EnvKind::Block)
    }

    pub(crate) fn declare(&mut self, name: &str, reg: u32, kind: VariableDeclarationKind) -> Result<(), CompileError> {
        self.scopes.symbols.declare(name, reg, kind)
    }

    pub(crate) fn declare_initialized(
        &mut self, name: &str, reg: u32, kind: VariableDeclarationKind,
    ) -> Result<(), CompileError> {
        self.scopes.symbols.declare_initialized(name, reg, kind)
    }

    pub(crate) fn declare_predeclared(
        &mut self, name: &str, reg: u32, kind: VariableDeclarationKind,
    ) -> Result<(), CompileError> {
        self.scopes.symbols.declare_predeclared(name, reg, kind)
    }

    pub(crate) fn push_scope_with_kind(&mut self, kind: ScopeKind) {
        let env_kind = match kind {
            ScopeKind::FunctionScope => EnvKind::Function,
            ScopeKind::BlockScope => EnvKind::Block,
        };
        let env = self.env_records.alloc(env_kind, Some(self.current_env()));
        self.scopes.symbols.push_scope_with_kind(kind, env);
    }

    pub(crate) fn lookup(&self, name: &str) -> Result<u32, CompileError> {
        self.scopes.symbols.lookup(name)
    }

    pub(crate) fn lookup_or_builtin(&mut self, name: &str) -> Result<u32, CompileError> {
        match self.scopes.symbols.lookup(name) {
            Ok(reg) => Ok(reg),
            // 未声明标识符按隐式全局登记：读取语义（读未声明应抛 ReferenceError）由
            // 发射端按 implicit_global_reads 择 LOAD_GLOBAL 实现；`typeof X` 守卫等
            // 合法 JS 在运行期判定未定义（typeof 特判走 LOAD_GLOBAL_TYPEOF）。
            Err(CompileError::NotDefined { .. }) => {
                let reg = self.alloc_reg();
                self.scopes.symbols.pre_register_global(name, reg);
                self.scopes.builtin_reg_map.push((name.to_string(), reg));
                // 内置名（预扫描阶段在空符号表上登记）不是用户未声明读，不标记——
                // 否则内置标识符读取全部改走 LOAD_GLOBAL（热路径退化 + 槽位被修剪）。
                if !Self::is_known_builtin(name) {
                    self.bindings.implicit_global_reads.insert(reg);
                }
                Ok(reg)
            }
            Err(err) => Err(err),
        }
    }

    pub(crate) fn lookup_or_global(&mut self, name: &str) -> u32 {
        if let Some(reg) = self.scopes.symbols.lookup_any(name) {
            return reg;
        }
        let reg = self.alloc_reg();
        // 未声明标识符写：登记全局作用域绑定，记录寄存器供写调用点补全局对象属性
        // 写（sloppy）或抛 ReferenceError（strict）。
        self.bindings.implicit_global_writes.insert(reg);
        self.scopes.symbols.lookup_or_global(name, reg)
    }

    /// 寄存器是否承载未声明标识符的全局槽（写调用点据此补全局对象属性写或抛
    /// ReferenceError）。读写两个登记集合取并：未声明名谁先引用谁登记，读侧登记
    /// （LOAD_GLOBAL 槽）与写侧登记同属一个全局槽，写都必须穿透到全局对象。
    pub(crate) fn is_implicit_global_reg(&self, reg: u32) -> bool {
        self.bindings.implicit_global_writes.contains(&reg) || self.bindings.implicit_global_reads.contains(&reg)
    }

    /// 名字在当前作用域链内是否存在真实词法绑定（排除隐式全局登记），命中时返回其寄存器。
    ///
    /// 未声明名的隐式全局登记（写侧 `lookup_or_global`、读侧 `lookup_or_builtin` 经
    /// `pre_register_global`）会在全局作用域插入占位绑定，使 `lookup_any_binding` 按名
    /// 命中；但它不是词法声明。捕获名退出作用域后若曾被登记为隐式全局，按名命中会
    /// 误读残留 cell——捕获 cell 的可见性判定统一经本入口。
    pub(crate) fn visible_binding_reg(&self, name: &str) -> Option<u32> {
        let (binding, _) = self.scopes.symbols.lookup_any_binding(name)?;
        (!self.is_implicit_global_reg(binding.reg)).then_some(binding.reg)
    }

    /// 解析点 cell 索引与绑定寄存器：名字当前可见（真实词法绑定、非隐式全局
    /// 登记）时返回 (cell_idx, binding_reg)。索引优先取绑定自身字段（函数级
    /// 回填与块级追加的真源），绑定未分配索引时回退捕获映射（for 头覆盖 /
    /// catch 参数等容器面，后续子任务逐面收编）。块级遮蔽绑定在块退出后不可
    /// 解析，返回 None（落全局解析），不得按名误读已失效 cell。tier 绑定
    /// （scope 0 顶层 var/函数）的全局对象属性是唯一存储，不建 cell；映射中
    /// 被同名块级绑定保留的 entry 不属该 tier 绑定，回退不得命中——for 头
    /// 前向名除外（头绑定未 declare，映射值是 ForHeadEnv 的 TDZ 索引）。
    pub(crate) fn visible_cell(&self, name: &str) -> Option<(u8, u32)> {
        let (binding, scope_idx) = self.scopes.symbols.lookup_any_binding(name)?;
        if self.is_implicit_global_reg(binding.reg) {
            return None;
        }
        // for 头前向名（C 风格 for 头 pending / for-in/for-of env）读 TDZ cell：
        // 头绑定未 declare，按名回查命中外层同名 tier 绑定，映射回退须放行以命中
        // ForHeadEnv 覆盖的 TDZ 索引。
        let is_for_head =
            self.decl.pending_for_head_names.contains(name) || self.decl.for_head_env_names.contains(name);
        let is_tier_binding = scope_idx == 0 && self.decl.global_tier_names.contains(name);
        let idx = binding.cell_idx.or_else(|| {
            if is_tier_binding && !is_for_head {
                None
            } else {
                self.bindings.captured_bindings.get(name).copied()
            }
        })?;
        Some((idx, binding.reg))
    }

    /// 设置捕获集并同步 cell 索引计数器：映射值为 0..n-1 的名字排序索引，
    /// 计数器自 n 起保证后续追加（块级预声明 / 合成 cell）不与既有索引碰撞。
    pub(crate) fn set_captured_bindings(&mut self, map: BTreeMap<String, u8>) {
        self.bindings.next_cell_idx = map.len() as u8;
        self.bindings.captured_bindings = map;
    }

    /// 分配一个新 cell 索引：取当前计数器值并递增。块级遮蔽绑定预声明追加、
    /// catch 参数就地声明与合成 cell 共用，分配序由发射序决定，跨 run 稳定。
    pub(crate) fn alloc_cell_idx(&mut self) -> u8 {
        let idx = self.bindings.next_cell_idx;
        self.bindings.next_cell_idx = self.bindings.next_cell_idx.saturating_add(1);
        idx
    }

    /// 声明点 cell 索引解析：索引按绑定实例取（绑定自身字段是真源）。绑定未分配
    /// 索引时，词法循环头名（ForHeadEnv 覆盖捕获映射）走映射回退；最内层为块
    /// 作用域的就地声明（catch 参数）现场追加新索引并写回绑定，与函数级同名
    /// 绑定的名字排序索引区分。头名判定按作用域深度门控：仅 for 语句自身作用域
    /// 的声明点是头绑定本身（走映射回退）；体内嵌套作用域的同名就地声明（catch
    /// 参数）不属头绑定，走块级追加臂取独立索引，不共用头 cell。名字不可见（隐式
    /// 全局登记）或不在捕获集时返回 None，调用方落 with/全局臂。顶层 tier 名
    /// （顶层 var/函数）的全局对象属性是唯一存储，不建 cell，返回 None。
    ///
    /// # 副作用
    /// - 就地追加臂写回绑定 cell 索引并递增计数器；指令流不改动。
    pub(crate) fn resolve_bind_cell_idx(&mut self, name: &str) -> Option<u8> {
        let (existing, is_implicit, block_scope, for_head, is_tier) = {
            let symbols = &self.scopes.symbols;
            let (binding, scope_idx) = symbols.lookup_any_binding(name)?;
            (
                binding.cell_idx,
                self.is_implicit_global_reg(binding.reg),
                symbols.scopes.last().is_some_and(|s| s.kind == ScopeKind::BlockScope),
                self.decl.for_head_env_names.contains(name) && self.decl.for_head_depth == Some(symbols.scopes.len()),
                self.is_global_scope && self.decl.global_tier_names.contains(name) && scope_idx == 0,
            )
        };
        if is_implicit {
            return None;
        }
        if let Some(idx) = existing {
            return Some(idx);
        }
        if is_tier {
            return None;
        }
        let base = *self.bindings.captured_bindings.get(name)?;
        if block_scope && !for_head {
            let fresh = self.alloc_cell_idx();
            self.set_binding_cell_idx(name, fresh);
            Some(fresh)
        } else {
            Some(base)
        }
    }

    /// 给最内层同名可见绑定写入 cell 索引（委托符号表）。
    pub(crate) fn set_binding_cell_idx(&mut self, name: &str, idx: u8) {
        self.scopes.symbols.set_binding_cell_idx(name, idx);
    }

    /// 函数级绑定 cell 索引回填：捕获集（名字排序分配）的索引写入对应绑定
    /// 实例，使解析点按绑定身份取索引。预声明完成后调用，函数级绑定（参数 /
    /// var / 直接子级词法 / 块级函数外层 var / arguments）此时已齐。顶层 tier
    /// 名（顶层 var/函数）的全局对象属性是唯一存储，不回填 cell 索引。
    pub(crate) fn backfill_captured_cell_idxs(&mut self) {
        let entries: Vec<(String, u8)> = self
            .bindings
            .captured_bindings
            .iter()
            .filter(|(name, _)| !(self.is_global_scope && self.decl.global_tier_names.contains(*name)))
            .map(|(name, &idx)| (name.clone(), idx))
            .collect();
        for (name, idx) in entries {
            self.set_binding_cell_idx(&name, idx);
        }
    }

    pub(crate) fn lookup_const_flag(&self, name: &str) -> bool {
        // upvalue 捕获的 const：子 ctx 符号表不含父函数作用域绑定，查快照标志。
        self.scopes.symbols.lookup_is_const(name) || self.bindings.upvalue_const_flags.contains(name)
    }

    /// 写路径 non_writable 守卫查询：名字是否为函数名不可写绑定（本作用域或 upvalue 捕获）。
    pub(crate) fn lookup_non_writable_flag(&self, name: &str) -> bool {
        // upvalue 捕获的函数名：子 ctx 符号表不含父函数作用域绑定，查快照标志。
        self.scopes.symbols.lookup_non_writable(name) || self.bindings.upvalue_non_writable_flags.contains(name)
    }

    pub(crate) fn init_var(&mut self, name: &str) {
        self.scopes.symbols.init_var(name);
    }

    /// 声明本地名为源绑定活引用的别名（模块自导入）：槽位复用源寄存器，
    /// TDZ/提升/活值/不可变全部委托源绑定。
    pub(crate) fn add_alias(&mut self, local: &str, source: &str) -> Result<(), CompileError> {
        self.scopes.symbols.add_alias(local, source)
    }

    pub(crate) fn next_label_id(&mut self) -> u32 {
        let id = self.labels.label_counter;
        self.labels.label_counter += 1;
        id
    }

    /// 打开一个循环并返回其出口结果寄存器：就地分配并初始化为 undefined
    /// （覆盖零迭代路径，缺初始化则 `for(;;false;)` 形读垃圾泄漏前值）。
    /// 调用点须先于循环头标签落位：初始化指令随调用点发射，落在回边内会每
    /// 迭代重置出口值。
    pub(crate) fn push_loop(&mut self, break_label: LabelId, continue_label: LabelId, kind: LoopKind) -> u32 {
        let fd = self.labels.finally_depth;
        // 深度计数先递增再快照：条目记录"打开后（含自身）"的深度，与
        // take_pending_loop_labels 的标签作用域快照一致，逃出计数才能对齐。
        if kind.is_for_of() {
            self.labels.for_of_depth += 1;
        }
        if kind.is_for_in() {
            self.labels.for_in_depth += 1;
        }
        let fod = self.labels.for_of_depth;
        let fid = self.labels.for_in_depth;
        let dd = self.labels.dispose_depth;
        let v_reg = self.alloc_reg();
        let undef_idx = self.add_constant(Constant::Undefined);
        self.inst(Inst::load_const(Operand::Reg(v_reg), undef_idx));
        // 循环对携值解析可见：出口目标帧与循环栈压弹配对，跨内层循环的标签
        // break/continue 据此解析到本循环的出口值。
        self.push_completion_target(v_reg);
        self.labels.loop_stack.push(LoopEntry {
            break_label,
            continue_label,
            finally_depth_at_open: fd,
            for_of_depth_at_open: fod,
            for_in_depth_at_open: fid,
            dispose_depth_at_open: dd,
            kind,
            v_reg,
        });
        v_reg
    }

    pub(crate) fn pop_loop(&mut self) {
        self.pop_completion_target();
        if let Some(entry) = self.labels.loop_stack.pop() {
            if entry.kind.is_for_of() {
                self.labels.for_of_depth -= 1;
            }
            if entry.kind.is_for_in() {
                self.labels.for_in_depth -= 1;
            }
        }
    }

    pub(crate) fn current_loop(&self) -> Option<&LoopEntry> {
        self.labels.loop_stack.last()
    }

    pub(crate) fn push_switch(&mut self, break_label: LabelId, result_reg: u32) {
        let fd = self.labels.finally_depth;
        let fod = self.labels.for_of_depth;
        let fid = self.labels.for_in_depth;
        let dd = self.labels.dispose_depth;
        self.labels.switch_stack.push(SwitchEntry {
            break_label,
            finally_depth_at_open: fd,
            for_of_depth_at_open: fod,
            for_in_depth_at_open: fid,
            dispose_depth_at_open: dd,
            result_reg,
        });
    }

    pub(crate) fn pop_switch(&mut self) {
        self.labels.switch_stack.pop();
    }

    pub(crate) fn current_switch(&self) -> Option<&SwitchEntry> {
        self.labels.switch_stack.last()
    }

    /// 压一个语句列表累积帧：列表内每条非空语句经 `set_completion_last` 记
    /// 最后非空值寄存器（空语句不覆写，规范 `UpdateEmpty` 的「非空才覆写」）。
    pub(crate) fn push_completion_list(&mut self) {
        self.control_flow.completion_frames.push(CompletionFrame::List { last: None });
    }

    pub(crate) fn pop_completion_list(&mut self) {
        debug_assert!(matches!(self.control_flow.completion_frames.last(), Some(CompletionFrame::List { .. })));
        self.control_flow.completion_frames.pop();
    }

    /// 记栈顶列表帧的最后非空语句寄存器（调用点须刚压过列表帧）。
    pub(crate) fn set_completion_last(&mut self, reg: u32) {
        if let CompletionFrame::List { last } = self
            .control_flow
            .completion_frames
            .last_mut()
            .expect("完成值帧栈顶为语句列表帧")
        {
            *last = Some(reg);
        }
    }

    /// 只读查询嵌套标签出口寄存器初值：自栈顶向下，首个非空列表帧取该帧寄存器；
    /// 空列表帧继续外扩（外层列表累积值仍可见）；边界帧阻断（支臂/with 体无列表
    /// 语义，物化 undefined）；出口目标帧取该帧寄存器（循环/switch 出口已携累积值）。
    /// 无列表帧则 None，调用方物化 undefined。
    pub(crate) fn completion_list_last(&self) -> Option<u32> {
        for frame in self.control_flow.completion_frames.iter().rev() {
            match frame {
                CompletionFrame::List { last: Some(r) } => return Some(*r),
                CompletionFrame::List { last: None } => {}
                CompletionFrame::Boundary => return None,
                CompletionFrame::Target { v_reg } => return Some(*v_reg),
            }
        }
        None
    }

    /// 压一个边界帧（`UpdateEmpty(_, undefined)` 站点：if 支臂 / with 体）：
    /// break/continue 携值解析撞它物化 undefined。
    pub(crate) fn push_completion_boundary(&mut self) {
        self.control_flow.completion_frames.push(CompletionFrame::Boundary);
    }

    pub(crate) fn pop_completion_boundary(&mut self) {
        debug_assert!(matches!(self.control_flow.completion_frames.last(), Some(CompletionFrame::Boundary)));
        self.control_flow.completion_frames.pop();
    }

    /// 压一个出口目标帧：break/continue 携值写入该寄存器，空携值保持其原值。
    pub(crate) fn push_completion_target(&mut self, v_reg: u32) {
        self.control_flow.completion_frames.push(CompletionFrame::Target { v_reg });
    }

    pub(crate) fn pop_completion_target(&mut self) {
        debug_assert!(matches!(self.control_flow.completion_frames.last(), Some(CompletionFrame::Target { .. })));
        self.control_flow.completion_frames.pop();
    }

    /// 解析 break/continue 的携值：自栈顶向目标帧走，首个非空列表帧取
    /// `Value(r)`，撞边界帧取 `Undefined`，首个目标帧——与 `target_v_reg`
    /// 相等（本跳转自身目标）取 `Empty`（不写，目标寄存器保持既有累积值，
    /// 规范 `UpdateEmpty(break, iterationResult)` 等义），为内层非目标帧
    /// （labeled break 穿内层循环）取 `Value(该帧寄存器)`。
    pub(crate) fn resolve_completion_carry(&self, target_v_reg: u32) -> CompletionCarry {
        for frame in self.control_flow.completion_frames.iter().rev() {
            match frame {
                CompletionFrame::List { last: Some(r) } => return CompletionCarry::Value(*r),
                CompletionFrame::List { last: None } => {}
                CompletionFrame::Boundary => return CompletionCarry::Undefined,
                CompletionFrame::Target { v_reg } => {
                    return if *v_reg == target_v_reg {
                        CompletionCarry::Empty
                    } else {
                        CompletionCarry::Value(*v_reg)
                    };
                }
            }
        }
        CompletionCarry::Empty
    }

    /// 进入/离开一个 try/finally 域：break/continue 跨越 finally 计数用。
    pub(crate) fn push_finally_domain(&mut self) {
        self.labels.finally_depth += 1;
    }

    pub(crate) fn pop_finally_domain(&mut self) {
        self.labels.finally_depth -= 1;
    }

    /// 发 DISPOSE_MARK：作用域入口登记释放栈水位，dispose_depth 递增。
    ///
    /// # 边界与前提
    /// - 与 `emit_dispose_pop` 成对；编译期不变式是函数体收尾 dispose_depth 归零
    ///   （`assemble_ir` 前 debug_assert 校验）。
    pub(crate) fn emit_dispose_mark(&mut self) {
        self.inst(Inst::new(OpCode::DISPOSE_MARK, Operand::None, Operand::None, Operand::None));
        self.labels.dispose_depth += 1;
    }

    /// 发 DISPOSE_POP：作用域出口逆序释放水位以上资源，dispose_depth 递减。
    pub(crate) fn emit_dispose_pop(&mut self) {
        self.inst(Inst::new(OpCode::DISPOSE_POP, Operand::None, Operand::None, Operand::None));
        self.labels.dispose_depth -= 1;
    }

    /// 记录一个纯 catch handler 打开（对应 emit try_begin 后的运行时 TRY_BEGIN）。
    pub(crate) fn push_open_catch_handler(&mut self) {
        self.control_flow.open_try_handlers.push(true);
    }

    /// 记录一个 finally handler 打开（对应 emit try_finally_begin 后的运行时
    /// TRY_FINALLY_BEGIN）。
    pub(crate) fn push_open_finally_handler(&mut self) {
        self.control_flow.open_try_handlers.push(false);
    }

    /// 弹出最近打开的 handler（对应 emit 的 TRY_END / TRY_FINALLY_END）。
    pub(crate) fn pop_open_try_handler(&mut self) {
        self.control_flow.open_try_handlers.pop();
    }

    /// 栈顶连续打开的纯 catch handler 数（遇 finally handler 即停）。
    /// return 逃出本函数时，这些 handler 可由 TRY_END 直接从栈顶弹出；
    /// finally 之下的 catch 无法经 TRY_END 弹出，交给运行时统一清理。
    pub(crate) fn top_open_catch_handlers(&self) -> usize {
        self.control_flow
            .open_try_handlers
            .iter()
            .rev()
            .take_while(|&&is_catch| is_catch)
            .count()
    }

    pub(crate) fn push_label_scope(
        &mut self, name: &str, break_label: LabelId, continue_label: Option<LabelId>, completion_reg: Option<u32>,
    ) -> Result<(), CompileError> {
        if self.labels.label_scopes.iter().any(|s| s.name == name) {
            return Err(CompileError::Unsupported {
                detail: format!("SyntaxError: Label '{name}' has already been declared"),
            });
        }
        let fd = self.labels.finally_depth;
        let fod = self.labels.for_of_depth;
        let fid = self.labels.for_in_depth;
        let dd = self.labels.dispose_depth;
        self.labels.label_scopes.push(LabelScope {
            name: name.to_string(),
            break_label,
            continue_label,
            finally_depth_at_open: fd,
            for_of_depth_at_open: fod,
            for_in_depth_at_open: fid,
            dispose_depth_at_open: dd,
            completion_reg,
        });
        Ok(())
    }

    pub(crate) fn pop_label_scope(&mut self) {
        self.labels.label_scopes.pop();
    }

    pub(crate) fn find_label(&self, name: &str) -> Option<&LabelScope> {
        self.labels.label_scopes.iter().rev().find(|s| s.name == name)
    }

    /// 登记一个待绑定标签名：该标签将作为下一个 emit 的循环（标签语句体）的
    /// continue 目标。活动集合与待绑定集合中出现重名报错。
    pub(crate) fn queue_loop_label(&mut self, name: &str) -> Result<(), CompileError> {
        if self.labels.label_scopes.iter().any(|s| s.name == name)
            || self.labels.pending_loop_labels.iter().any(|n| n == name)
        {
            return Err(CompileError::Unsupported {
                detail: format!("SyntaxError: Label '{name}' has already been declared"),
            });
        }
        self.labels.pending_loop_labels.push(name.to_string());
        Ok(())
    }

    /// 把待绑定标签名落地为活动标签作用域，绑定到本次循环的 break/continue 目标
    /// 与出口结果寄存器。返回压入的作用域个数（供事后对称弹出）。
    pub(crate) fn take_pending_loop_labels(
        &mut self, break_label: LabelId, continue_label: LabelId, completion_reg: u32,
    ) -> usize {
        let names = std::mem::take(&mut self.labels.pending_loop_labels);
        let count = names.len();
        let fd = self.labels.finally_depth;
        let fod = self.labels.for_of_depth;
        let fid = self.labels.for_in_depth;
        let dd = self.labels.dispose_depth;
        for name in names {
            self.labels.label_scopes.push(LabelScope {
                name,
                break_label,
                continue_label: Some(continue_label),
                finally_depth_at_open: fd,
                for_of_depth_at_open: fod,
                for_in_depth_at_open: fid,
                dispose_depth_at_open: dd,
                completion_reg: Some(completion_reg),
            });
        }
        count
    }

    pub(crate) fn pop_label_scopes(&mut self, n: usize) {
        for _ in 0..n {
            self.labels.label_scopes.pop();
        }
    }

    pub(crate) fn is_builtin(&self, name: &str) -> bool {
        self.scopes.builtin_reg_map.iter().any(|(n, _)| n == name)
    }

    /// 内置名是否被局部声明遮蔽（`var parseInt = ...` 等）。
    /// builtin_reg_map 记录的是全局内置槽；若该名在静态作用域另有绑定，则调用应解析局部。
    pub(crate) fn is_local_shadowing_builtin(&self, name: &str) -> bool {
        if let Some(reg) = self.scopes.symbols.lookup_any(name) {
            let is_builtin_slot = self.scopes.builtin_reg_map.iter().any(|(n, r)| n == name && *r == reg);
            return !is_builtin_slot;
        }
        false
    }

    /// 名字是否解析到全局内置槽：builtin_reg_map 登记（预注册镜像槽），或绑定
    /// 落全局作用域（scope 0，顶层 var 预声明/隐式全局，含继承的全局槽）。局部
    /// var/let/参数遮蔽同名时解析到局部寄存器/局部作用域，两条件均不命中。
    /// scope 0 臂拒词法绑定：顶层 let/const/class/导入绑定遮蔽同名全局属性，
    /// 值存储是其自身槽位，写不落全局对象。
    fn resolves_to_global_builtin_slot(&self, name: &str, reg: u32) -> bool {
        if self.scopes.builtin_reg_map.iter().any(|(n, r)| n == name && *r == reg) {
            return true;
        }
        matches!(self.scopes.symbols.lookup_any_binding(name), Some((binding, 0)) if !binding.lexical)
    }

    /// 名字是否解析到顶层词法绑定（全局词法环境）：scope 0 的 let/const/class/
    /// 导入绑定。顶层词法绑定的值存储是全局词法环境记录（镜像），所有写路径
    /// （声明/赋值/复合/逻辑/update/解构）须同步镜像，否则跨脚本（间接 eval）
    /// 读经镜像见陈旧值。块级词法（scope >0）与顶层 var/隐式全局（lexical 不置位）
    /// 不属全局词法环境，不写镜像。
    pub(crate) fn is_global_lexical_binding(&self, name: &str) -> bool {
        matches!(self.scopes.symbols.lookup_any_binding(name), Some((binding, 0)) if binding.lexical)
    }

    /// 写目标是否为只读全局内置（undefined/NaN/Infinity 的全局绑定——全局对象上
    /// 数据属性 {writable:false, configurable:false}，put 永不成功）。名字在只读
    /// 名单内且解析到全局内置槽；声明臂与赋值臂共用本谓词。
    pub(crate) fn targets_readonly_builtin(&self, name: &str, reg: u32) -> bool {
        NON_WRITABLE_GLOBAL_BUILTINS.contains(&name) && self.resolves_to_global_builtin_slot(name, reg)
    }

    /// eval 自身声明名的本地落点判定：eval 脚本顶层 var/函数声明名，且 eval 帧的
    /// 声明落点是本地——严格 eval 落自身声明式环境（PerformEval 的 variableEnv），
    /// sloppy 带环境 eval 落环境对象与 overlay。命中时撞全局内置名不抛
    /// TypeError、赋值与声明写都不落全局对象、读命中本地槽。sloppy 无环境 eval
    /// 的声明落全局对象（V8 全局语义），不命中。
    pub(crate) fn is_eval_local_binding(&self, name: &str) -> bool {
        self.is_eval_script
            && (self.is_strict || self.is_eval_script_with_env)
            && self.decl.eval_local_var_names.contains(name)
    }

    /// 带环境 sloppy eval 的 varEnv 驻留名判定：最内层可见绑定为非词法绑定
    /// （顶层 var/函数声明、泄漏块函数名、块级 var），名字住调用方变量环境
    /// （node 的 varEnv），赋值须写回调用方。未声明名也判真（隐式全局臂由
    /// 调用点另行排除）。eval 自身词法绑定（顶层与块级 let/const/class）属
    /// eval 自身声明式环境，调用方不可见，判假。严格性看环境通道所属 eval 帧：
    /// 严格 eval 帧恒假（var 绑定局部）；sloppy eval 帧内的严格嵌套闭包判真
    /// （node 口径，嵌套帧自身指令不改变环境通道落点）。无环境 eval 恒假。
    pub(crate) fn is_eval_env_resident_name(&self, name: &str) -> bool {
        self.is_eval_script_with_env
            && !(self.is_strict && self.eval_env_frame_strict)
            && !self
                .scopes
                .symbols
                .lookup_any_binding(name)
                .map(|(binding, _)| binding.lexical)
                .unwrap_or(false)
    }

    /// 写目标是否为可写全局内置（全局对象上数据属性 {writable:true,
    /// configurable:true}）。标识符写须双写镜像槽 + 全局对象属性，否则裸读
    /// （镜像）与 globalThis 反射（属性）失步。
    pub(crate) fn targets_writable_builtin(&self, name: &str, reg: u32) -> bool {
        Self::is_writable_builtin_global(name) && self.resolves_to_global_builtin_slot(name, reg)
    }

    /// 规范可写全局名：BUILTIN_GLOBALS 减只读三常量集——11 个 w:true 函数、
    /// 48 个构造器/命名空间、globalThis 与宿主名，描述符皆
    /// {writable:true, enumerable:false, configurable:true}。
    pub(crate) fn is_writable_builtin_global(name: &str) -> bool {
        BUILTIN_GLOBALS.contains(&name) && !NON_WRITABLE_GLOBAL_BUILTINS.contains(&name)
    }

    /// 可删除全局内置名：可写全局名再除宿主名 $262（harness 全局
    /// {configurable:false}，删除会破坏宿主面）——自只读/可写单一真源派生，
    /// 不另立名单。余名描述符皆 {writable:true, configurable:true}，delete
    /// 真删且返 true。
    pub(crate) fn is_deletable_global_builtin(name: &str) -> bool {
        Self::is_writable_builtin_global(name) && name != "$262"
    }

    /// delete 标识符是否解析到可删除的全局内置镜像槽：名可删（上谓词）且预注册
    /// 镜像槽在册时返回槽寄存器。局部 var/let/参数遮蔽同名时该名不注册镜像槽
    /// （预扫描解析到局部绑定），不命中；槽值在 run/帧入口由全局属性预载。
    pub(crate) fn global_builtin_delete_slot(&self, name: &str) -> Option<u32> {
        if !Self::is_deletable_global_builtin(name) {
            return None;
        }
        self.scopes.builtin_reg_map.iter().find(|(n, _)| n == name).map(|(_, r)| *r)
    }

    pub(crate) fn is_known_builtin(name: &str) -> bool {
        BUILTIN_GLOBALS.contains(&name)
    }

    /// 规范不可声明的全局名：只读三常量（全局对象上数据属性
    /// {writable:false, configurable:false}）——顶层块级函数名仅这一面不建
    /// 外层绑定、不求值写回（sloppy put 永不成功，跳过与执行等价）；其余
    /// 已知 builtin（parseInt 等）属性可配置，可声明（求值期覆写全局属性）。
    pub(crate) fn is_non_writable_global_builtin(name: &str) -> bool {
        NON_WRITABLE_GLOBAL_BUILTINS.contains(&name)
    }

    /// 早期错误跳过谓词（Annex B.3.3.3 对 EvalDeclarationInstantiation 的增补）：
    /// sloppy eval 代码内块函数声明的名若与同树词法声明/形参同名，替换为变量
    /// 语句即产生早期错误，规范不为其建任何绑定——函数体只求值副作用，不写块
    /// Let、不写外层 var、不写全局对象属性。预声明门与存储臂共用本谓词。
    pub(crate) fn is_eval_early_error_suppressed(&self, name: &str) -> bool {
        self.is_eval_script && !self.is_strict && self.decl.block_fn_suppressed.contains(name)
    }

    /// 位置词法压掉谓词（门控用）：自内向外扫全作用域栈，命中 lexical 为真的
    /// 同名绑定即判被词法压掉。门控期最内层作用域只含函数预声明自建绑定与
    /// 先前 case 已预声明的词法绑定（本源列表词法名尚未预声明，由携带集覆盖）；
    /// 自建绑定引起的命中不构成误判——承载检查先于本谓词，无承载时源词法必在
    /// 作用域链上。形参以 var kind 声明不在本谓词视野，形参半边由 `param_names`
    /// 单独承担。
    pub(crate) fn has_lexical_binding_in_scopes(&self, name: &str) -> bool {
        self.scopes
            .symbols
            .scopes
            .iter()
            .rev()
            .any(|scope| scope.bindings.get(name).is_some_and(|b| b.lexical))
    }

    /// 位置词法压掉谓词（写回用）：只扫最内层之外的祖先作用域链。最内层作用域
    /// 在写回期含声明自身的块级绑定（不是压掉源）与同列表词法名（无承载时写回
    /// 本就是空操作），故排除。
    pub(crate) fn has_lexical_binding_in_enclosing_scopes(&self, name: &str) -> bool {
        let scopes = &self.scopes.symbols.scopes;
        scopes[..scopes.len().saturating_sub(1)]
            .iter()
            .rev()
            .any(|scope| scope.bindings.get(name).is_some_and(|b| b.lexical))
    }

    /// 进入 with 层：取环境标识、记录对象寄存器与环境 cell 索引及来源深度，
    /// 供动态标识符解析与闭包捕获合成名。depth 由调用方给出：真实 with 语句取
    /// 当前作用域深度；eval 帧链预置层取 0（eval 帧顶层声明即自身声明层，
    /// 不被链对象遮蔽）。
    pub(crate) fn push_with(&mut self, obj_reg: u32, cell_idx: u8, depth: usize) {
        let env_id = self.next_with_env_id;
        self.next_with_env_id = self.next_with_env_id.saturating_add(1);
        self.push_with_object_env();
        self.control_flow
            .with_stack
            .push((env_id, WithSrc::Frame { reg: obj_reg }, cell_idx, depth));
    }

    /// 为 with 对象环境分配环境记录，并把当前作用域的父链切到该对象环境。
    fn push_with_object_env(&mut self) {
        let parent = self.scopes.symbols.current_env();
        let env = self.env_records.alloc(EnvKind::Object, Some(parent));
        if let Some(scope) = self.scopes.symbols.scopes.last_mut() {
            scope.env = env;
        }
    }

    /// 以最外层（下标 0）压入 with 层：eval 声明 overlay 专用。overlay 建模调用方
    /// 变量环境——位于调用方全部 with 层之外（node 口径：with 对象遮蔽变量环境名）。
    /// bottom 插入保证 with 语句体的 pop_with 仍弹出自身层（顶层），overlay 不被
    /// 误弹、随帧持久。
    pub(crate) fn push_with_bottom(&mut self, obj_reg: u32, cell_idx: u8, depth: usize) {
        let env_id = self.next_with_env_id;
        self.next_with_env_id = self.next_with_env_id.saturating_add(1);
        self.push_with_object_env();
        self.control_flow
            .with_stack
            .insert(0, (env_id, WithSrc::Frame { reg: obj_reg }, cell_idx, depth));
    }

    /// 离开 with 语句体：弹出对象环境记录，并把当前作用域父链还原到对象环境之外。
    pub(crate) fn pop_with(&mut self) {
        self.control_flow.with_stack.pop();
        let parent = self
            .env_records
            .get(self.scopes.symbols.current_env())
            .and_then(|record| record.parent)
            .unwrap_or(EnvRecordId::ROOT);
        if let Some(scope) = self.scopes.symbols.scopes.last_mut() {
            scope.env = parent;
        }
        self.env_records.pop();
    }

    /// 指定名字是否在 with 语句体**内**（with 打开之后的块作用域）声明。
    /// with 内声明优先于对象属性；with 之前的外层声明被对象遮蔽。
    /// 判定按对象层区间与声明位置分流：
    /// 1) 本帧自声明（下标 >= own_scope_floor）：Frame 层同空间比较下标与深度，
    ///    Upvalue 层整条环境链都在继承对象之前，恒判内部。
    /// 2) 祖先继承名：Frame 层祖先绑定一律排在子帧自开对象之后，判外部；
    ///    Upvalue 层在来源帧空间内比较父帧下标与深度。
    /// 3) 既非自声明也非继承名（内置镜像槽或隐式全局登记）：一律动态。
    pub(crate) fn is_with_internal_binding(&self, name: &str) -> bool {
        let Some(&(_, src, _, depth)) = self.control_flow.with_stack.last() else {
            return false;
        };
        // 1) 本帧自声明：继承拷贝与镜像槽在作用域 0，被 own_scope_floor 排除。
        // 隐式全局登记不算自声明：with 体内未声明名的登记是动态读回退臂的发射副
        // 产物（同名后续读取仍须走环境对象动态路径，不得因登记翻转为静态全局读）。
        if let Some((binding, idx)) = self.scopes.symbols.lookup_any_binding(name) {
            if idx >= self.bindings.own_scope_floor && !self.is_implicit_global_reg(binding.reg) {
                // eval 环境层：eval 自身声明（含作用域 0 的合成形参名与顶层
                // var/let/const）属环境对象**之内**的绑定，一律判内部走静态解析，
                // 不被环境对象属性遮蔽（eval 内声明遮蔽调用方同名绑定）。环境层
                // 深度 0 且无用户作用域，idx >= depth 比较不适用，直接判内部。
                if self.is_eval_script_with_env && matches!(src, WithSrc::Frame { .. }) {
                    return true;
                }
                return match src {
                    WithSrc::Frame { .. } => idx >= depth,
                    WithSrc::Upvalue { .. } => true,
                };
            }
        }
        // 2) 祖先继承名：映射值是它在父帧空间的下标。
        if let Some(&parent_idx) = self.bindings.inherited_outer_names.get(name) {
            return match src {
                WithSrc::Frame { .. } => false,
                WithSrc::Upvalue { .. } => parent_idx >= depth,
            };
        }
        // 3) 内置镜像槽或隐式全局登记：一律动态。
        false
    }

    pub(crate) fn builtin_reg_floor(&self) -> u32 {
        self.scopes
            .builtin_reg_map
            .iter()
            .map(|(_, reg)| reg.saturating_add(1))
            .max()
            .unwrap_or(0)
    }

    /// 直接 eval 脚本的环境对象寄存器：合成形参 `@@env` 的绑定寄存器
    /// （恒 1 号，压帧实参拷贝写入）。未接收环境（间接调用 / 调用方帧不存在）
    /// 时返回 None，自由标识符按原路径解析。嵌套帧优先返回入口物化的专用寄存器
    /// （继承的绑定寄存器在嵌套帧是死寄存器）。
    pub(crate) fn eval_env_reg(&self) -> Option<u32> {
        if !self.is_eval_script_with_env {
            return None;
        }
        if let Some(reg) = self.eval_env_mat_reg {
            return Some(reg);
        }
        let name = self.eval_env_param.as_deref()?;
        self.scopes.symbols.lookup_any(name)
    }

    /// 直接 eval 脚本的 with 链数组寄存器：合成形参 `@@with_chain` 的
    /// 绑定寄存器（恒 2 号，压帧实参拷贝写入）。未携带链（间接调用 / 调用点
    /// with 栈为空）时返回 None，预置跳过。
    pub(crate) fn eval_with_chain_reg(&self) -> Option<u32> {
        let name = self.eval_with_chain_param.as_deref()?;
        self.scopes.symbols.lookup_any(name)
    }

    /// 辅助合成形参寄存器（lex/nodel/const/overlay）统一取值：嵌套帧优先返回
    /// 入口物化寄存器，eval 帧按合成形参名查符号表（恒 4-7 号）。非带环境的
    /// eval 帧返回 None。
    fn eval_aux_reg(&self, mat: Option<u32>, name: &str) -> Option<u32> {
        if let Some(reg) = mat {
            return Some(reg);
        }
        if !self.is_eval_script_with_env {
            return None;
        }
        self.scopes.symbols.lookup_any(name)
    }

    /// lex 名字集寄存器（撞词法检查与快照成员探测的扫描素材）。
    pub(crate) fn eval_lex_reg(&self) -> Option<u32> {
        self.eval_aux_reg(self.eval_lex_mat, crate::EVAL_LEX_PARAM_NAME)
    }

    /// nodel 名字集寄存器（delete 保护探针的扫描素材）。
    pub(crate) fn eval_nodel_reg(&self) -> Option<u32> {
        self.eval_aux_reg(self.eval_nodel_mat, crate::EVAL_NODEL_PARAM_NAME)
    }

    /// const 名映射寄存器（const 写门的命中素材）。
    pub(crate) fn eval_const_reg(&self) -> Option<u32> {
        self.eval_aux_reg(self.eval_const_mat, crate::EVAL_CONST_PARAM_NAME)
    }

    /// overlay 对象寄存器（声明同步写与调用后自由读的命中落点）。
    pub(crate) fn eval_overlay_reg(&self) -> Option<u32> {
        self.eval_aux_reg(self.eval_overlay_mat, crate::EVAL_OVERLAY_PARAM_NAME)
    }

    /// 组装 IRFunction（两出口共用），take 走编译产物状态。
    /// `parent_ctx` 用于补全 upvalue_captures 的 enclosing_reg（父符号表在父 emit 完成后完整）。
    pub(crate) fn assemble_ir(
        &mut self, param_layout: oxide_ir::ParamLayout, parent_ctx: Option<&CompileCtx>,
    ) -> IRFunction {
        // 编译期不变式：每个 DISPOSE_MARK 都有配对的 DISPOSE_POP，函数体收尾
        // 释放作用域全部关闭（早 return 跳过 POP 归穿越面，不在此列）。
        debug_assert!(self.labels.dispose_depth == 0, "函数体收尾释放作用域深度须归零（mark/pop 未配对）");
        let upvalue_captures = self
            .current_upvalue_captures
            .iter()
            .map(|u| {
                let enclosing_reg = parent_ctx
                    .and_then(|p| p.scopes.symbols.lookup_any(u.name.as_str()))
                    .unwrap_or(0);
                UpvalueCapture {
                    name: u.name.clone(),
                    enclosing_reg,
                    cell_idx: u.cell_idx,
                    parent_uv_idx: u.parent_uv_idx,
                }
            })
            .collect();
        // 容量覆盖全部已分配 cell 索引：函数级名字排序索引（映射值 0..n-1）
        // 与追加索引（计数器，块级预声明 / 合成 cell）取较大者加一；别名
        // 捕获合并让多个名字共享同一 cell，下标可重复。
        let cells_needed = self
            .bindings
            .captured_bindings
            .values()
            .copied()
            .max()
            .map_or(0, |m| m.saturating_add(1))
            .max(self.bindings.next_cell_idx);
        // own cell 绑定名表：下标 = cell 下标，值 = 绑定名；合成 cell 与块级
        // 预声明追加无源名，留空串。
        let mut cell_names = vec![String::new(); cells_needed as usize];
        for (name, idx) in &self.bindings.captured_bindings {
            cell_names[*idx as usize] = name.clone();
        }
        let consts = std::mem::take(&mut self.consts);
        IRFunction {
            insts: std::mem::take(&mut self.insts),
            label_pos: std::mem::take(&mut self.labels.label_pos),
            label_count: self.labels.label_counter,
            constants: consts.constants,
            param_layout,
            builtin_reg_map: std::mem::take(&mut self.scopes.builtin_reg_map),
            upvalue_captures,
            cells_needed,
            cell_names,
            n_registers: self.max_regs,
            is_arrow: false,
            is_class_constructor: false,
            is_derived_constructor: false,
            needs_home_object: false,
            is_generator: self.is_generator,
            is_async: self.is_async,
            is_strict: self.is_strict,
            captured_this_const_idx: 0,
            function_name: None,
            function_name_reg: self.bindings.function_name_reg,
            function_length: self.function_length,
            has_simple_params: self.has_simple_params,
            is_top_level: parent_ctx.is_none(),
            const_overflow: consts.const_overflow,
            nested: std::mem::take(&mut self.nested),
        }
    }
}

impl ConstantKey {
    fn from_constant(value: &Constant) -> Option<Self> {
        match value {
            Constant::Number(v) => Some(Self::Number(v.to_bits())),
            Constant::Int(v) => Some(Self::Int(*v)),
            Constant::BigInt(v) => Some(Self::BigInt(v.clone())),
            Constant::String(v) => Some(Self::String(v.clone())),
            Constant::Boolean(v) => Some(Self::Boolean(*v)),
            Constant::Null => Some(Self::Null),
            Constant::Undefined => Some(Self::Undefined),
        }
    }
}
/// 收集块函数名中「至少存在一个未被词法压掉的位置」的名集（位置 = 树根直接子
/// 之外的函数声明出现处：if 支臂、块/循环/catch/标签/with 体、switch case 等）。
///
/// 位置的压掉判据按作用域链求值：名落在树根到该位置之间任一语句列表的直接词法
/// 声明名集内即被压掉（列表词法名含 let/const/class、export 词法变量与类、循环头
/// 词法、解构 catch 参数叶名；绑定标识符 catch 参数按规范例外条款豁免不计）。
/// 词法声明在列表内提升，列表内全部位置见整份列表词法名。树根直接子函数声明是
/// 提升 var 绑定，不属块函数位置，不计入。
///
/// # 步骤
/// 1. 每个语句列表先收集直接词法名并入携带集（携带集自树根逐层下传）。
/// 2. 遇非树根直接子的函数声明，名不在携带集则记入输出集。
/// 3. 嵌套结构按下钻各自携带集递归；循环头词法名并入该循环体的携带集。
///
/// # 边界与前提
/// - 不递归嵌套函数体（独立编译单元）。
/// - 副作用：无（纯收集）。
/// - 注意事项：输出集只作成员判定，迭代序不进任何发射产物。
pub(crate) fn collect_unsuppressed_block_fn_positions(stmts: &[Statement]) -> HashSet<String> {
    let mut out = HashSet::new();
    collect_unsuppressed_positions_impl(stmts, &mut out, &HashSet::new(), true);
    out
}

/// 把一份语句列表直接子语句里的词法声明名并入携带集：非 var 变量声明的绑定叶名，
/// 以及类声明名（含 export 词法变量与导出类）。
///
/// # 边界与前提
/// - 只扫描列表直接子语句，不递归块/控制流体。
/// - 副作用：向 `carried` 写入命中名。
fn collect_direct_lexical_names(stmts: &[Statement], carried: &mut HashSet<String>) {
    for stmt in stmts {
        match stmt {
            Statement::VariableDeclaration(vd) => {
                if !matches!(vd.kind, VariableDeclarationKind::Var) {
                    for d in &vd.declarations {
                        collect_binding_pattern_names(&d.id, carried);
                    }
                }
            }
            Statement::ClassDeclaration(cd) => {
                if let Some(id) = &cd.id {
                    carried.insert(id.name.to_string());
                }
            }
            Statement::ExportNamedDeclaration(exp) => match &exp.declaration {
                Some(oxide_parser::Declaration::VariableDeclaration(vd)) => {
                    if !matches!(vd.kind, VariableDeclarationKind::Var) {
                        for d in &vd.declarations {
                            collect_binding_pattern_names(&d.id, carried);
                        }
                    }
                }
                Some(oxide_parser::Declaration::ClassDeclaration(cd)) => {
                    if let Some(id) = &cd.id {
                        carried.insert(id.name.to_string());
                    }
                }
                _ => {}
            },
            Statement::ExportDefaultDeclaration(exp) => {
                if let oxide_parser::ExportDefaultDeclarationKind::ClassDeclaration(cd) = &exp.declaration {
                    if let Some(id) = &cd.id {
                        carried.insert(id.name.to_string());
                    }
                }
            }
            _ => {}
        }
    }
}

/// 递归实现：`inherited` 为树根到当前列表外侧各层列表词法名的并集，`top` 标记
/// 当前列表是否为树根直接子列表。
fn collect_unsuppressed_positions_impl(
    stmts: &[Statement], out: &mut HashSet<String>, inherited: &HashSet<String>, top: bool,
) {
    // 当前列表直接词法名入携带集：词法声明在列表内提升，列表内全部位置同见。
    let mut carried = inherited.clone();
    collect_direct_lexical_names(stmts, &mut carried);
    for stmt in stmts {
        match stmt {
            Statement::FunctionDeclaration(fd) => {
                if let Some(id) = &fd.id {
                    if !top && !carried.contains(id.name.as_str()) {
                        out.insert(id.name.to_string());
                    }
                }
            }
            Statement::BlockStatement(b) => collect_unsuppressed_positions_impl(&b.body, out, &carried, false),
            Statement::IfStatement(is) => {
                collect_unsuppressed_positions_impl(std::slice::from_ref(&is.consequent), out, &carried, false);
                if let Some(alt) = &is.alternate {
                    collect_unsuppressed_positions_impl(std::slice::from_ref(alt), out, &carried, false);
                }
            }
            Statement::WhileStatement(w) => {
                collect_unsuppressed_positions_impl(std::slice::from_ref(&w.body), out, &carried, false)
            }
            Statement::DoWhileStatement(d) => {
                collect_unsuppressed_positions_impl(std::slice::from_ref(&d.body), out, &carried, false)
            }
            Statement::ForStatement(f) => {
                // 循环头词法名是循环作用域绑定，为循环体位置携带。
                if let Some(oxide_parser::ForStatementInit::VariableDeclaration(vd)) = &f.init {
                    if !matches!(vd.kind, VariableDeclarationKind::Var) {
                        for d in &vd.declarations {
                            collect_binding_pattern_names(&d.id, &mut carried);
                        }
                    }
                }
                collect_unsuppressed_positions_impl(std::slice::from_ref(&f.body), out, &carried, false);
            }
            Statement::ForInStatement(fi) => {
                if let oxide_parser::ForStatementLeft::VariableDeclaration(vd) = &fi.left {
                    if !matches!(vd.kind, VariableDeclarationKind::Var) {
                        collect_for_left_decl_names(&fi.left, &mut carried);
                    }
                }
                collect_unsuppressed_positions_impl(std::slice::from_ref(&fi.body), out, &carried, false);
            }
            Statement::ForOfStatement(fo) => {
                if let oxide_parser::ForStatementLeft::VariableDeclaration(vd) = &fo.left {
                    if !matches!(vd.kind, VariableDeclarationKind::Var) {
                        collect_for_left_decl_names(&fo.left, &mut carried);
                    }
                }
                collect_unsuppressed_positions_impl(std::slice::from_ref(&fo.body), out, &carried, false);
            }
            Statement::SwitchStatement(sw) => {
                // CaseBlock 是单一词法环境：全部 case 的直接词法名互相可见，
                // 先把它们并入携带集副本，再逐 case 下钻；嵌套块词法名不并入。
                let mut carried_case_block = carried.clone();
                for case in &sw.cases {
                    collect_direct_lexical_names(&case.consequent, &mut carried_case_block);
                }
                for case in &sw.cases {
                    collect_unsuppressed_positions_impl(&case.consequent, out, &carried_case_block, false);
                }
            }
            Statement::TryStatement(ts) => {
                collect_unsuppressed_positions_impl(&ts.block.body, out, &carried, false);
                if let Some(h) = &ts.handler {
                    // 解构 catch 参数是 catch 作用域词法绑定；绑定标识符 catch 参数
                    // 按规范例外条款豁免，不入携带集（与抑制集口径一致）。
                    let mut carried_catch = carried.clone();
                    if let Some(param) = &h.param {
                        if !matches!(param.pattern, oxide_parser::BindingPattern::BindingIdentifier(_)) {
                            collect_binding_pattern_names(&param.pattern, &mut carried_catch);
                        }
                    }
                    collect_unsuppressed_positions_impl(&h.body.body, out, &carried_catch, false);
                }
                if let Some(f) = &ts.finalizer {
                    collect_unsuppressed_positions_impl(&f.body, out, &carried, false);
                }
            }
            Statement::LabeledStatement(ls) => {
                collect_unsuppressed_positions_impl(std::slice::from_ref(&ls.body), out, &carried, false)
            }
            Statement::WithStatement(ws) => {
                collect_unsuppressed_positions_impl(std::slice::from_ref(&ws.body), out, &carried, false)
            }
            _ => {}
        }
    }
}
