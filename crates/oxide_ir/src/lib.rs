//! IR 中间表示：AST→IR→字节码 流水线的程序表示。
//!
//! 单一程序表示，分域组合：
//! - code: 指令流 + label 位置
//! - data: 常量池
//! - bindings: 参数布局
//! - builtins: 内置全局 → 寄存器
//! - closures: 闭包捕获 + cell
//! - meta: 函数元信息 + 溢出证据
//! - nested: 子函数（递归 IR，替代 sub_modules）
//!
//! 分析视图（CFG/LiveInfo/AllocMap）是 pass 输出，不住进 IR。

#[macro_use]
mod ir_log;
pub mod contract;
pub mod inst;
pub mod lower;
pub mod operand;

use oxide_bytecode::module::{Constant, UpvalueCapture};

use crate::inst::Inst;
use crate::operand::Operand;

/// 参数段布局：base 起 count 个寄存器连续（VM 调用契约），RegAlloc 输入。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParamLayout {
    pub base: u32,
    pub count: u32,
}

/// 单函数 IR。分域组合，嵌套封顶两层。
#[derive(Debug, Clone)]
pub struct IRFunction {
    // code 域
    pub insts: Vec<Inst>,
    /// label id → 指令下标。id 连续递增，Vec 索引即 id；写入前须扩容。
    pub label_pos: Vec<Option<usize>>,
    pub label_count: u32,
    // data 域
    pub constants: Vec<Constant>,
    // bindings 域
    pub param_layout: ParamLayout,
    // builtins 域
    pub builtin_reg_map: Vec<(String, u32)>,
    // closures 域
    pub upvalue_captures: Vec<UpvalueCapture>,
    pub cells_needed: u8,
    /// own cell 绑定名表：下标 = cell 下标，值 = 绑定名；未覆盖下标留空串。
    /// 与 `cells_needed` 同容量口径，供运行时 TDZ 消息取名。
    pub cell_names: Vec<String>,
    // meta 域
    pub n_registers: u32,
    pub is_arrow: bool,
    pub is_class_constructor: bool,
    pub is_derived_constructor: bool,
    pub needs_home_object: bool,
    /// 是否为生成器函数体（`function*`）。
    pub is_generator: bool,
    /// 是否为异步函数体（`async function` / async 箭头）。
    pub is_async: bool,
    /// 是否为严格模式函数体（自身 "use strict" directive 或外层严格继承，不可解除）。
    pub is_strict: bool,
    pub captured_this_const_idx: u16,
    pub function_name: Option<String>,
    /// 函数名不可写绑定的寄存器（帧槽写入目标）：压帧时把 callee 函数对象写入该槽。
    /// `None` 表示无名绑定（匿名函数 / 形参或 var 同名抑制 / arguments 特例）。
    pub function_name_reg: Option<u32>,
    /// 函数 `length` 属性值：第一个带默认值/解构默认的形参之前的形参数（rest 不计）。
    pub function_length: u32,
    /// 形参列表是否 simple（全部无初始值标识符且无 rest）：arguments 对象
    /// callee 形态（数据属性 vs 受限访问器）按 strict ‖ !simple 分流。
    pub has_simple_params: bool,
    /// 本函数是否为顶层脚本函数：顶层 STORE_VAR 写全局可观察状态，不可被精确 DCE
    /// 删除；函数内局部 STORE_VAR 才可删。emit 在 assemble_ir 处由
    /// `parent_ctx.is_none()` 填充；nested/手工构造默认 false。
    pub is_top_level: bool,
    pub const_overflow: bool,
    // nested 域
    pub nested: Vec<IRFunction>,
}

impl IRFunction {
    /// 构造空 IRFunction：全域置空/置零，等价于 Default。
    pub fn new() -> Self {
        Self {
            insts: Vec::new(),
            label_pos: Vec::new(),
            label_count: 0,
            constants: Vec::new(),
            param_layout: ParamLayout { base: 0, count: 0 },
            builtin_reg_map: Vec::new(),
            upvalue_captures: Vec::new(),
            cells_needed: 0,
            cell_names: Vec::new(),
            n_registers: 0,
            is_arrow: false,
            is_class_constructor: false,
            is_derived_constructor: false,
            needs_home_object: false,
            is_generator: false,
            is_async: false,
            is_strict: false,
            captured_this_const_idx: 0,
            function_name: None,
            function_name_reg: None,
            function_length: 0,
            has_simple_params: false,
            is_top_level: false,
            const_overflow: false,
            nested: Vec::new(),
        }
    }
}

impl Default for IRFunction {
    fn default() -> Self {
        Self::new()
    }
}

/// 变量槽引用承载的操作数槽：LOAD_VAR 经 a 槽读槽、STORE_VAR 经 rd 槽写槽。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarSlot {
    /// rd 槽（STORE_VAR 写槽）。
    Rd,
    /// a 槽（LOAD_VAR 读槽）。
    A,
}

/// 变量槽引用的槽位归属；非变量指令返回 None。
pub fn var_slot(op: oxide_bytecode::opcode::OpCode) -> Option<VarSlot> {
    use oxide_bytecode::opcode::OpCode;
    match op {
        OpCode::LOAD_VAR => Some(VarSlot::A),
        OpCode::STORE_VAR => Some(VarSlot::Rd),
        _ => None,
    }
}

/// 变量槽引用的可变操作数（RegAlloc 改写用）；非变量指令返回 None。
pub fn var_slot_mut<'a>(
    op: oxide_bytecode::opcode::OpCode, rd: &'a mut Operand, a: &'a mut Operand,
) -> Option<&'a mut Operand> {
    match var_slot(op) {
        Some(VarSlot::A) => Some(a),
        Some(VarSlot::Rd) => Some(rd),
        None => None,
    }
}

/// label 目标位图：`label_pos` 指向的 Inst 下标置真；越界槽防御性忽略
/// （label_pos 由 emit 回填，可能未填或失效）。
pub fn label_targets(f: &IRFunction) -> Vec<bool> {
    let mut targets = vec![false; f.insts.len()];
    for &pos in f.label_pos.iter().flatten() {
        if let Some(slot) = targets.get_mut(pos) {
            *slot = true;
        }
    }
    targets
}
