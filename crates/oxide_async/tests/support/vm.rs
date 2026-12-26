//! oxide_vm 集成测试的共享执行 helper。
//!
//! 新建 VM 有两种编译服务入口：new_vm 建普通 VM，
//! new_vm_with_default_service 挂 DefaultCompilerService。
//! suite 按原测试文件的语义选择，两者不可互换。

use std::fmt;
use std::sync::Arc;

use oxide_compiler::compiler::Compiler;
use oxide_compiler::DefaultCompilerService;
use oxide_parser::Allocator;
use oxide_types::value::JsValue;
use oxide_vm::vm::Vm;

/// 进程级宿主初始化一次：Worker spec 注入注册表、宿主对象钩子注册。
/// 先于任何 `Vm::new()`（构造器内的注册表注入幂等，首注生效）。
fn init_host_once() {
    static INIT: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    INIT.get_or_init(|| {
        oxide_host::register_host_hooks();
        if oxide_runtime_api::builtin_registry().is_none() {
            let mut specs = oxide_builtins_primitives::builtin_specs::build_builtin_specs::<Vm>().into_specs();
            specs.extend(oxide_vm::bindings::builtin_registry::vm_local_builtin_specs());
            specs.extend(oxide_host::worker_builtin_specs());
            let registry: &'static oxide_runtime_api::BuiltinRegistry =
                Box::leak(Box::new(oxide_runtime_api::BuiltinRegistry::new(specs)));
            oxide_runtime_api::register_builtin_registry(registry);
            oxide_builtins_primitives::register_ta_vtable::<Vm>();
        }
    });
}

pub type EvalResult<T> = Result<T, EvalError>;

/// 求值失败信息：message 是一行摘要，debug 是完整诊断文本。
#[derive(Debug)]
pub struct EvalError {
    pub message: String,
    pub debug: String,
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.message, self.debug)
    }
}

pub fn new_vm() -> Vm {
    init_host_once();
    oxide_test262::test262_host::register_host_hook();
    let mut vm = Vm::new();
    vm.set_host_worker_slot(oxide_host::host_worker_slot());
    vm.set_host_atomics_slot(oxide_host::host_atomics_slot());
    vm.set_host_event_slot(oxide_host::host_event_slot());
    vm
}

pub fn new_vm_with_default_service() -> Vm {
    init_host_once();
    oxide_test262::test262_host::register_host_hook();
    let mut vm = Vm::new();
    vm.set_compiler_service(Arc::new(DefaultCompilerService));
    vm.set_host_worker_slot(oxide_host::host_worker_slot());
    vm.set_host_atomics_slot(oxide_host::host_atomics_slot());
    vm.set_host_event_slot(oxide_host::host_event_slot());
    vm
}

/// parse → compile → run，复用传入的 VM，返回顶层执行结果。
/// 两个管线开关都按 `Compiler::new()` 的默认值打开。
pub fn run(vm: &mut Vm, source: &str) -> EvalResult<JsValue> {
    run_with_switches(vm, source, true, true)
}

/// 同 run()，但显式指定 DCE 与 RegAlloc 开关，供开关差分测试比较编译产物。
pub fn run_with_switches(vm: &mut Vm, source: &str, dce: bool, regalloc: bool) -> EvalResult<JsValue> {
    let allocator = Allocator::default();
    let program = oxide_parser::parse(&allocator, source).map_err(|e| EvalError {
        message: format!("parse error: {}", e[0].message),
        debug: format!("{e:?}"),
    })?;
    let module = Compiler::new()
        .with_dce(dce)
        .with_regalloc(regalloc)
        .compile(&program)
        .map_err(|e| EvalError {
            message: format!("compile error: {e}"),
            debug: format!("compile error: {e:?}"),
        })?;
    vm.run(&Arc::new(module)).map_err(|e| EvalError {
        message: format!("vm error: {e}"),
        debug: format!("vm error: {e:?}"),
    })
}

/// 字符串值走 lookup_str，非字符串值走 Display。
pub fn to_str(vm: &Vm, val: JsValue) -> String {
    if val.is_string() {
        vm.lookup_str(val).unwrap_or_default()
    } else {
        format!("{val}")
    }
}
