//! 默认编译服务：串联 `oxide_parser::parse` 与 `Compiler::compile`，
//! parse 错误映射的唯一实现源。

use oxide_bytecode::module::CompiledModule;
use oxide_compiler_api::{CompilerService, ModuleSourceLoader};
use oxide_diag::CompileError;
use oxide_parser::Program;

use crate::compiler::Compiler;

/// 无状态默认编译服务：三方法均无内部可变状态，
/// `Arc<dyn CompilerService>` 可跨线程共享。
pub struct DefaultCompilerService;

impl CompilerService for DefaultCompilerService {
    fn compile_script(&self, source: &str) -> Result<CompiledModule, CompileError> {
        // 线程本地分配器：AST 节点经 oxc bump 分配器分配，编译完成即弃。
        oxide_parser::with_parse_allocator(|allocator| {
            let program = parse_program(allocator, source)?;
            // 动态路径源契约：调用方以源码域转义（`string_forge::source_escape`）
            // 形态传源，故置 source_encoded。
            Compiler::new().with_source_encoded(true).compile(&program)
        })
    }

    fn compile_eval_script(
        &self, source: &str, has_eval_env: bool, with_chain_len: usize, chain_inner: bool, super_derived: bool,
    ) -> Result<CompiledModule, CompileError> {
        oxide_parser::with_parse_allocator(|allocator| {
            let program = parse_program(allocator, source)?;
            // eval 代码是脚本：import/export 声明不得出现（规范 Script 产生式），
            // 按模块解析命中即 SyntaxError（既有包装臂转成 JS 异常）。
            if program.source_type.is_module() {
                return Err(CompileError::Unsupported {
                    detail: "eval code may not contain import or export declarations".to_string(),
                });
            }
            // eval 脚本：顶层 var/function 声明落全局属性 configurable:true；
            // 携带调用方词法环境时声明合成形参接收环境对象；携带调用方 with 链
            // 时声明链合成形参并预置成 with 层。
            Compiler::new()
                .with_eval_script(true)
                .with_eval_env(has_eval_env)
                .with_eval_with_chain(with_chain_len)
                .with_eval_chain_inner(chain_inner)
                .with_eval_super_derived(super_derived)
                .with_source_encoded(true)
                .compile(&program)
        })
    }

    fn compile_module(
        &self, source: &str, module_path: &str, loader: &mut dyn ModuleSourceLoader,
    ) -> Result<CompiledModule, CompileError> {
        // 模块源按磁盘文件读入（非 source_encoded 形态），故不设 source_encoded。
        oxide_parser::with_parse_allocator(|allocator| {
            let program = parse_module_program(allocator, source)?;
            // 适配编译服务 API 加载器到 emit 层加载器（依赖解析回调）。
            let mut emit_loader = EmitLoaderAdapter { inner: loader };
            Compiler::new().compile_module(&program, module_path, &mut emit_loader)
        })
    }
}

/// 按 ES module 文法解析源码，解析错误各条消息换行拼接为单一错误串。
fn parse_module_program<'a>(
    allocator: &'a oxide_parser::Allocator, source: &'a str,
) -> Result<Program<'a>, CompileError> {
    oxide_parser::parse_module(allocator, source).map_err(|errs| CompileError::Unsupported {
        detail: errs.into_iter().map(|e| e.message).collect::<Vec<_>>().join("\n"),
    })
}

/// 把 `oxide_compiler_api` 的模块加载器适配为 `oxide_emit` 的加载器：
/// 依赖解析回调的桥接，导入属性原样转发，模块种类按加载器回传映射。
struct EmitLoaderAdapter<'a> {
    inner: &'a mut dyn ModuleSourceLoader,
}

impl oxide_emit::module::ModuleSourceLoader for EmitLoaderAdapter<'_> {
    fn resolve(
        &mut self, base_dir: &str, specifier: &str, attributes: &[(&str, &str)],
    ) -> Result<oxide_emit::module::ResolvedModule, oxide_diag::CompileError> {
        let (source, path, kind) = self
            .inner
            .resolve_module(base_dir, specifier, attributes)
            .map_err(|err| oxide_diag::CompileError::Unsupported { detail: err.to_string() })?;
        let kind = match kind {
            oxide_compiler_api::ModuleKind::Js => oxide_emit::module::ModuleKind::Js,
            oxide_compiler_api::ModuleKind::Json => oxide_emit::module::ModuleKind::Json,
            oxide_compiler_api::ModuleKind::Text => oxide_emit::module::ModuleKind::Text,
            oxide_compiler_api::ModuleKind::Bytes => oxide_emit::module::ModuleKind::Bytes,
        };
        Ok(oxide_emit::module::ResolvedModule { source, path, kind })
    }
}

/// 解析源码，解析错误各条消息换行拼接为单一错误串。
fn parse_program<'a>(allocator: &'a oxide_parser::Allocator, source: &'a str) -> Result<Program<'a>, CompileError> {
    oxide_parser::parse(allocator, source).map_err(|errs| CompileError::Unsupported {
        detail: errs.into_iter().map(|e| e.message).collect::<Vec<_>>().join("\n"),
    })
}
