//! 跨帧直接 eval 探针迁移锁定：嵌套函数帧直接 eval 读外层函数帧的 var/let 绑定
//! 须经 upvalue 注入通道取值，与 node 真实作用域链一致。探针源重建自卡 1430
//! 判别探针（/tmp/opencode/xframe_eval_probes.js），随 125.4.6 修复迁入。
//!
//! 锁定判别面：C1-C6（var/let、有无静态捕获、两至三层嵌套）、A6（箭头帧读方法帧
//! var）、P2b（接收者链方法帧 var）、I1（间接 eval 对照，两引擎均抛）、D3（顶层
//! var 全局层回退对照）、W1（eval 写外层 var，写回经 upvalue/cell 跨帧传播）、
//! A6c 与双读形态（eval 串连续两次引用同一调用方绑定：首读回退臂的隐式全局
//! 登记不得把第二读翻转为静态全局读）、生成器挂起帧跨帧 eval（注入路径读
//! cell，验证挂起形态不死读寄存器）、闭包逃逸已返回帧（父帧寄存器失效，cell
//! 是唯一值源）。
//!
//! node 20.19.2 对照值：C1-C6 均 5，A6 7，P2b 9，D3 3，生成器与逃逸形态分别
//! 7 与 42；I1 两引擎均 ReferenceError；W1 两引擎均 44（eval 写外层 var 经
//! upvalue/cell 写回跨帧传播，125.4.7 落地）。

use std::sync::Arc;

use oxide_compiler::compiler::Compiler;
use oxide_compiler::DefaultCompilerService;
use oxide_parser::Allocator;
use oxide_vm::vm::Vm;

fn run_str(source: &str) -> String {
    let allocator = Allocator::default();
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

fn run_outcome(source: &str) -> Result<String, String> {
    let allocator = Allocator::default();
    let program = oxide_parser::parse(&allocator, source).expect("parse");
    let module = Compiler::new().compile(&program).expect("compile");
    let mut vm = Vm::new();
    vm.set_compiler_service(Arc::new(DefaultCompilerService));
    match vm.run(&Arc::new(module)) {
        Ok(val) => {
            if val.is_string() {
                // SAFETY: val 是字符串值，其 JsString 指针在 VM 存活期内有效。
                Ok(unsafe { (*val.as_string_ptr()).to_owned_string() })
            } else {
                Ok(format!("{val}"))
            }
        }
        Err(e) => Err(e),
    }
}

fn assert_str(got: &str, expected: &str, source: &str) {
    assert!(got == expected, "expected {expected:?}, got {got:?}\nsource: {source}");
}

fn assert_ref_throw(source: &str) {
    match run_outcome(source) {
        Ok(v) => panic!("expected ReferenceError, got ok: {v:?}\nsource: {source}"),
        Err(e) => assert!(e.contains("ReferenceError"), "expected ReferenceError, got {e:?}\nsource: {source}"),
    }
}

// ── C1：外层 var 被内层静态捕获（cell 存在），直接 eval 经注入通道读 ──
#[test]
fn c1_var_captured_static_eval() {
    let source =
        r#"function c1() { var x = 5; function inner() { var z = x; return eval("x"); } return inner(); } c1()"#;
    assert_str(&run_str(source), "5", source);
}

// ── C2：外层函数帧 var 无静态捕获，嵌套函数直接 eval 读 ──
#[test]
fn c2_var_nocapture_static_eval() {
    let source = r#"function c2() { var x = 5; function inner() { return eval("x"); } return inner(); } c2()"#;
    assert_str(&run_str(source), "5", source);
}

// ── C3：外层 let 无静态捕获 ──
#[test]
fn c3_let_nocapture_static_eval() {
    let source = r#"function c3() { let x = 5; function inner() { return eval("x"); } return inner(); } c3()"#;
    assert_str(&run_str(source), "5", source);
}

// ── C3b：外层 let + 内层静态捕获 ──
#[test]
fn c3b_let_captured_static_eval() {
    let source =
        r#"function c3b() { let x = 5; function inner() { var z = x; return eval("x"); } return inner(); } c3b()"#;
    assert_str(&run_str(source), "5", source);
}

// ── C4：两层嵌套，eval 在第二层内层，var 在最外函数帧（中间帧经 upvalue 直通） ──
#[test]
fn c4_two_level_static_eval() {
    let source = r#"function c4() { var x = 5; function mid() { function inner() { return eval("x"); } return inner(); } return mid(); } c4()"#;
    assert_str(&run_str(source), "5", source);
}

// ── C5：三层嵌套，eval 在最内层，var 在最外函数帧 ──
#[test]
fn c5_three_level_static_eval() {
    let source = r#"function c5() { var x = 5; function a() { function b() { function inner() { return eval("x"); } return inner(); } return b(); } return a(); } c5()"#;
    assert_str(&run_str(source), "5", source);
}

// ── C6：一层外层 let + 内层静态捕获 ──
#[test]
fn c6_one_level_let_captured_static_eval() {
    let source =
        r#"function c6() { let x = 5; function inner() { var z = x; return eval("x"); } return inner(); } c6()"#;
    assert_str(&run_str(source), "5", source);
}

// ── A6：方法帧 var，箭头帧直接 eval 读 ──
#[test]
fn a6_arrow_method_var_static_eval() {
    let source = r#"var o6 = { m: function() { var y = 7; var f = () => eval("y"); return f(); } }; o6.m()"#;
    assert_str(&run_str(source), "7", source);
}

// ── P2b：嵌套接收者链，方法帧 var，普通函数帧 eval 读 ──
#[test]
fn p2b_chain_method_var_static_eval() {
    let source = r#"var p2b = { outer: { inner: function() { var y = 9; function f() { return eval("y"); } return f(); } } }; p2b.outer.inner()"#;
    assert_str(&run_str(source), "9", source);
}

// ── I1：间接 eval 对照，两引擎均抛（间接 eval 只见全局） ──
#[test]
fn i1_indirect_eval_control() {
    let source = r#"function i1() { var x = 5; function inner() { return (0, eval)("x"); } return inner(); } i1()"#;
    assert_ref_throw(source);
}

// ── D3 对照：顶层 var + 嵌套函数直接 eval（全局层回退，不回归） ──
#[test]
fn d3_top_var_nested_control() {
    let source = r#"var tv9 = 3; function d3() { function inn() { return eval("tv9"); } return inn(); } d3()"#;
    assert_str(&run_str(source), "3", source);
}

// ── W1：eval 写外层 var，写回经 upvalue/cell 跨帧传播（node 同口径 44）──
#[test]
fn w1_eval_write_outer_var_pinned() {
    let source = r#"function w1() { var x = 1; function inner() { eval("x = 44"); return x; } return inner(); } w1()"#;
    assert_str(&run_str(source), "44", source);
}

// ── 生成器挂起帧：yield 后恢复调用内层直接 eval，注入路径读 cell ──
#[test]
fn generator_suspended_frame_cross_frame_eval() {
    let source = r#"function* gsrc() { var sv = 7; function inner() { return eval("sv"); } var f = inner; yield 1; return f(); } var it = gsrc(); it.next(); it.next().value"#;
    assert_str(&run_str(source), "7", source);
}

// ── 闭包逃逸已返回帧：父帧寄存器失效，cell 经闭包 upvalue 存活 ──
#[test]
fn closure_escaping_returned_frame_cross_frame_eval() {
    let source =
        r#"function makeInner() { var ev = 42; function inner() { return eval("ev"); } return inner; } makeInner()()"#;
    assert_str(&run_str(source), "42", source);
}

// ── A6c：严格方法帧 this 与继承 var 双读（node 对照 true/true） ──
#[test]
fn a6c_strict_double_read_inherited_var() {
    let source = r#"function a6c() { "use strict"; var r4 = { m4: function() { var t = this; return eval("String(t === r4) + '/' + String(this === r4)"); } }; return r4.m4(); } a6c()"#;
    assert_str(&run_str(source), "true/true", source);
}

// ── 双读形态：eval 串两次引用同一调用方绑定，两读都走环境对象动态路径 ──
#[test]
fn double_read_caller_bindings_stay_on_env_path() {
    let source = r#"function dbl() { var x = 5; function inner() { var t = 1; return eval("x === x && t === t ? String(x + t) : 'no'"); } return inner(); } dbl()"#;
    assert_str(&run_str(source), "6", source);
}
