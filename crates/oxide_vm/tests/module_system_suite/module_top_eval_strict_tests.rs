//! 模块顶层直接 eval 的严格性传播：模块代码恒严格，顶层直接 eval 按严格 eval
//! 编译（跳过撞词法检查，var 绑定 eval 自身新环境），严格语义（this、受限语法、
//! 未声明写）随调用方形态生效。对照 node 20.19.2 的 `.mjs` 行为逐项探针。

use std::sync::Arc;

use oxide_compiler::compiler::Compiler;
use oxide_emit::module::{ModuleSourceLoader, ResolvedModule};
use oxide_vm::vm::Vm;

use crate::support;
use oxide_diag::CompileError;

/// 无依赖加载器：探针模块不带 import，resolve 不应被调用。
struct InlineLoader;

impl ModuleSourceLoader for InlineLoader {
    fn resolve(
        &mut self, _base_dir: &str, specifier: &str, _attributes: &[(&str, &str)],
    ) -> Result<ResolvedModule, CompileError> {
        Err(CompileError::Unsupported {
            detail: format!("探针模块不应有依赖: {specifier}"),
        })
    }
}

/// 编译并运行模块，返回错误串供失败探针断言。
fn run_module_result(source: &str) -> Result<Vm, String> {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse_module(&allocator, source)
        .map_err(|errs| errs.into_iter().map(|e| e.message).collect::<Vec<_>>().join("\n"))?;
    let module = Compiler::new().compile_module(&program, "main.mjs", &mut InlineLoader)?;
    let mut vm = support::new_vm_with_default_service();
    vm.run(&Arc::new(module)).map_err(|e| format!("module run failed: {e}"))?;
    Ok(vm)
}

/// 同一 VM 续跑脚本探针并返回字符串完成值。
fn probe_str(vm: &mut Vm, source: &str) -> String {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).expect("parse");
    let module = Compiler::new().compile(&program).expect("compile");
    let value = vm.run(&Arc::new(module)).expect("probe run");
    if value.is_string() {
        // SAFETY: value 是字符串值，其 JsString 指针在 VM 存活期内有效。
        return unsafe { (*value.as_string_ptr()).to_owned_string() };
    }
    format!("{value}")
}

fn assert_probe(source: &str, expected: &str) {
    let mut vm = run_module_result(source).unwrap_or_else(|e| panic!("{e}\nsource: {source}"));
    let got = probe_str(&mut vm, "globalThis.__r");
    assert!(got == expected, "expected {expected:?}, got {got:?}\nsource: {source}");
}

fn assert_run_error(source: &str, needle: &str) {
    let err = run_module_result(source)
        .err()
        .unwrap_or_else(|| panic!("应抛错但成功\nsource: {source}"));
    assert!(err.to_string().contains(needle), "错误应含 {needle:?}，实得 {err:?}\nsource: {source}");
}

// ── 撞模块 let：严格 eval 跳过撞词法检查，var 落 eval 自身新环境 ──
#[test]
fn mod_top_direct_eval_var_collides_let() {
    let source = "let mv = 1; eval(\"var mv=2\"); globalThis.__r = String(mv);";
    assert_probe(source, "1");
}

#[test]
fn mod_top_direct_eval_var_collides_let_seen_inside() {
    // eval 内自身 var 遮蔽模块 let：eval 内见新值，eval 外模块绑定不变。
    let source = "let mv = 1; eval(\"var mv=2; globalThis.__seen = mv\"); globalThis.__r = __seen + \",\" + mv;";
    assert_probe(source, "2,1");
}

#[test]
fn mod_top_direct_eval_var_module_var() {
    // 撞模块 var：同严格 eval 口径，var 局部化，模块 var 不变。
    let source = "var mv = 1; eval(\"var mv=2\"); globalThis.__r = String(mv);";
    assert_probe(source, "1");
}

#[test]
fn mod_top_direct_eval_tdz_let_after() {
    // 模块 let 声明在 eval 之后（调用点 TDZ）：严格 eval 不触发撞词法检查。
    let source = "eval(\"var mv=2\"); let mv = 1; globalThis.__r = String(mv);";
    assert_probe(source, "1");
}

// ── var 局部化：eval 返回后绑定不可见，不建全局属性 ──
#[test]
fn mod_top_direct_eval_var_local() {
    let source = "eval(\"var yy=2\"); globalThis.__r = typeof yy;";
    assert_probe(source, "undefined");
}

#[test]
fn mod_top_direct_eval_var_no_global_property() {
    let source = "eval(\"var yy=2\"); globalThis.__r = String(Object.getOwnPropertyDescriptor(globalThis, \"yy\"));";
    assert_probe(source, "undefined");
}

// ── 严格语义随模块顶层直接 eval 生效 ──
#[test]
fn mod_top_direct_eval_strict_assignment_undeclared() {
    let source = "let r = \"\"; try { eval(\"no_such_x = 1\"); r += \"no-throw\"; } catch (e) { r += e.constructor.name; } globalThis.__r = r;";
    assert_probe(source, "ReferenceError");
}

#[test]
fn mod_top_direct_eval_this_is_caller_this() {
    // 模块顶层调用方 this 为 undefined：严格 eval 的 this 随调用方。
    let source = "globalThis.__r = String(eval(\"this\"));";
    assert_probe(source, "undefined");
}

#[test]
fn mod_top_direct_eval_octal_strict_syntax_error() {
    let source = "eval(\"var o = 010\"); globalThis.__r = \"no-throw\";";
    assert_run_error(source, "SyntaxError");
}

#[test]
fn mod_top_direct_eval_dup_param_strict_syntax_error() {
    let source = "eval(\"function dup(a, a) {}\"); globalThis.__r = \"no-throw\";";
    assert_run_error(source, "SyntaxError");
}

// ── 嵌套与间接形态 ──
#[test]
fn mod_nested_function_eval_strict_inherits() {
    // 模块内函数帧恒严格（父 ctx 继承）：帧内直接 eval 同严格口径。
    let source = "let mv = 1; function f(){ eval(\"var mv=2\"); return mv; } globalThis.__r = String(f());";
    assert_probe(source, "1");
}

#[test]
fn mod_nested_eval_tdz_inherited_binding_no_throw() {
    // 嵌套函数 eval 物化继承条目：编译期 TDZ 的跨帧词法名（本例为声明在后的
    // 模块 let）未被 eval 引用时不在调用点抛错（node 惰性读取口径）。
    let source = "let mv5 = 1; function f5() { eval(\"var mv5=2\"); return mv5; } globalThis.__y1 = f5(); let mv6 = 1; eval(\"var mv6=2; globalThis.__seen6 = mv6\"); globalThis.__r = __seen6 + \",\" + mv6 + \",\" + __y1;";
    assert_probe(source, "2,1,1");
}

#[test]
fn mod_top_indirect_eval_stays_sloppy_global() {
    // 间接 eval 恒 sloppy：var 落全局对象 configurable:true，不随模块严格。
    let source = "(0, eval)(\"var zz = 3\"); globalThis.__r = zz + \",\" + Object.getOwnPropertyDescriptor(globalThis, \"zz\").configurable;";
    assert_probe(source, "3,true");
}
