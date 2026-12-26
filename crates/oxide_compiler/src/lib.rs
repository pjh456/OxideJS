//! oxide_compiler：AST → bytecode 编译入口（编译管线收尾）。
//!
//! `Compiler::compile` 串联 `oxide_emit`（AST → IR）与 `oxide_ir::lower`
//! （IR → bytecode），产出 `CompiledModule`。AST 结构哈希
//! （`structural_hash` / `compiled_module_hash`）供结构相等判断；编译缓存键由
//! `compiled_module_cache_key`（源文本摘要，同键必同模块）计算。

#[macro_use]
pub mod compiler_log;
pub mod compiler;
pub mod compiler_service;
pub mod flatten;
pub mod hash;
pub mod pipeline;

pub use compiler_service::DefaultCompilerService;
