//! 宿主块级 let 跨帧缺口与 with 链层序探针迁移锁定（125.4.7）。
//! 探针源重建自 /tmp/opencode/r12547/（a_block_let.js、b_series.js、wb_probe.js、
//! const_probe.js、const_probe2.js、late_probe.js 与链层序补充 ord1-ord3），
//! 对拍 node 20.19.2 全量一致后迁入。
//!
//! 锁定判别面：
//! - A1-A5：宿主帧块级 let 经嵌套函数帧直接 eval 跨帧读（继承块复制 + upvalue
//!   注入通道），含 with 链形态（A4）与嵌套 eval（A5）。
//! - B4/U1：with 链同名与块级 let 遮蔽次序——块对象最内（块级词法先于 with
//!   对象命中），U1 即 node 的块环境在 with 对象之内。
//! - ord1/ord2：with 对象在函数环境之内——帧级 let 与全局 var 被 with 对象遮蔽。
//! - wb1-wb4：eval 写调用方绑定经写回传播——cell 条目读回进 cell（哨兵守卫），
//!   继承条目经 STORE_UPVALUE 写共享 cell。
//! - const K3/K4/K6/K9：const 写抛 TypeError「Assignment to constant variable.」
//!   （带句点，node 逐字一致）。
//! - LATE/late 系列：块退出后延迟调用，块级名靠环境保活。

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

fn assert_str(got: &str, expected: &str, source: &str) {
    assert!(got == expected, "expected {expected:?}, got {got:?}\nsource: {source}");
}

/// 捕获 eval 写的 TypeError 消息（throw 经 run_str 不可达时用 try/catch 包装）。
fn catch_msg(source: &str) -> String {
    let wrapped = format!("(() => {{ try {{ {source} ; return 'no-throw'; }} catch (e) {{ return e.constructor.name + ': ' + e.message; }} }})()");
    run_str(&wrapped)
}

// ── A1-A5：宿主块级 let 跨帧读 ──

#[test]
fn a1_block_let_nested_fn_eval() {
    let source = "{ let M=1; function c(){ return eval(\"(function(){ return M; })()\"); } c() }";
    assert_str(&run_str(source), "1", source);
}

#[test]
fn a2_block_let_direct_eval() {
    let source = "{ let M=1; function c(){ return eval(\"M\"); } c() }";
    assert_str(&run_str(source), "1", source);
}

#[test]
fn a3_block_let_own_plus_inherited() {
    let source = "{ let M=1; function c(){ let L=2; return eval(\"(function(){ return L+M; })()\"); } c() }";
    assert_str(&run_str(source), "3", source);
}

#[test]
fn a4_block_let_with_chain() {
    let source = "with({k:1}){ let M=1; function c(){ return eval(\"(function(){ return M; })()\"); } c() }";
    assert_str(&run_str(source), "1", source);
}

#[test]
fn a5_nested_eval_with_chain() {
    let source = "with({k:1}){ let M=1; function c(){ return eval(\"eval('(function(){ return M; })()')\"); } c() }";
    assert_str(&run_str(source), "1", source);
}

// ── B4/U1/U8/S5/P1：块级 let 与 with 链、var、免疫对照 ──

#[test]
fn b4_with_chain_block_let() {
    let source = "with({L:9}){ let L=5; function c(){ return eval(\"L\"); } c() }";
    assert_str(&run_str(source), "5", source);
}

#[test]
fn u1_block_let_shadows_with() {
    // 块对象最内：块级 let 先于 with 对象命中（node 的块环境在 with 对象之内）。
    let source = "with({L:9}){ let L=7; eval(\"L\") }";
    assert_str(&run_str(source), "7", source);
}

#[test]
fn u8_block_let_no_with() {
    let source = "{ let M=1; eval(\"M\") }";
    assert_str(&run_str(source), "1", source);
}

#[test]
fn s5_top_var_global_fallback() {
    let source = "{ var M=1; function c(){ return eval(\"M\"); } c() }";
    assert_str(&run_str(source), "1", source);
}

#[test]
fn p1_with_chain_no_block_let() {
    let source = "with({k:1}){ function c(){ let L=2; return eval(\"(function(){ return L; })()\"); } c() }";
    assert_str(&run_str(source), "2", source);
}

// ── 链层序：with 对象在函数环境之内，遮蔽帧级与全局绑定 ──

#[test]
fn ord1_with_shadows_frame_let() {
    let source = "function c(){ let P=1; with({P:9}){ return eval(\"P\") } } c()";
    assert_str(&run_str(source), "9", source);
}

#[test]
fn ord2_with_shadows_global_var() {
    let source = "var Q=1; function c2(){ with({Q:9}){ return eval(\"Q\") } } c2()";
    assert_str(&run_str(source), "9", source);
}

#[test]
fn ord3_block_let_shadows_with_in_caller_frame() {
    let source = "with({R:9}){ function c3(){ let R=2; return eval(\"R\") } c3() }";
    assert_str(&run_str(source), "2", source);
}

// ── B1-B6/Y1：with 链 + 函数帧（125.4.5/125.4.6 基线不回退）──

#[test]
fn b1_with_function_frame_nested_closure() {
    let source = "var o={L:9}; with(o){ function c1(){ let L=2; return eval('(function(){ return L; })()') } c1() }";
    assert_str(&run_str(source), "2", source);
}

#[test]
fn b2_with_function_frame_direct_read() {
    let source = "var o={L:9}; with(o){ function c2(){ let L=2; return eval(\"L\") } c2() }";
    assert_str(&run_str(source), "2", source);
}

#[test]
fn b3_with_function_frame_var() {
    let source = "var o={L:9}; with(o){ function c3(){ var L=2; return eval(\"L\") } c3() }";
    assert_str(&run_str(source), "2", source);
}

#[test]
fn b3_param_with_function_frame() {
    let source = "var o={L:9}; with(o){ function c4(L){ return eval(\"L\") } c4(2) }";
    assert_str(&run_str(source), "2", source);
}

#[test]
fn y1_eval_write_block_let_with_chain() {
    // eval 写块级 let：写后调用方读见新值，with 对象属性不被污染。
    let source = "with(o={L:9}){ function c5(){ let L=2; eval('L=5'); return [L, o.L].join(','); } c5() }";
    assert_str(&run_str(source), "5,9", source);
}

#[test]
fn b6_with_proto_chain_object() {
    let source =
        "with(Object.create({L:9})){ function c6(){ let L=2; return eval('(function(){ return L; })()') } c6() }";
    assert_str(&run_str(source), "2", source);
}

// ── wb1-wb4：eval 写回传播 ──

#[test]
fn wb1_block_let_cell_writeback() {
    let source = "with({k:1}){ let X=1; eval(\"X=2\"); X }";
    assert_str(&run_str(source), "2", source);
}

#[test]
fn wb2_block_let_with_shadow_writeback() {
    let source = "with({X:9}){ let X=1; eval(\"X=2\"); X }";
    assert_str(&run_str(source), "2", source);
}

#[test]
fn wb3_inherited_block_let_upvalue_writeback() {
    // 继承绑定经 upvalue 持真源：写回经 STORE_UPVALUE 落宿主帧 cell。
    let source = "{ let Y=1; function c(){ eval(\"Y=5\"); } c(); Y }";
    assert_str(&run_str(source), "5", source);
}

#[test]
fn wb4_with_chain_inherited_writeback() {
    let source = "with({Z:9}){ let Z=1; function c(){ eval(\"Z=5\"); } c(); Z }";
    assert_str(&run_str(source), "5", source);
}

// ── const 写形态：TypeError 消息带句点（node 逐字一致）──

#[test]
fn k3_host_block_const_write_throws() {
    let source = "{ const K=4; function c(){ eval(\"K=7\"); return K; } c() }";
    assert_str(&catch_msg(source), "TypeError: Assignment to constant variable.", source);
}

#[test]
fn k4_with_chain_const_write_throws() {
    let source = "eval('with({K:9}){ const K=8; function c(){ eval(\"K=7\"); return K; } c(); }')";
    assert_str(&catch_msg(source), "TypeError: Assignment to constant variable.", source);
}

#[test]
fn k6_eval_frame_own_const_write_throws() {
    let source = "eval('const Z=1; Z=2')";
    assert_str(&catch_msg(source), "TypeError: Assignment to constant variable.", source);
}

#[test]
fn k9_eval_frame_const_write_throws_verbatim() {
    let source = "eval('const W=1; W=2')";
    assert_str(&catch_msg(source), "TypeError: Assignment to constant variable.", source);
}

#[test]
fn k5_frame_own_const_write_throws() {
    let source = "eval('with({k:1}){ function c(){ const L=2; eval(\"L=5\"); return L; } c() }')";
    assert_str(&catch_msg(source), "TypeError: Assignment to constant variable.", source);
}

// ── 延迟调用：块退出后块级名靠环境保活 ──

#[test]
fn late_block_escapes_eval_read() {
    let source = "{ let N=3; var late = function(){ return eval(\"(function(){ return N; })()\"); }; } late()";
    assert_str(&run_str(source), "3", source);
}

#[test]
fn late_fn_frame_let() {
    let source = "function f1(){ let x=5; return function(){ return eval(\"x\"); }; } f1()()";
    assert_str(&run_str(source), "5", source);
}

#[test]
fn late_nested_block_let() {
    let source =
        "function f2(){ { let y=6; return function(){ return eval(\"(function(){ return y; })()\"); }; } } f2()()";
    assert_str(&run_str(source), "6", source);
}

#[test]
fn late_top_block_let() {
    let source = "{ let z=7; var g=function(){ return eval(\"(function(){ return z; })()\"); }; } g()";
    assert_str(&run_str(source), "7", source);
}
