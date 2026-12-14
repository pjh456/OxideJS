//! spread 形态直接 eval（eval(...args)）的 node 一致形态锁定。node 20.19.2
//! （V8）把 eval(...args) 当完全间接调用：调用方词法环境、严格性继承、调用方
//! this 与 with 链全部不生效。oxide 的 spread 路径经 CALL_SPREAD 进内置 eval
//! 入口，执行形态为间接，与 node 在全部判别探针上逐项一致（卡 1429 方案 A，
//! 零代码改动收行，本文件防后续改动误把 spread 改成直接形态）。
//!
//! 锁定判别面：严格调用方 spread eval 的 var 泄全局无隔离、静态 eval 的 var
//! 隔离（对照）、eval 帧 this 取 globalThis、调用方帧绑定对 eval 不可见、
//! with 链不生效、var 与函数声明落全局对象、完成值与多余实参忽略、嵌套帧
//! spread eval 读外层绑定抛错、顶层 var 全局层回退。
//!
//! 跨帧直接 eval（125.4.6 已修）：嵌套函数帧直接 eval 经父帧自有作用域继承与
//! upvalue 注入看到外层函数帧的 var 与 let 绑定，node 取值逐项翻转锁定。C 系列
//! 与 B4 静态、P2b、A6 翻转为 node 取值；B4 spread 形态维持间接语义抛错。
//! CJS 模块可见性差异是架构性的：oxide 没有 CJS 包装层，module 不存在，
//! 顶层 var 的全局属性语义与 node 的模块作用域不同（D5、B1 静态对照）。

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

/// 断言源码抛 ReferenceError：间接 eval 无调用方环境时裸读绑定名的判别形态。
fn assert_ref_throw(source: &str) {
    match run_outcome(source) {
        Ok(v) => panic!("expected ReferenceError, got ok: {v:?}\nsource: {source}"),
        Err(e) => assert!(e.contains("ReferenceError"), "expected ReferenceError, got {e:?}\nsource: {source}"),
    }
}

// ── P1：严格调用方 spread eval 的 var 泄全局，无严格隔离 = Indirect ──
#[test]
fn spread_eval_p1_strict_caller_var_leaks_global() {
    let source = r#""use strict"; var r = eval(...["var p125s = 99; typeof p125s"]); JSON.stringify([r, typeof globalThis.p125s])"#;
    assert_str(&run_str(source), "[\"number\",\"number\"]", source);
}

// ── P1b：严格调用方静态 eval 的 var 隔离 = Direct（对照） ──
#[test]
fn spread_eval_p1b_strict_static_var_isolated() {
    let source =
        r#""use strict"; var r = eval("var p125t = 98; typeof p125t"); JSON.stringify([r, typeof globalThis.p125t])"#;
    assert_str(&run_str(source), "[\"number\",\"undefined\"]", source);
}

// ── P2：方法接收者 spread eval，调用方对象对 eval 不可见 ──
#[test]
fn spread_eval_p2_caller_object_invisible() {
    // 间接 eval 无调用方环境：裸读 o 抛 ReferenceError，node 同抛。o 放进
    // 函数帧而非顶层：测试运行器的顶层 var 镜像全局对象，间接 eval 的最终
    // 回退会命中全局属性，掩盖无调用方环境的判别。
    let source = r#"function p2wrap() { var o = { m: function () { return eval(...["this === o ? 'caller-this' : (this === globalThis ? 'global' : 'other')"]); } }; return o.m(...[]); } p2wrap()"#;
    assert_ref_throw(source);
}

// ── P2b：静态 eval 嵌套方法帧读外层函数帧 var：跨帧继承已修 ──
#[test]
fn spread_eval_p2b_static_nested_frame_outer_var_gap() {
    // node 得 "caller-this"：真实作用域链让方法帧直接 eval 看到外层帧 var。
    // 外层 var 经父帧自有作用域继承与 upvalue 注入进环境对象。
    let source = r#"function p2bwrap() { var o2 = { m2: function () { return eval("this === o2 ? 'caller-this' : 'global'"); } }; return o2.m2(); } p2bwrap()"#;
    assert_str(&run_str(source), "caller-this", source);
}

// ── P3：函数帧 let 绑定对 spread eval 不可见（词法绑定不进间接 eval） ──
#[test]
fn spread_eval_p3_let_binding_invisible() {
    let source = r#"function g() { let pv125 = 7; return eval(...["pv125"]); } g()"#;
    assert_ref_throw(source);
}

// ── P3b：同帧静态 eval 读 let 正常（对照） ──
#[test]
fn spread_eval_p3b_static_same_frame_let() {
    let source = r#"function g2() { let pv2 = 7; return eval("pv2"); } g2()"#;
    assert_str(&run_str(source), "7", source);
}

// ── P4：with 链对 spread eval 不生效 ──
#[test]
fn spread_eval_p4_with_chain_invisible() {
    let source = r#"function h() { let w = { wv125: 5 }; with (w) { return eval(...["wv125"]); } } h()"#;
    assert_ref_throw(source);
}

// ── P4b：with 内静态 eval 读域对象名正常（对照） ──
#[test]
fn spread_eval_p4b_static_with_chain_effective() {
    let source = r#"function h2() { let w2 = { wv2: 5 }; with (w2) { return eval("wv2"); } } h2()"#;
    assert_str(&run_str(source), "5", source);
}

// ── P5：spread 实参经源数组变量传入，形态不变 ──
#[test]
fn spread_eval_p5_spread_source_variable() {
    let source = r#"var src = ["typeof pv3 === 'number' ? 'env-ok' : 'env-missing'"]; function k() { let pv3 = 1; return eval(...src); } k()"#;
    assert_str(&run_str(source), "env-missing", source);
}

// ── P6：间接 spread eval 泄的 var 再经间接 eval 全局读取 ──
#[test]
fn spread_eval_p6_indirect_spread_var_leak() {
    let source =
        r#"var q = eval(...["var p6v = 7; typeof p6v"]); JSON.stringify([q, (0, eval)("typeof globalThis.p6v")])"#;
    assert_str(&run_str(source), "[\"number\",\"number\"]", source);
}

// ── A1：函数帧 var，静态 eval 读调用方 var（同帧环境通道） ──
#[test]
fn spread_eval_a1_static_reads_caller_var() {
    let source = r#"function outer() { var ov = {tag:1}; return eval("typeof ov"); } outer()"#;
    assert_str(&run_str(source), "object", source);
}

// ── A2：同形 spread eval，调用方 var 不可见 ──
#[test]
fn spread_eval_a2_spread_caller_var_invisible() {
    let source = r#"function outer2() { var ov2 = {tag:1}; return eval(...["typeof ov2"]); } outer2()"#;
    assert_str(&run_str(source), "undefined", source);
}

// ── A3：严格顶层 spread eval 声明 var 泄全局 = Indirect ──
#[test]
fn spread_eval_a3_strict_top_spread_var_leaks() {
    let source = r#""use strict"; eval(...["var av3 = 1"]); typeof globalThis.av3"#;
    assert_str(&run_str(source), "number", source);
}

// ── A4：严格顶层静态 eval 声明 var 隔离 = Direct（对照） ──
#[test]
fn spread_eval_a4_strict_top_static_var_isolated() {
    let source = r#""use strict"; eval("var av4 = 1"); typeof globalThis.av4"#;
    assert_str(&run_str(source), "undefined", source);
}

// ── A5：严格方法 spread eval 的 this 取 globalThis，接收名不可见 ──
#[test]
fn spread_eval_a5_strict_method_spread_this() {
    // r 放函数帧：顶层 var 会经全局回退被间接 eval 读到。
    let source = r#"function a5wrap() { "use strict"; var r = { m: function() { return eval(...["this === r"]); } }; return r.m(...[]); } a5wrap()"#;
    assert_ref_throw(source);
}

// ── A6：静态 eval 嵌套方法帧读外层接收名：跨帧继承已修 ──
#[test]
fn spread_eval_a6_strict_method_static_this_gap() {
    // node 得 true：作用域链让方法帧直接 eval 看到外层帧 r2。
    // 严格帧 r2 经父帧自有作用域继承与 upvalue 注入进环境对象。
    let source = r#"function a6wrap() { "use strict"; var r2 = { m2: function() { return eval("this === r2"); } }; return r2.m2(); } a6wrap()"#;
    assert_str(&run_str(source), "true", source);
}

// ── A7：严格函数内 spread eval 读函数名自身：间接 eval 无调用方环境 ──
#[test]
fn spread_eval_a7_function_name_invisible() {
    // f 放包裹帧：顶层函数声明在测试运行器里是全局属性，会被回退读到。
    let source = r#"function a7wrap() { "use strict"; function f() { return eval(...["this === f.caller || this === undefined ? 'undef-or-caller' : String(this)"]); } return f(); } a7wrap()"#;
    assert_ref_throw(source);
}

// ── A8：间接 eval spread 形态在严格上下文仍泄全局 ──
#[test]
fn spread_eval_a8_indirect_strict_spread_leaks() {
    let source = r#""use strict"; (0, eval)(...["var av8 = 1"]); typeof globalThis.av8"#;
    assert_str(&run_str(source), "number", source);
}

// ── A9：函数帧 let，静态 eval 可见（对照）／spread eval 不可见 ──
#[test]
fn spread_eval_a9_let_visibility_pair() {
    let static_source = r#"function g() { let lv = 7; return eval("lv"); } g()"#;
    assert_str(&run_str(static_source), "7", static_source);
    let spread_source = r#"function g2() { let lv2 = 7; return eval(...["lv2"]); } g2()"#;
    assert_ref_throw(spread_source);
}

// ── A10：with 内静态 eval 读域对象（对照）／spread eval 不生效 ──
#[test]
fn spread_eval_a10_with_pair() {
    let static_source = r#"function h() { let w = {wv: 5}; with (w) { return eval("wv"); } } h()"#;
    assert_str(&run_str(static_source), "5", static_source);
    let spread_source = r#"function h2() { let w2 = {wv2: 5}; with (w2) { return eval(...["wv2"]); } } h2()"#;
    assert_ref_throw(spread_source);
}

// ── B1：spread eval 无 CJS 作用域，this 取 globalThis ──
#[test]
fn spread_eval_b1_no_cjs_scope_global_this() {
    let scope_source = r#"eval(...['typeof module === "undefined" ? "no-cjs-scope" : "has-cjs-scope"'])"#;
    assert_str(&run_str(scope_source), "no-cjs-scope", scope_source);
    let this_source = r#"eval(...["this === globalThis"])"#;
    assert_str(&run_str(this_source), "true", this_source);
}

// ── B1 静态对照：oxide 无 CJS 包装层，module 不存在（架构差异，钉现状） ──
#[test]
fn spread_eval_b1_static_cjs_module_absent() {
    // node CJS 实测 false（V8 直接 eval 顶层 this 与 module.exports 不等）；
    // oxide 根本没有 module 名，钉 ReferenceError。
    let source = r#"eval("this === module.exports")"#;
    assert_ref_throw(source);
}

// ── B2：严格上下文顶层静态 eval var 隔离／spread eval 泄全局 ──
#[test]
fn spread_eval_b2_strict_top_pair() {
    let static_source = r#""use strict"; eval("var bv_static = 1"); typeof bv_static"#;
    assert_str(&run_str(static_source), "undefined", static_source);
    let spread_source = r#""use strict"; eval(...["var bv_spread = 1"]); typeof globalThis.bv_spread"#;
    assert_str(&run_str(spread_source), "number", spread_source);
}

// ── B3：严格函数帧静态 eval var 隔离／spread eval 帧内可见且泄全局 ──
#[test]
fn spread_eval_b3_strict_frame_pair() {
    let static_source = r#""use strict"; function sf() { eval("var fv_s = 1"); return typeof fv_s; } sf()"#;
    assert_str(&run_str(static_source), "undefined", static_source);
    let spread_source = r#""use strict"; function sfp() { eval(...["var fv_sp = 1"]); return [typeof fv_sp, typeof globalThis.fv_sp]; } JSON.stringify(sfp())"#;
    assert_str(&run_str(spread_source), "[\"number\",\"number\"]", spread_source);
}

// ── B4：嵌套帧静态 eval 读外层 var：跨帧继承已修（node 得 5）──
#[test]
fn spread_eval_b4_static_nested_gap() {
    let source = r#"function on() { var nv = 5; function inn() { return eval("nv"); } return inn(); } on()"#;
    assert_str(&run_str(source), "5", source);
}

// ── B4：嵌套帧 spread eval 读外层 var 不可见（Indirect 无调用方环境） ──
#[test]
fn spread_eval_b4_spread_nested_invisible() {
    let source = r#"function ons() { var nv2 = 5; function ins() { return eval(...["nv2"]); } return ins(); } ons()"#;
    assert_ref_throw(source);
}

// ── B5：完成值取首参求值结果，多余实参忽略 ──
#[test]
fn spread_eval_b5_completion_value() {
    let source = r#"JSON.stringify([eval(...["1+1"]), eval(...["1+1", "extra"])])"#;
    assert_str(&run_str(source), "[2,2]", source);
}

// ── B6：严格函数帧静态 eval this 为 undefined／spread eval this 为 globalThis ──
#[test]
fn spread_eval_b6_strict_fn_this_pair() {
    let static_source =
        r#""use strict"; function sts() { return eval("this === undefined ? 'undef' : 'obj'"); } sts()"#;
    assert_str(&run_str(static_source), "undef", static_source);
    let spread_source =
        r#""use strict"; function stf() { return eval(...["this === undefined ? 'undef' : 'obj'"]); } stf()"#;
    assert_str(&run_str(spread_source), "obj", spread_source);
}

// ── C 系列：跨帧直接 eval（125.4.6 已修），翻转为 node 取值 ──
//
// node 经真实闭包作用域链看到外层函数帧绑定；oxide 经父帧自有作用域继承
// （父帧 own_scope_floor 指向的作用域复制进子帧作用域 0）与 upvalue 注入
// （eval 可见名为父帧建 cell，中间帧经父 upvalue 位置直通）取值。

// ── C1：外层 var 被内层捕获（upvalue 存在），直接 eval 读 ──
#[test]
fn spread_eval_c1_upvalue_exists_gap() {
    // node 得 10（nv + eval("nv")）。
    let source = r#"function on() { var nv = 5; function inn() { return nv + eval("nv"); } return inn(); } on()"#;
    assert_str(&run_str(source), "10", source);
}

// ── C2：外层 var 未被内层引用，直接 eval 读 ──
#[test]
fn spread_eval_c2_no_upvalue_gap() {
    // node 得 5。
    let source = r#"function on2() { var nv2 = 5; function inn2() { return eval("nv2"); } return inn2(); } on2()"#;
    assert_str(&run_str(source), "5", source);
}

// ── C3：外层 let 同形 ──
#[test]
fn spread_eval_c3_let_gap() {
    // node 得 12。
    let source = r#"function on3() { let lv = 6; function inn3() { return lv + eval("lv"); } return inn3(); } on3()"#;
    assert_str(&run_str(source), "12", source);
}

// ── C4：两层嵌套读祖父帧 var（中间帧经 upvalue 直通） ──
#[test]
fn spread_eval_c4_two_level_gap() {
    // node 得 7。
    let source = r#"function grand() { var gv = 7; function mid() { function inner() { return eval("gv"); } return inner(); } return mid(); } grand()"#;
    assert_str(&run_str(source), "7", source);
}

// ── C5：外层函数帧 var（名似全局但实为函数帧绑定）跨帧可见 ──
#[test]
fn spread_eval_c5_outer_frame_var_gap() {
    // node 得 8：topv5 是 c5 帧绑定，经作用域链对内层直接 eval 可见。
    let source = r#"function c5() { var topv5 = 8; function inn5() { return eval("topv5"); } return inn5(); } c5()"#;
    assert_str(&run_str(source), "8", source);
}

// ── D 系列：顶层 var 全局层回退正常（与跨帧缺口无关的回退路径） ──

// ── D1/D2：顶层 var 顶层直接 eval 读取 ──
#[test]
fn spread_eval_d1_topvar_toplevel_eval() {
    let source = r#"var tv9 = 3; eval("tv9")"#;
    assert_str(&run_str(source), "3", source);
    let typeof_source = r#"var tv9b = 3; eval("typeof tv9b")"#;
    assert_str(&run_str(typeof_source), "number", typeof_source);
}

// ── D3/D4：顶层 var 嵌套函数直接 eval 读取（全局层回退） ──
#[test]
fn spread_eval_d3_topvar_nested_eval() {
    let source = r#"var tv9c = 3; function inn() { return eval("tv9c"); } inn()"#;
    assert_str(&run_str(source), "3", source);
    let typeof_source = r#"var tv9d = 3; function inn2() { return eval("typeof tv9d"); } inn2()"#;
    assert_str(&run_str(typeof_source), "number", typeof_source);
}

// ── D5：顶层 var 即全局属性（oxide 无 CJS 包装，node CJS 得 undefined） ──
#[test]
fn spread_eval_d5_topvar_is_global_property() {
    let source = r#"var tv9e = 3; globalThis.tv9e"#;
    assert_str(&run_str(source), "3", source);
}

// ── D6：顶层 var 嵌套函数普通读取 ──
#[test]
fn spread_eval_d6_topvar_nested_plain() {
    let source = r#"var tv9f = 3; function inn3() { return tv9f; } inn3()"#;
    assert_str(&run_str(source), "3", source);
}

// ── E1：函数帧 spread eval 函数声明落全局对象 ──
#[test]
fn spread_eval_e1_fn_decl_lands_global() {
    let spread_source =
        r#"function e1() { function f() { eval(...["function q9(){}"]); } f(); return typeof globalThis.q9; } e1()"#;
    assert_str(&run_str(spread_source), "function", spread_source);
    // 静态对照：函数声明落调用方帧环境，全局属性保持未定义。
    let static_source =
        r#"function e1s() { function f2() { eval("function q8(){}"); } f2(); return typeof globalThis.q8; } e1s()"#;
    assert_str(&run_str(static_source), "undefined", static_source);
}

// ── E2：严格函数帧 spread eval var 泄全局无隔离／静态隔离 ──
#[test]
fn spread_eval_e2_strict_frame_var_pair() {
    let spread_source = r#"function e2() { "use strict"; function f3() { eval(...["var w9 = 1"]); } f3(); return typeof globalThis.w9; } e2()"#;
    assert_str(&run_str(spread_source), "number", spread_source);
    let static_source = r#"function e2s() { "use strict"; function f4() { eval("var w8 = 1"); } f4(); return typeof globalThis.w8; } e2s()"#;
    assert_str(&run_str(static_source), "undefined", static_source);
}
