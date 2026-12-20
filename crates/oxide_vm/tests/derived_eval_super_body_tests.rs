//! 派生构造器内直接 eval 的多语句体 super 包装：块体箭头容纳控制语句、
//! var/let/const 声明与顶层 return，完成值由末尾表达式语句承载；无 super
//! 引用的体（superclass 一类子串误报）走原 eval 路径不包装。

use std::sync::Arc;

use oxide_compiler::compiler::Compiler;
use oxide_compiler::DefaultCompilerService;
use oxide_vm::vm::Vm;

fn run(source: &str) -> String {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).expect("parse");
    let module = Compiler::new().compile(&program).expect("compile");
    let mut vm = Vm::new();
    vm.set_compiler_service(Arc::new(DefaultCompilerService));
    let val = vm
        .run(&Arc::new(module))
        .unwrap_or_else(|e| panic!("run failed: {e}\nsource: {source}"));
    if val.is_string() {
        // SAFETY: val 是字符串值，其 JsString 指针在 VM 存活期内有效。
        return unsafe { (*val.as_string_ptr()).to_owned_string() };
    }
    format!("{val}")
}

// var 声明 + 条件语句 + 顶层 return：完成值是 return 值。
#[test]
fn derived_eval_var_decl_if_and_return() {
    let got = run("class A { m() { return 1; } } class B extends A { constructor() { super(); this.r = eval('var x = 1; if (super.m) { x = x + 1; } return x;'); } } new B().r");
    assert_eq!(got, "2");
}

// let/const 声明：完成值由末尾表达式承载。
#[test]
fn derived_eval_let_const_completion_value() {
    let got = run("class A {} class B extends A { constructor() { super(); this.r = eval('let a = 20; const b = 22; super.m; a + b'); } } new B().r");
    assert_eq!(got, "42");
}

// for 循环：循环体内 super 属性读，内部分号不切分语句。
#[test]
fn derived_eval_for_loop_with_super_read() {
    let got = run("class A { m() { return 1; } } class B extends A { constructor() { super(); this.r = eval('var t = 0; for (var i = 0; i < 3; i++) { t += super.m(); } return t;'); } } new B().r");
    assert_eq!(got, "3");
}

// switch 语句：super 属性读作 switch 判别式。
#[test]
fn derived_eval_switch_on_super_read() {
    let got = run("class A { m() { return 'p'; } } class B extends A { constructor() { super(); this.r = eval('var r; switch (super.m()) { case \"p\": r = \"hit\"; break; default: r = \"miss\"; } return r;'); } } new B().r");
    assert_eq!(got, "hit");
}

// try/finally 加顶层 return：finally 执行后返回 try 内 return 值。
#[test]
fn derived_eval_try_finally_with_return() {
    let got = run("class A { m() { return 7; } } class B extends A { constructor() { super(); this.r = eval('try { return super.m(); } finally { var done = true; }'); } } new B().r");
    assert_eq!(got, "7");
}

// 完成值语义：逗号形态的末表达式承载，与包装前一致。
#[test]
fn derived_eval_completion_value_last_expression() {
    let got = run("class A { m() { return 'p'; } } class B extends A { constructor() { super(); this.r = eval('super.m; 7'); } } new B().r");
    assert_eq!(got, "7");
}

// superclass 子串误报不触发包装：体走原 eval 路径执行，完成值为体末表达式
// （P1 修复前该体被逗号包装成 SyntaxError，本测试钉住 token 级判定）。
#[test]
fn derived_eval_superclass_identifier_not_wrapped() {
    let got = run("class A {} class B extends A { constructor() { super(); this.r = eval('var superclass = 1; superclass'); } } new B().r");
    assert_eq!(got, "1");
}

// 私有字段初始化器内直接 eval（test262 private-derived-cls 系列形态）：
// 多语句体同样走块体包装。
#[test]
fn derived_eval_private_field_initializer_multi_statement() {
    let got = run("class A {} class B extends A { #x = eval('var n = 1; if (super.m === undefined) { n = n + 41; } return n;'); constructor() { super(); this.r = this.#x; } } new B().r");
    assert_eq!(got, "42");
}

// 探针：包装路径的完成值分解——末表达式 return 承载、中段顶层 return 短路。
#[test]
fn probe_eval_wrap_completion() {
    let a = run("class A { m() { return 7; } } class B extends A { constructor() { super(); this.r = eval('super.m; 7'); } } new B().r");
    let c = run("class A { m() { return 7; } } class B extends A { constructor() { super(); this.r = eval('7; super.m; 9'); } } new B().r");
    let d = run("class A { m() { return 7; } } class B extends A { constructor() { super(); this.r = eval('return 5; super.m; 9'); } } new B().r");
    assert_eq!(format!("{a}|{c}|{d}"), "7|9|5");
}

// 探针：sloppy 直接 eval var 声明在普通函数调用方可经 overlay 读出；派生
// 构造器调用方的 overlay 未打通（既有缺口，与本任务的包装判定无关），读取
// 抛 ReferenceError。
#[test]
fn probe_var_overlay_caller() {
    let f = run("function f() { eval('var probe_a = 1;'); return probe_a; } f()");
    let c = run("class A {} class B extends A { constructor() { super(); eval('var probe_b = 1;'); try { this.r = probe_b; } catch (e) { this.r = 'ref:' + e.name; } } } new B().r");
    assert_eq!(format!("{f}|{c}"), "1|ref:ReferenceError");
}
