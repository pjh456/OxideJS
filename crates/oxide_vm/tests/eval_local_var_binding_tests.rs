//! 严格 eval 局部绑定读取与 sloppy 声明落点测试：严格 eval（调用方严格或代码自带
//! 指令）顶层 var 撞全局内置名时声明落 eval 自身声明式环境——读回声明值、不抛
//! TypeError、不泄漏全局；sloppy 函数调用方 var 落调用方变量环境——调用返回后
//! 读取见声明值。探针矩阵对 node 20.19.2 对照一致后迁入。

use std::sync::Arc;

use oxide_compiler::compiler::Compiler;
use oxide_compiler::DefaultCompilerService;
use oxide_types::value::JsValue;
use oxide_vm::vm::Vm;

fn run_result(source: &str) -> Result<JsValue, String> {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).map_err(|e| format!("Parse error: {:?}", e))?;
    let module = Compiler::new().compile(&program).map_err(|e| format!("Compile error: {}", e))?;
    let mut vm = Vm::new();
    vm.set_compiler_service(Arc::new(DefaultCompilerService));
    vm.run(&Arc::new(module))
}

/// 求值并提取字符串结果（运行报错时 panic 带源码）。
fn eval_str(source: &str) -> String {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).expect("parse");
    let module = Compiler::new().compile(&program).expect("compile");
    let mut vm = Vm::new();
    vm.set_compiler_service(Arc::new(DefaultCompilerService));
    let result = vm
        .run(&Arc::new(module))
        .unwrap_or_else(|e| panic!("run failed: {e}\nsource: {source}"));
    vm.lookup_str(result).unwrap_or_else(|| format!("{result}"))
}

/// 求值并返回运行错误消息（成功时 panic）。
fn eval_err(source: &str) -> String {
    match run_result(source) {
        Ok(v) => panic!("expected error, got Ok({v})\nsource: {source}"),
        Err(e) => e,
    }
}

// ── 只读 3 常量：4 种形态读回声明值 ──

#[test]
fn strict_direct_caller_var_undefined_reads_decl() {
    // 严格调用方（eval 无 directive）：声明落 eval 自身环境，读回 7。
    let s = eval_str("(function(){ \"use strict\"; return eval(\"var undefined = 7; undefined\"); })()");
    assert_eq!(s, "7", "严格调用方直接 eval var undefined 应读回声明值，实际 {s}");
}

#[test]
fn directive_strict_var_undefined_reads_decl() {
    let s = eval_str("eval('\"use strict\"; var undefined = 7; undefined')");
    assert_eq!(s, "7", "指令严格 eval var undefined 应读回声明值，实际 {s}");
}

#[test]
fn directive_strict_var_nan_reads_decl() {
    let s = eval_str("eval('\"use strict\"; var NaN = 7; NaN')");
    assert_eq!(s, "7", "指令严格 eval var NaN 应读回声明值，实际 {s}");
}

#[test]
fn directive_strict_var_infinity_reads_decl() {
    let s = eval_str("eval('\"use strict\"; var Infinity = 7; Infinity')");
    assert_eq!(s, "7", "指令严格 eval var Infinity 应读回声明值，实际 {s}");
}

#[test]
fn indirect_strict_var_undefined_reads_decl() {
    let s = eval_str("(0, eval)('\"use strict\"; var undefined = 7; undefined')");
    assert_eq!(s, "7", "间接严格 eval var undefined 应读回声明值，实际 {s}");
}

#[test]
fn directive_strict_var_nan_bare_assign_writes_back() {
    // 赋值分支对照：声明后裸赋值写回局部绑定，读回 5。
    let s = eval_str("eval('\"use strict\"; var NaN = 1; NaN = 5; NaN')");
    assert_eq!(s, "5", "指令严格 eval var NaN 裸赋值应写回局部，实际 {s}");
}

// ── 可写内置名：直接与间接严格读回声明值 ──

#[test]
fn directive_strict_var_parseint_reads_decl() {
    let s = eval_str("eval('\"use strict\"; var parseInt = 3; parseInt')");
    assert_eq!(s, "3", "指令严格 eval var parseInt 应读回声明值，实际 {s}");
}

#[test]
fn indirect_strict_var_parseint_reads_decl() {
    let s = eval_str("(0, eval)('\"use strict\"; var parseInt = 3; parseInt')");
    assert_eq!(s, "3", "间接严格 eval var parseInt 应读回声明值，实际 {s}");
}

#[test]
fn strict_eval_var_parseint_no_global_leak() {
    // 声明不泄漏：外层 globalThis.parseInt 保持原生函数。
    let s = eval_str("(function(){ \"use strict\"; eval(\"var parseInt = 3\"); })(); typeof globalThis.parseInt");
    assert_eq!(s, "function", "严格 eval var parseInt 后 globalThis.parseInt 应保持原生函数，实际 {s}");
}

#[test]
fn directive_strict_free_builtin_unchanged() {
    // 无声明时自由读 parseInt 仍是原生函数（镜像槽路径不回退）。
    let s = eval_str("eval('\"use strict\"; typeof parseInt')");
    assert_eq!(s, "function", "无声明时 typeof parseInt 应为 function，实际 {s}");
}

// ── 正确路径对照：let 与函数声明 ──

#[test]
fn directive_strict_let_parseint_unchanged() {
    let s = eval_str("eval('\"use strict\"; let parseInt = 3; parseInt')");
    assert_eq!(s, "3", "指令严格 eval let parseInt 应读回 3，实际 {s}");
}

#[test]
fn directive_strict_fn_decl_undefined_unchanged() {
    let s = eval_str("eval('\"use strict\"; function undefined(){ return 9 }; undefined()')");
    assert_eq!(s, "9", "指令严格 eval function undefined 应可调用读回 9，实际 {s}");
}

#[test]
fn directive_strict_bare_assign_undefined_throws() {
    // 裸赋值对照：无声明的 undefined = 7 仍抛 TypeError（只读属性）。
    let e = eval_err("eval('\"use strict\"; undefined = 7')");
    assert!(e.contains("TypeError"), "裸赋值 undefined 应抛 TypeError，实际: {e}");
}

// ── sloppy：声明落调用方变量环境 ──

#[test]
fn sloppy_toplevel_var_parseint_reads_decl() {
    // 顶层脚本域：sloppy eval var parseInt 落全局，读回 3。
    let s = eval_str("eval('var parseInt = 3; parseInt')");
    assert_eq!(s, "3", "sloppy 顶层 eval var parseInt 应读回 3，实际 {s}");
}

#[test]
fn sloppy_caller_var_undefined_reads_decl() {
    // 函数调用方：声明落调用方变量环境，eval 内读回 7。
    let s = eval_str("(function(){ return eval(\"var undefined = 7; undefined\"); })()");
    assert_eq!(s, "7", "sloppy 函数调用方 eval var undefined 应读回 7，实际 {s}");
}

#[test]
fn sloppy_caller_post_call_reads_decl() {
    // 调用返回后读取：声明经 overlay 对调用方后续自由读可见。
    let s = eval_str("(function(){ eval(\"var undefined = 7\"); return undefined; })()");
    assert_eq!(s, "7", "sloppy eval 后调用方读 undefined 应为声明值 7，实际 {s}");
}

#[test]
fn sloppy_caller_post_call_plain_name() {
    let s = eval_str("(function(){ eval(\"var yq6 = 6\"); return yq6; })()");
    assert_eq!(s, "6", "sloppy eval 后调用方读普通声明名应为 6，实际 {s}");
}

#[test]
fn sloppy_caller_var_no_global_leak() {
    let s = eval_str("(function(){ eval(\"var zzq4 = 1\"); })(); typeof globalThis.zzq4");
    assert_eq!(s, "undefined", "sloppy 函数调用方 eval var 不应落全局对象，实际 {s}");
}

#[test]
fn strict_caller_post_call_local_invisible() {
    // 严格调用方：声明落 eval 自身环境，调用方后续读不到（typeof undefined）。
    let s = eval_str("(function(){ \"use strict\"; eval(\"var yq5 = 6\"); return typeof yq5; })()");
    assert_eq!(s, "undefined", "严格 eval 声明不应泄漏进调用方帧，实际 {s}");
}

#[test]
fn nested_eval_var_lands_outer_caller() {
    // 嵌套 eval：内层 sloppy var 落外层调用方变量环境，读回 3。
    let s = eval_str("(function(){ return eval('eval(\"var yq3 = 3\"); yq3'); })()");
    assert_eq!(s, "3", "嵌套 eval var 应经外层调用方可见，实际 {s}");
}

#[test]
fn sloppy_caller_env_assign_builtin_reads_back() {
    // sloppy 带环境 eval 内裸赋值 builtin 名：写回声明绑定，读回 5。
    let s = eval_str("(function(){ return eval(\"var parseInt = 3; parseInt = 5; parseInt\"); })()");
    assert_eq!(s, "5", "sloppy eval 内 parseInt 裸赋值应写回声明绑定，实际 {s}");
}

#[test]
fn caller_own_binding_survives_eval() {
    // 调用方自有绑定与 eval 声明共存：a + b = 3。
    let s = eval_str("(function(){ var a = 1; eval(\"var b = 2\"); return a + b; })()");
    assert_eq!(s, "3", "调用方自有绑定与 eval 声明应共存求和为 3，实际 {s}");
}

#[test]
fn caller_decl_after_eval_same_name() {
    // eval 后调用方声明同名 var：静态声明覆盖，读回 2。
    let s = eval_str("(function(){ eval(\"var yq1 = 1\"); var yq1 = 2; return yq1; })()");
    assert_eq!(s, "2", "eval 后调用方同名 var 声明应读回 2，实际 {s}");
}

#[test]
fn directive_strict_typeof_undeclared_undefined() {
    let s = eval_str("eval('\"use strict\"; typeof zqbwd')");
    assert_eq!(s, "undefined", "严格 eval typeof 未声明名应为 undefined，实际 {s}");
}
