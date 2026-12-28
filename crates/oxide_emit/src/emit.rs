//! emit：AST → IR 代码生成（parse → IR → bytecode 中段）。
//!
//! `Emitter` 提供各语法域的 emit_* 方法；核心状态集中在 `CompileCtx`
//! （见 `compile_ctx.rs`）。产出分域组合的 `IRFunction`，由
//! `oxide_ir::lower` 降为 bytecode。

/// 是否为匿名函数定义（剥括号）：函数/箭头/class 表达式。
pub fn is_anonymous_function_definition(expr: &oxide_parser::Expression) -> bool {
    match expr {
        oxide_parser::Expression::ArrowFunctionExpression(_)
        | oxide_parser::Expression::FunctionExpression(_)
        | oxide_parser::Expression::ClassExpression(_) => true,
        oxide_parser::Expression::ParenthesizedExpression(p) => is_anonymous_function_definition(&p.expression),
        _ => false,
    }
}

/// 常量池项（bytecode module 类型）re-export，供调用方构造常量。
pub use oxide_bytecode::module::Constant;
/// 变量声明种类（var/let/const），re-export 自 parser。
pub use oxide_parser::VariableDeclarationKind;
/// AST 语法树节点与运算符类型，re-export 自 parser。
pub use oxide_parser::{AssignmentOperator, BinaryOperator, Expression, Statement, UnaryOperator};

/// 编译入口。方法按语法域组织在 `impl Emitter` 中。
pub struct Emitter {
    /// 源码是否为 `oxide_types::string_forge::source_escape` 产物
    /// （eval/Function 动态编译）：源文本内的孤立 surrogate 单元 / FFFD 以
    /// `\uXXXX` 转义文本承载（oxc 不可见裸单元——Rust str 无孤立 surrogate，
    /// 转义文本是唯一注入形态），反斜杠原样透传。正则字面量的源文本切片据此
    /// 经 `source_escape_to_key` 还原池键 marker 形态入池（物化时
    /// `decode_key` 还原为原始单元，`.source` 按原始源返回）；静态源切片不含
    /// 注入 marker，走 `pool_key_plain`。
    pub(crate) source_encoded: bool,
    /// 脚本编译的模块规范路径（test262 script 臂等无模块上下文但需 import()
    /// 相对解析的场景）：置位时脚本 ctx 据此取 module_path，import() 的 base_dir
    /// 烤成其父目录的绝对路径。静态脚本与 eval 恒 None。
    pub(crate) script_module_path: Option<String>,
    /// eval 脚本的调用方 with 链长度：调用点 with 栈打包的域对象个数，
    /// 经隐藏实参通道在运行期到达；预置时逐元素物化进环境 cell 压成
    /// with 层。非 eval 脚本与无 with 链的直接 eval 恒 0。
    pub(crate) eval_with_chain_len: usize,
    /// eval 帧链内标记：调用点 with 栈最内层为帧自有 with 语句时为真，with
    /// 对象在调用方帧环境之内，eval 帧环境层压最外（链层最内）；继承层为假
    /// （环境层最内）。由调用点 with 栈形态判定，经环境对象隐藏属性到达
    /// 动态编译入口。
    pub(crate) eval_chain_inner: bool,
    /// eval 帧的派生构造器 super 上下文：调用方帧为派生构造器（含其实例字段
    /// 初始化器）时为真，eval 帧编译期据此放行 super 属性读（`in_derived_constructor`）。
    /// 经调用方帧标志到达动态编译入口。
    pub(crate) eval_super_derived: bool,
}

/// 判断 f64 是否为整数值且在 i32 范围内（整数常量编码用）。
pub fn is_int_literal(value: f64) -> bool {
    value.fract() == 0.0 && value >= i32::MIN as f64 && value <= i32::MAX as f64
}

/// 判断表达式是否无副作用：仅字面量/this/RegExp 读取安全。
/// 逻辑运算符快速路径的"无副作用"判定：左右两侧均安全时右值可急切发射
/// （三操作数 AND/OR/NULLISH 指令）。标识符读可能抛 ReferenceError（未声明名/
/// TDZ），不得判为无副作用，否则左值 falsy 时右值被求值破坏短路。
/// 算术表达式（`1 / a` 等）不得判为无副作用——对象操作数强转（ToNumber 触发
/// valueOf/toString/getter）可能在运行期抛错，急切求值会破坏 `||`/`&&` 短路。
pub fn is_side_effect_free(expr: &Expression) -> bool {
    let mut stack = vec![expr];
    while let Some(expr) = stack.pop() {
        match expr {
            Expression::NumericLiteral(_)
            | Expression::StringLiteral(_)
            | Expression::BooleanLiteral(_)
            | Expression::NullLiteral(_)
            | Expression::RegExpLiteral(_)
            | Expression::ThisExpression(_) => {}
            Expression::ParenthesizedExpression(p) => stack.push(&p.expression),
            _ => return false,
        }
    }
    true
}

impl Emitter {
    /// 构造空 `Emitter`（静态编译口径：源文本为良形 UTF-8，无注入 marker）。
    pub fn new() -> Self {
        Self {
            source_encoded: false,
            script_module_path: None,
            eval_with_chain_len: 0,
            eval_chain_inner: false,
            eval_super_derived: false,
        }
    }

    /// 置位脚本编译的模块规范路径（见 [`Emitter::script_module_path`]）：仅
    /// test262 script 臂等需要 import() 相对解析的调用方经编译器设置。
    pub fn with_script_module_path(mut self, path: Option<String>) -> Self {
        self.script_module_path = path;
        self
    }

    /// 置位编码源口径（见 [`Emitter::source_encoded`]）：仅动态编译入口
    /// （eval / Function 构造器）经编译器设置。
    pub fn with_source_encoded(mut self, enable: bool) -> Self {
        self.source_encoded = enable;
        self
    }

    /// 置位 eval 脚本的调用方 with 链长度（见 [`Emitter::eval_with_chain_len`]）：
    /// 仅 eval 动态编译入口经编译器设置。
    pub fn with_eval_with_chain(mut self, len: usize) -> Self {
        self.eval_with_chain_len = len;
        self
    }

    /// 置位 eval 帧链内标记（见 [`Emitter::eval_chain_inner`]）：仅 eval 动态
    /// 编译入口经编译器设置。
    pub fn with_eval_chain_inner(mut self, inner: bool) -> Self {
        self.eval_chain_inner = inner;
        self
    }

    /// 置位 eval 帧的派生构造器 super 上下文（见 [`Emitter::eval_super_derived`]）：
    /// 仅 eval 动态编译入口经编译器设置。
    pub fn with_eval_super_derived(mut self, derived: bool) -> Self {
        self.eval_super_derived = derived;
        self
    }
}

impl Default for Emitter {
    fn default() -> Self {
        Self::new()
    }
}
