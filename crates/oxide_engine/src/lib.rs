//! oxide_engine：compile+run 便捷层（执行层与入口层之间）。
//!
//! `Engine` 持 `Arc<KernelCore>` + `Arc<VmPool>`，把入口 crate 各自内联装配的
//! 「parse → compile（经 CodeForge 缓存）→ run（经 VmPool 或独立 Vm）」流水线
//! 收口为单一实现源。
//!
//! 关键约定：
//! - 池恒建（`min/max_pool_size` 取自内核配置）；不借池的入口（每测试独立
//!   Vm）付一次可忽略的预热成本，不引入可选池分支。
//! - `compile` / `compile_with` 统一经 CodeForge 缓存；命中返回同一模块
//!   （源文本摘要键，同键必同模块）。
//! - `compile_module_source` 是模块臂：按模块文法解析编译，依赖从磁盘解析，
//!   不经 CodeForge（路径相关的解析结果不被源文本键覆盖）。
//! - `new_vm` 是不经池的独立 Vm；动态编译服务与池内 Vm 同口径注入
//!   （缺省编译服务），调用方无需再注入。

use std::sync::Arc;

use thiserror::Error;

use oxide_bytecode::module::CompiledModule;
use oxide_compiler::compiler::compiled_module_cache_key;
use oxide_compiler::DefaultCompilerService;
use oxide_kernel::kernel::KernelCore;
use oxide_types::object::JsString;
use oxide_vm::vm_pool::VmPool;
use oxide_vm::JsValue;

pub use oxide_compiler::compiler::Compiler;
pub use oxide_emit::module::{ModuleKind, ModuleSourceLoader, ResolvedModule};
pub use oxide_kernel::kernel::KernelConfig;
pub use oxide_vm::vm::Vm;
pub use oxide_vm::vm_pool::VmGuard;

/// 构建关闭寄存器分配的编译器：runner `no_regalloc` 旗标臂的入口。
pub fn no_regalloc_compiler() -> Compiler {
    Compiler::new().with_regalloc(false)
}

/// 模块臂编译错误：解析期与编译期分变体，调用方分别判定。
#[derive(Debug, Error)]
pub enum ModuleCompileError {
    /// 解析期失败：携带首条错误消息。
    #[error("{0}")]
    Parse(String),
    /// 编译期失败：携带编译器错误串。
    #[error("{0}")]
    Compile(String),
}

pub mod format_value;

pub use format_value::format_js_value;

/// 引擎便捷类型：持共享内核与 VM 池，提供 compile / eval / spawn / new_vm 面。
///
/// 入口 crate（CLI、test262 runner）按进程或按 worker 各建一个，经其方法完成
/// parse → compile → run 流水线；同一引擎内全部 Vm 共享同一内核与池。
pub struct Engine {
    kernel: Arc<KernelCore>,
    pool: Arc<VmPool>,
}

impl Engine {
    /// 由内核配置建引擎：`KernelCore::new` 后按配置 `min/max_pool_size` 建池。
    ///
    /// # 边界与前提
    /// - `min_pool_size` 受 `max_pool_size` 钳制（池预热路径同口径）。
    ///
    /// # 副作用
    /// - 初始化日志系统（`KernelCore::new` 内完成，幂等）。
    /// - 同步预热 `min_pool_size` 个 Vm。
    pub fn new(config: KernelConfig) -> Self {
        // 进程级内置注册表注入：builtins spec 表追加 VM 本地集（模块求值辅助、
        // ShadowRealm、Worker、eval 等）后经 runtime_api 静态钩子注册一次。
        if oxide_runtime_api::builtin_registry().is_none() {
            let mut specs = oxide_builtins::builtin_specs::build_builtin_specs::<Vm>().into_specs();
            specs.extend(oxide_vm::bindings::builtin_registry::vm_local_builtin_specs());
            #[cfg(feature = "host")]
            specs.extend(oxide_host::worker_builtin_specs());
            let registry: &'static oxide_runtime_api::BuiltinRegistry =
                Box::leak(Box::new(oxide_runtime_api::BuiltinRegistry::new(specs)));
            oxide_runtime_api::register_builtin_registry(registry);
            oxide_builtins_primitives::register_ta_vtable::<Vm>();
        }
        #[cfg(feature = "host")]
        oxide_host::register_host_hooks();
        let kernel = KernelCore::new(config);
        let pool = VmPool::new(
            Arc::clone(&kernel),
            Arc::new(DefaultCompilerService),
            kernel.config.min_pool_size,
            kernel.config.max_pool_size,
        );
        Self { kernel, pool }
    }

    /// parse + 缺省编译（`Compiler::new()`），经 CodeForge 缓存，返回模块。
    ///
    /// # 边界与前提
    /// - 解析失败返回各条消息换行拼接的单一错误串。
    ///
    /// # 副作用
    /// - 缓存未命中时编译产物写入 CodeForge。
    pub fn compile(&self, source: &str) -> anyhow::Result<Arc<CompiledModule>> {
        self.compile_with(source, &Compiler::new())
    }

    /// parse + 自定义编译器编译，经 CodeForge 缓存，返回模块。
    ///
    /// 供 `no_dce` / `no_regalloc` / `repl_persist` 等旗标面：编译器由调用方
    /// 构造传入，无缺省臂，漏传即旗标失效。
    ///
    /// # 步骤
    /// 1. 线程本地分配器上解析源码为 Program。
    /// 2. 源文本摘要作缓存键，CodeForge 未命中时调给定编译器编译并缓存。
    pub fn compile_with(&self, source: &str, compiler: &Compiler) -> anyhow::Result<Arc<CompiledModule>> {
        oxide_parser::with_parse_allocator(|allocator| {
            let program =
                oxide_parser::parse(allocator, source).map_err(|errs| oxide_diag::CompileError::Unsupported {
                    detail: errs.into_iter().map(|e| e.message).collect::<Vec<_>>().join("\n"),
                })?;

            let hash = compiled_module_cache_key(source);
            let module = self
                .kernel
                .code_forge()
                .get_or_insert_with(hash, || compiler.compile(&program))?;
            Ok(module)
        })
    }

    /// 编译单个 ES module：parse_module + 缺省编译器 `compile_module`。
    ///
    /// 不经 CodeForge 缓存：模块依赖解析随文件路径变化，源文本摘要键会让同源码
    /// 不同路径的模块互相串用产物；入口一次性执行无复用收益。
    ///
    /// # 步骤
    /// 1. 线程本地分配器上按模块文法解析源码（含 import/export）。
    /// 2. 相对依赖按 `module_path` 父目录解析、绝对路径直取，从磁盘读取
    ///    （[`FileModuleLoader`]）；导入属性（json/text/bytes）映射模块种类。
    ///
    /// # 边界与前提
    /// - 模块顶层恒严格：产物 `is_strict` 为真，VM 装载后顶层直接 eval 走
    ///   严格路径（跳过撞词法检查，var 绑定 eval 自身新环境）。
    /// - 解析或编译失败返回各条消息换行拼接的单一错误串。
    pub fn compile_module_source(&self, source: &str, module_path: &str) -> anyhow::Result<Arc<CompiledModule>> {
        oxide_parser::with_parse_allocator(|allocator| {
            let program = oxide_parser::parse_module(allocator, source)
                .map_err(|errs| anyhow::anyhow!(errs.into_iter().map(|e| e.message).collect::<Vec<_>>().join("\n")))?;
            let mut loader = FileModuleLoader;
            let module = Compiler::new().compile_module(&program, module_path, &mut loader)?;
            Ok(Arc::new(module))
        })
    }

    /// 自定义加载器的模块臂编译入口：parse_module + 给定编译器的 `compile_module`，
    /// 不经 CodeForge（同 [`compile_module_source`] 的缓存边界），旗标经编译器传入。
    ///
    /// # 边界与前提
    /// - 解析失败返回 [`ModuleCompileError::Parse`]，携带首条错误消息；编译失败
    ///   返回 [`ModuleCompileError::Compile`]，携带编译器错误串。
    pub fn compile_module_with(
        &self, source: &str, module_path: &str, compiler: &Compiler, loader: &mut dyn ModuleSourceLoader,
    ) -> Result<Arc<CompiledModule>, ModuleCompileError> {
        oxide_parser::with_parse_allocator(|allocator| {
            let program = oxide_parser::parse_module(allocator, source)
                .map_err(|errs| ModuleCompileError::Parse(errs[0].message.clone()))?;
            compiler
                .compile_module(&program, module_path, loader)
                .map(Arc::new)
                .map_err(|e| ModuleCompileError::Compile(e.to_string()))
        })
    }

    /// 编译 + 池借出 Vm 执行，返回完成值（eval 便捷路径）。
    pub fn eval(&self, source: &str) -> anyhow::Result<JsValue> {
        let module = self.compile(source)?;
        let mut guard = self.pool.spawn();
        set_host_worker_slot(guard.vm_mut());
        let value = guard.vm_mut().run(&module)?;
        // guard drop 即 full_reset，回收 session 串；返回的 JsValue 指向 session
        // JsString，不物化即悬垂。字符串结果拷入 leaked JsString 跨过 reset。
        Ok(materialize_eval_result(value))
    }

    /// 池借出 Vm（RAII `VmGuard`，drop 归还池）。
    pub fn spawn(&self) -> VmGuard {
        let mut guard = self.pool.spawn();
        set_host_worker_slot(guard.vm_mut());
        guard
    }

    /// 建独立 Vm（不经池），供常驻 / 每测试独立场景。
    ///
    /// 动态编译服务与池内 Vm 同口径注入（缺省编译服务），调用方无需再注入。
    pub fn new_vm(&self) -> Vm {
        let mut vm = Vm::with_kernel_core(Arc::clone(&self.kernel));
        vm.set_compiler_service(Arc::new(DefaultCompilerService));
        set_host_worker_slot(&mut vm);
        vm
    }

    /// 只读访问共享内核。
    pub fn kernel(&self) -> &Arc<KernelCore> {
        &self.kernel
    }

    /// 只读访问 VM 池。
    pub fn pool(&self) -> &Arc<VmPool> {
        &self.pool
    }
}

/// 注入宿主入口表：host 特性开时注入 `oxide_host` 的 worker、等待者与监听器
/// 实现；关时空操作（mut 借用恒成立，无 host 特性编译不产生 unused mut）。
#[cfg(feature = "host")]
fn set_host_worker_slot(vm: &mut Vm) {
    vm.set_host_worker_slot(oxide_host::host_worker_slot());
    vm.set_host_atomics_slot(oxide_host::host_atomics_slot());
    vm.set_host_event_slot(oxide_host::host_event_slot());
}

#[cfg(not(feature = "host"))]
fn set_host_worker_slot(_vm: &mut Vm) {}

/// eval 完成值物化：guard drop 的 full_reset 回收 session 串，字符串结果指向的
/// session JsString 随之失效。把串载荷拷入 leaked JsString（进程级存活），让返回
/// 的 JsValue 跨过 reset 仍可安全读取。非串结果原样返回。
fn materialize_eval_result(value: JsValue) -> JsValue {
    if !value.is_string() {
        return value;
    }
    let owned = unsafe { (*value.as_string_ptr()).as_lossy_str() }.into_owned();
    let leaked: &'static JsString = Box::leak(Box::new(JsString::new(owned)));
    JsValue::string(leaked)
}

/// 磁盘依赖加载器：绝对说明符（`/` 开头）去掉前导斜杠后直取路径，相对说明符
/// 按 `base_dir`（调用方模块父目录，由 emit 层传入）拼接；导入属性 `type` 映射
/// 模块种类（json/text/bytes，缺省 JS）。bytes 以原始字节读入并按 latin-1 逐字节
/// 编入 source（每字节恰一字符，往返无损）；其余种类按 UTF-8 读文本。
/// 路径不存在或不可读时报错串带说明符。
struct FileModuleLoader;

impl oxide_emit::module::ModuleSourceLoader for FileModuleLoader {
    fn resolve(
        &mut self, base_dir: &str, specifier: &str, attributes: &[(&str, &str)],
    ) -> Result<oxide_emit::module::ResolvedModule, oxide_diag::CompileError> {
        use oxide_emit::module::{ModuleKind, ResolvedModule};
        use std::path::{Path, PathBuf};
        let kind = attributes
            .iter()
            .find(|(k, _)| *k == "type")
            .map(|(_, v)| match *v {
                "json" => ModuleKind::Json,
                "text" => ModuleKind::Text,
                "bytes" => ModuleKind::Bytes,
                _ => ModuleKind::Js,
            })
            .unwrap_or(ModuleKind::Js);
        let full = if specifier.starts_with('/') {
            PathBuf::from(specifier.trim_start_matches('/'))
        } else {
            Path::new(base_dir).join(specifier)
        };
        let canonical = full.canonicalize().map_err(|e| oxide_diag::CompileError::Unsupported {
            detail: format!("cannot resolve module {specifier}: {e}"),
        })?;
        let content = if kind == ModuleKind::Bytes {
            let bytes = std::fs::read(&canonical).map_err(|e| oxide_diag::CompileError::Unsupported {
                detail: format!("cannot read module {specifier}: {e}"),
            })?;
            bytes.iter().map(|&b| char::from(b)).collect::<String>()
        } else {
            std::fs::read_to_string(&canonical).map_err(|e| oxide_diag::CompileError::Unsupported {
                detail: format!("cannot read module {specifier}: {e}"),
            })?
        };
        Ok(ResolvedModule {
            source: content,
            path: canonical.to_string_lossy().into_owned(),
            kind,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_kernel::kernel::KernelConfig;

    fn test_engine() -> Engine {
        Engine::new(KernelConfig::minimal())
    }

    /// compile 把产物写入 CodeForge 缓存：同源码二次编译命中缓存，
    /// 返回同一模块且条目数不增。
    #[test]
    fn compile_caches_module_in_code_forge() {
        let engine = test_engine();
        let first = engine.compile("1 + 2").expect("编译应成功");
        assert_eq!(engine.kernel().code_forge().len(), 1, "首次编译应产生一个缓存条目");

        let second = engine.compile("1 + 2").expect("编译应成功");
        assert!(Arc::ptr_eq(&first, &second), "同源码二次编译应命中缓存返回同一模块");
        assert_eq!(engine.kernel().code_forge().len(), 1, "缓存命中不应新增条目");
    }

    /// eval 走编译 + 池借出 + 执行全路径，返回完成值。
    #[test]
    fn eval_returns_completion_value() {
        let engine = test_engine();
        let value = engine.eval("6 * 7.0").expect("执行应成功");
        assert!(value.is_number(), "完成值应为数字");
        assert_eq!(value.as_double(), 42.0, "完成值应为 42");
    }

    /// new_vm 是不经池的独立 Vm：能独立执行引擎的编译产物。
    #[test]
    fn new_vm_runs_independently() {
        let engine = test_engine();
        let module = engine.compile("10 + 5").expect("编译应成功");
        let mut vm = engine.new_vm();
        let value = vm.run(&module).expect("执行应成功");
        assert!(value.is_number(), "完成值应为数字");
        assert_eq!(value.as_int(), 15, "完成值应为 15");
    }

    /// 解析失败映射为单一错误串（各条消息换行拼接），且不污染缓存。
    #[test]
    fn parse_error_maps_to_joined_message() {
        let engine = test_engine();
        let err = match engine.compile("const x = {") {
            Ok(_) => panic!("解析失败应返回错误"),
            Err(e) => e,
        };
        assert!(!err.to_string().is_empty(), "解析错误消息不应为空");
        assert_eq!(engine.kernel().code_forge().len(), 0, "解析失败不应写入缓存");
    }
}
