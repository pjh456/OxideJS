//! oxide_emit：AST → IR 代码生成层（编译管线中段）。
//!
//! 入口 `Emitter::emit_program` 把 parser 产出的 `Program` 编译为分域组合的
//! `IRFunction`（code/data/bindings/builtins/closures/meta/nested），再由
//! `oxide_ir::lower` 降为 bytecode。语法按域拆分：`expr/`、`stmt/`、`class/`、
//! `shared/`；作用域与闭包捕获分析在 emit 前完成，消除符号表时序依赖。

#[macro_use]
mod emit_log;
mod capture;
pub mod class;
mod compile_ctx;
pub mod emit;
pub mod emit_ctx;
mod errors;
pub mod expr;
mod function_body;
pub mod module;
pub mod prepass;
mod program;
pub mod shared;
pub mod stmt;
pub mod symbol_table;

/// 直接 eval 脚本接收调用方词法环境对象的合成形参名：带 `@@` 前缀，
/// 与用户代码标识符不可能冲突，沿 `@@with_` 前缀惯例。恒 1 号寄存器。
pub const EVAL_ENV_PARAM_NAME: &str = "@@env";

/// 直接 eval 脚本接收调用方 with 对象链的合成形参名：链是调用点 with 栈
/// 各层域对象按栈序（最外在前）打包的数组，eval 帧预置时逐元素物化进
/// 环境 cell 压成 with 层。带 `@@` 前缀，与用户代码标识符不可能冲突。
/// 恒 2 号寄存器。
pub const EVAL_WITH_CHAIN_PARAM_NAME: &str = "@@with_chain";

/// 直接 eval 脚本接收词法名集的合成形参名：名字数组（meta[1] 词法数组，
/// 帧头解包），撞词法检查与快照成员探测的线性扫描素材。恒 4 号寄存器。
pub const EVAL_LEX_PARAM_NAME: &str = "@@lex";

/// 直接 eval 脚本接收删除保护名集的合成形参名：名字数组（meta[2] 容器，
/// 帧头解包），delete 探针的线性扫描素材。恒 5 号寄存器。
pub const EVAL_NODEL_PARAM_NAME: &str = "@@nodel";

/// 直接 eval 脚本接收 const 名映射的合成形参名：名 → true 映射对象
/// （meta[3] 映射，帧头解包），const 写门的命中素材。恒 6 号寄存器。
pub const EVAL_CONST_PARAM_NAME: &str = "@@const";

/// 直接 eval 脚本接收声明 overlay 的合成形参名：overlay 对象（meta[4]，
/// 帧头解包），声明同步写与调用后自由读经它命中。恒 7 号寄存器。
pub const EVAL_OVERLAY_PARAM_NAME: &str = "@@overlay";

pub use compile_ctx::CompileCtx;
pub use emit::Emitter;
pub use emit::{is_anonymous_function_definition, is_int_literal, is_side_effect_free};
pub use emit_ctx::LabelScope;
pub use function_body::{ClassElementHooks, FunctionBodyContext, FunctionFlags, ParamSpec};
pub use oxide_bytecode::module::Constant;
pub use oxide_parser::{AssignmentOperator, BinaryOperator, UnaryOperator};
