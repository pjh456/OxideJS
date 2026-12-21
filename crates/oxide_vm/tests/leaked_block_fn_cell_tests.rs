//! 泄漏块函数名的块绑定 cell 验收（node v20.19.2 对照）：无环境顶层 eval 与
//! 脚本帧里，泄漏块函数名有块绑定与专属 cell——嵌套闭包经 upvalue 捕获块绑定，
//! 帧内读取见 cell 现值；外层 var 承载与全局对象属性保留块入口的函数对象，
//! 块退出后的读取见函数对象（node 的双绑定模型）。覆盖无环境 eval、脚本、
//! 间接 eval、函数帧、带环境 eval 帧、循环、声明点后写与块外嵌套写形态。

use std::sync::Arc;

use oxide_compiler::compiler::Compiler;
use oxide_compiler::DefaultCompilerService;
use oxide_vm::vm::Vm;

/// 求值源串（脚本或 eval 字符串由调用方自含），把完成值按字符串提取。
fn eval_str(source: &str) -> String {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).expect("parse");
    let module = Compiler::new().compile(&program).expect("compile");
    let mut vm = Vm::new();
    vm.set_compiler_service(Arc::new(DefaultCompilerService));
    let result = vm.run(&Arc::new(module)).expect("run");
    vm.lookup_str(result).unwrap_or_else(|| format!("{result}"))
}

// ── 形态 1：无环境顶层 eval，嵌套写后块内读见 number ──
#[test]
fn envless_eval_nested_write_inblock_sees_number() {
    let s = eval_str("eval('{ function bf(){} (function(){ bf=5; })(); typeof bf; }')");
    assert_eq!(s, "number", "无环境 eval 嵌套写后块内读应为 number，实际 {s}");
}

// ── 形态 2：脚本块，嵌套写后块内读 number、块后读函数对象 ──
#[test]
fn script_nested_write_inblock_number_after_block_function() {
    let inblock = eval_str("{ function f1(){} (function(){ f1=5; })(); typeof f1; }");
    assert_eq!(inblock, "number", "脚本块嵌套写后块内读应为 number，实际 {inblock}");
    let after = eval_str("{ function f2(){} (function(){ f2=5; })(); } typeof f2");
    assert_eq!(after, "function", "脚本块退出后读应为函数对象，实际 {after}");
}

// ── 形态 3：间接 eval，块后读函数对象（全局属性不被嵌套写覆盖） ──
#[test]
fn indirect_eval_after_block_function() {
    let s = eval_str("(0, eval)('{ function f3(){} (function(){ f3=5; })(); }'); typeof f3");
    assert_eq!(s, "function", "间接 eval 块后读应为函数对象，实际 {s}");
}

// ── 形态 4 回归：块内直接改写，块内 number、块后函数对象 ──
#[test]
fn direct_rewrite_inblock_number_after_block_function() {
    let inblock = eval_str("{ function f4(){} f4=5; typeof f4; }");
    assert_eq!(inblock, "number", "块内直接改写后块内读应为 number，实际 {inblock}");
    let after = eval_str("{ function f5(){} f5=5; } typeof f5");
    assert_eq!(after, "function", "块内直接改写后块后读应为函数对象，实际 {after}");
}

// ── 形态 5 回归：纯泄漏，块后函数对象 ──
#[test]
fn pure_leak_after_block_function() {
    let s = eval_str("{ function f7(){} } typeof f7");
    assert_eq!(s, "function", "纯泄漏块后读应为函数对象，实际 {s}");
}

// ── 形态 6：函数帧块函数，嵌套写后块内 number、块后函数对象 ──
#[test]
fn function_frame_nested_write_inblock_number_after_block_function() {
    let inblock =
        eval_str("function outer() { { function f6(){} (function(){ f6=5; })(); return typeof f6; } } outer()");
    assert_eq!(inblock, "number", "函数帧嵌套写后块内读应为 number，实际 {inblock}");
    let after =
        eval_str("function outer2() { { function f8(){} (function(){ f8=5; })(); } return typeof f8; } outer2()");
    assert_eq!(after, "function", "函数帧块后读应为函数对象，实际 {after}");
}

// ── 循环：每迭代块函数，嵌套写不污染泄漏值 ──
#[test]
fn loop_block_function_leak_and_cell() {
    let leak = eval_str("{ for(var i=0;i<2;i++){ function lf(){} var c=(function(){ return lf; }); } typeof lf; }");
    assert_eq!(leak, "function", "循环块函数泄漏值应为函数对象，实际 {leak}");
    let cell = eval_str("{ for(var i=0;i<2;i++){ function mf(){} (function(){ mf=5; })(); } typeof mf; }");
    assert_eq!(cell, "function", "循环块函数嵌套写后泄漏值应为函数对象，实际 {cell}");
}

// ── 声明语句在嵌套调用之后：块入口先物化，结果与 node 一致 ──
#[test]
fn declaration_after_nested_call_matches_node() {
    let s = eval_str("eval('{ (function(){ f=5; })(); function f(){} typeof f; }')");
    assert_eq!(s, "number", "声明点后嵌套写形态块内读应为 number，实际 {s}");
}

// ── 块外嵌套写：落全局对象属性，块后读见写入值 ──
#[test]
fn after_block_nested_write_hits_global_property() {
    let s = eval_str("{ function af(){} } (function(){ af=5; })(); typeof af");
    assert_eq!(s, "number", "块外嵌套写后读应为 number（写落全局属性），实际 {s}");
}

// ── 嵌套写后直接读块绑定现值 ──
#[test]
fn read_block_binding_current_value_after_nested_write() {
    let s = eval_str("{ function rf(){} (function(){ rf=5; })(); rf; }");
    assert_eq!(s, "5", "嵌套写后直接读应为块绑定现值 5，实际 {s}");
}

// ── 形态 11：脚本帧直接 eval，块后嵌套写后读见写入值 ──
#[test]
fn script_frame_eval_after_block_nested_write_matches_node() {
    let value = eval_str("eval('{ function hf(){} } (function(){ hf=17; })(); r = hf; ')");
    assert_eq!(value, "17", "脚本帧直接 eval 块后嵌套写后读应为 17，实际 {value}");
    let kind =
        eval_str("eval('{ for (var k=0;k<2;k++) { function gf(){} } (function(){ gf=13; })(); r = typeof gf; }')");
    assert_eq!(kind, "number", "脚本帧直接 eval 循环形块后 typeof 应为 number，实际 {kind}");
}

// ── 形态 12：带环境 eval 帧，块后嵌套写后读与 node 一致 ──
#[test]
fn eval_env_frame_after_block_nested_write_matches_node() {
    let value = eval_str("function f(){ return eval('{ function n2(){} } (function(){ n2=12; })(); r = n2;'); } f()");
    assert_eq!(value, "12", "带环境 eval 帧块后嵌套写后读应为 12，实际 {value}");
    let loop_value = eval_str(
        "function f(){ return eval('{ for (var k=0;k<2;k++) { function n3(){} } (function(){ n3=13; })(); r = n3; }'); } f()",
    );
    assert_eq!(loop_value, "13", "带环境 eval 帧循环形块后嵌套写后读应为 13，实际 {loop_value}");
    let nested =
        eval_str("function f(){ return eval('{ { function n4(){} } (function(){ n4=14; })(); r = n4; }'); } f()");
    assert_eq!(nested, "14", "带环境 eval 帧两层嵌套块后读应为 14，实际 {nested}");
    let kind =
        eval_str("function f(){ return eval('{ function n5(){} } (function(){ n5=15; })(); r = typeof n5;'); } f()");
    assert_eq!(kind, "number", "带环境 eval 帧块后 typeof 应为 number，实际 {kind}");
}

// ── 形态 13：带环境 eval 帧无撞名直接写，完成值与 node 一致 ──
#[test]
fn eval_env_frame_direct_write_no_collision_matches_node() {
    let s = eval_str("function mf(){ return eval('{ function nf(){} nf=7; }'); } typeof mf()");
    assert_eq!(s, "number", "带环境 eval 帧无撞名直接写后 eval 完成值应为 number，实际 {s}");
}

// ── 形态 14：裸块声明前嵌套写镜像（node 对照，函数帧直接 eval，调用方读） ──
// 声明物化把块绑定现值镜像到承载与调用方可见写入：声明前单次写见写值，两次写取末次，
// 声明后写与无写对照见函数对象。
#[test]
fn decl_pre_write_mirror_bare_block_matches_node() {
    let single = eval_str("(function(){ eval('{ (function(){ m1=9; })(); function m1(){} }'); return m1; })()");
    assert_eq!(single, "9", "裸块声明前单次写调用方读应为 9，实际 {single}");
    let double = eval_str(
        "(function(){ eval('{ (function(){ m2=9; })(); (function(){ m2=8; })(); function m2(){} }'); return m2; })()",
    );
    assert_eq!(double, "8", "裸块声明前两次写调用方读应取末次 8，实际 {double}");
    let after = eval_str("(function(){ eval('{ function m3(){} (function(){ m3=9; })() }'); return typeof m3; })()");
    assert_eq!(after, "function", "裸块声明后写调用方 typeof 应为 function，实际 {after}");
    let none = eval_str("(function(){ eval('{ function m4(){} }'); return typeof m4; })()");
    assert_eq!(none, "function", "裸块无写对照调用方 typeof 应为 function，实际 {none}");
}

// ── 形态 15：switch-case 泄漏名调用方可见绑定（node 对照，函数帧直接 eval） ──
// eval 实例化把泄漏名 hoist 进调用方变量环境作 undefined 槽：case 未执行时调用方读见
// undefined 或声明前写值，case 执行时函数对象泄漏进槽（覆盖声明前写值），承载 cell 入口
// 初始化 undefined 使声明前嵌套写不撞 TDZ。
#[test]
fn switch_leak_caller_binding_matches_node() {
    // case 未执行 + 声明后 IIFE 写：调用方读见写值。
    let noexec_write = eval_str(
        "(function(){ eval('switch(2){case 1: function s1(){} } (function(){ s1=456; })();'); return s1; })()",
    );
    assert_eq!(noexec_write, "456", "switch case 未执行声明后写调用方读应为 456，实际 {noexec_write}");
    // case 未执行 + 无写：调用方读见 undefined。
    let noexec_none = eval_str("(function(){ eval('switch(2){case 1: function s2(){} }'); return typeof s2; })()");
    assert_eq!(
        noexec_none, "undefined",
        "switch case 未执行无写调用方 typeof 应为 undefined，实际 {noexec_none}"
    );
    // case 执行 + 声明前写：函数对象泄漏进槽，覆盖写值。
    let exec_prewritten = eval_str(
        "(function(){ eval('(function(){ s3=9; })(); switch(1){case 1: function s3(){} }'); return typeof s3; })()",
    );
    assert_eq!(
        exec_prewritten, "function",
        "switch case 执行声明前写调用方 typeof 应为 function，实际 {exec_prewritten}"
    );
    // case 执行 + 无写：调用方读见函数对象。
    let exec_none = eval_str("(function(){ eval('switch(1){case 1: function s4(){} }'); return typeof s4; })()");
    assert_eq!(exec_none, "function", "switch case 执行无写调用方 typeof 应为 function，实际 {exec_none}");
    // 未捕获名（无嵌套闭包引用）：镜像回退函数对象。
    let uncaptured = eval_str("(function(){ eval('{ function s5(){} }'); return typeof s5; })()");
    assert_eq!(uncaptured, "function", "未捕获泄漏名调用方 typeof 应为 function，实际 {uncaptured}");
}
