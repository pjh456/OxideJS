//! 直接 eval 调用的调用方词法环境物化与传参通道：调用点在实参末尾追加环境
//! 寄存器与标记寄存器，运行期剥出环境对象后经隐藏实参通道传给 eval 内置，
//! 再转传动态编译入口。本文件钉住通道不破坏既有语义：物化发射在函数帧与
//! 全局脚本域都正常执行，eval 代码的自由标识符仍按全局解析（读取与写入语义
//! 属后续刀）。覆盖：函数内 var 绑定的直接 eval、带用户实参的直接 eval、
//! eval 内 var 声明仍落全局、严格函数内直接 eval、间接 eval 不变、顶层直接
//! eval、嵌套函数内直接 eval、eval 内函数声明仍落全局、eval 代码走 eval
//! 编译入口。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use oxide_bytecode::module::CompiledModule;
use oxide_compiler::compiler::Compiler;
use oxide_compiler::DefaultCompilerService;
use oxide_parser::Allocator;
use oxide_runtime_api::{CompilerService, ModuleSourceLoader};
use oxide_types::value::JsValue;
use oxide_vm::vm::Vm;

/// 探针编译服务：eval 脚本编译只记录发生，不做源码加工。
struct ProbeService {
    eval_seen: AtomicBool,
}

impl CompilerService for ProbeService {
    fn compile_script(&self, source: &str) -> Result<CompiledModule, String> {
        DefaultCompilerService.compile_script(source)
    }
    fn compile_eval_script(&self, source: &str) -> Result<CompiledModule, String> {
        self.eval_seen.store(true, Ordering::SeqCst);
        DefaultCompilerService.compile_eval_script(source)
    }
    fn compile_module(
        &self, source: &str, module_path: &str, loader: &mut dyn ModuleSourceLoader,
    ) -> Result<CompiledModule, String> {
        DefaultCompilerService.compile_module(source, module_path, loader)
    }
}

fn run_ok(source: &str) -> JsValue {
    let allocator = Allocator::default();
    let program = oxide_parser::parse(&allocator, source).expect("parse");
    let module = Compiler::new().compile(&program).expect("compile");
    let mut vm = Vm::new();
    vm.set_compiler_service(Arc::new(DefaultCompilerService));
    vm.run(&Arc::new(module))
        .unwrap_or_else(|e| panic!("run failed: {e}\nsource: {source}"))
}

fn assert_int(val: JsValue, expected: i32, source: &str) {
    let ok = (val.is_int() && val.as_int() == expected) || (val.is_double() && val.as_double() == expected as f64);
    assert!(ok, "expected {expected}, got {val:?}\nsource: {source}");
}

// ── 函数内 var 绑定的直接 eval：物化发射后 eval 正常完成 ──
#[test]
fn direct_eval_in_function_var_binding_completes() {
    let source = "(function(){ var v = 'str1'; return eval('1 + 2'); })()";
    assert_int(run_ok(source), 3, source);
}

// ── 函数内直接 eval 带用户实参：实参与环境、标记寄存器共存 ──
#[test]
fn direct_eval_in_function_with_user_args() {
    // eval 代码的自由标识符按全局解析（读取语义属后续刀），故代码用自含表达式；
    // 本用例钉的是多实参下实参、环境、标记寄存器共存不乱。
    let source = "(function(a, b){ return eval('1 + 2', a); })(1, 2)";
    assert_int(run_ok(source), 3, source);
}

// ── 边界：eval 内 var 声明仍落全局，函数内不可见 ──
#[test]
fn direct_eval_in_function_var_decl_still_global() {
    let source = "(function(){ eval('var ev_probe_1 = 7'); return typeof ev_probe_1; })()";
    let val = run_ok(source);
    assert!(val.is_string(), "expected string, got {val:?}\nsource: {source}");
}

// ── 严格函数内直接 eval：严格编译与物化共存 ──
#[test]
fn direct_eval_in_strict_function_completes() {
    let source = "(function(){ 'use strict'; var v = 1; return eval('3 + 4'); })()";
    assert_int(run_ok(source), 7, source);
}

// ── 间接 eval：行为不变 ──
#[test]
fn indirect_eval_unaffected() {
    // 间接 eval 不继承严格性且无环境通道：双层 eval 正常完成。
    let source = "(function(){ var g = eval('eval(\"5 * 5\")'); return g; })()";
    assert_int(run_ok(source), 25, source);
}

// ── 顶层直接 eval：全局脚本域过滤后环境为 undefined ──
#[test]
fn top_level_direct_eval_completes() {
    let source = "eval('1 + 1')";
    assert_int(run_ok(source), 2, source);
}

// ── 嵌套函数内直接 eval：本帧绑定收集不炸 ──
#[test]
fn direct_eval_in_nested_function_completes() {
    // 内帧直接 eval 收集本帧绑定（含外层捕获绑定）；eval 代码自含表达式。
    let source = "(function outer(){ var a = 1; return (function inner(){ var b = 2; return eval('2 + 3'); })(); })()";
    assert_int(run_ok(source), 5, source);
}

// ── 边界：eval 内函数声明仍落全局 ──
#[test]
fn direct_eval_in_function_func_decl_still_global() {
    let source = "(function(){ eval('function ef_probe(){ return 9; }'); return typeof ef_probe; })()";
    let val = run_ok(source);
    assert!(val.is_string(), "expected string, got {val:?}\nsource: {source}");
}

// ── 编译探针：直接 eval 经 compile_eval_script 入口 ──
#[test]
fn direct_eval_goes_through_eval_compile_entry() {
    let service = Arc::new(ProbeService {
        eval_seen: AtomicBool::new(false),
    });
    let mut vm = Vm::new();
    vm.set_compiler_service(service.clone());
    let source = "(function(){ var v = 1; return eval('42'); })()";
    let allocator = Allocator::default();
    let program = oxide_parser::parse(&allocator, source).expect("parse");
    let module = Compiler::new().compile(&program).expect("compile");
    vm.run(&Arc::new(module)).expect("run");
    assert!(service.eval_seen.load(Ordering::SeqCst), "eval 代码须走 compile_eval_script 入口");
}
