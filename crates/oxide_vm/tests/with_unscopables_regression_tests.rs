use std::sync::Arc;

use oxide_compiler::compiler::Compiler;
use oxide_compiler::DefaultCompilerService;
use oxide_parser::Allocator;
use oxide_vm::vm::Vm;

fn eval(source: &str) -> String {
    let allocator = Allocator::default();
    let program = match oxide_parser::parse(&allocator, source) {
        Ok(p) => p,
        Err(e) => return format!("parse error: {}", e[0].message),
    };
    let module = match Compiler::new().compile(&program) {
        Ok(m) => m,
        Err(e) => return format!("compile error: {e}"),
    };
    let mut vm = Vm::new();
    vm.set_compiler_service(Arc::new(DefaultCompilerService));
    match vm.run(&Arc::new(module)) {
        Ok(result) => format!("{result}"),
        Err(e) => format!("vm error: {e}"),
    }
}

// 回归语料 1：with 对象的 has 陷阱计数。空对象上 `with(proxy){ Object; }`，
// 对象未命中时只发一条 has（第 2 次 IN 复查不触发）。
#[test]
fn with_empty_object_miss_emits_one_has() {
    assert_eq!(
        eval(
            "var calls=0; var proxy=new Proxy({},{has:function(){calls++;return false;}}); \
             with(proxy){ Object; } calls===1"
        ),
        "true",
        "空对象未命中时只发一条 has，第 2 次 IN 复查不触发"
    );
}

// 回归语料 3：三层闭包读中间层局部名，with 对象带同名属性。当前树实测得
// from-object，期望 mid-local（P2 跨空间比较缺陷，本任务不修，只钉现状）。
#[test]
fn three_layer_closure_reads_middle_local_name() {
    assert_eq!(
        eval(
            "var obj={v:'from-object'}; \
             function outer(){ with(obj){ return function mid(){ var v='mid-local'; \
             return function inner(){ return v; }; }; } } \
             outer()()() === 'from-object'"
        ),
        "true",
        "三层闭包读中间层局部名当前得 from-object（期望 mid-local，缺陷另立）"
    );
}

// 复查为假的四条出口：with 对象确有该属性，第一次存在性判定为真；
// Symbol.unscopables 的取值器返回一个对象，它的该名字取值器在被读时先把
// with 对象上的那个属性删掉再返回 false。过滤判「不阻塞」，命中臂之后的
// 第 2 次 IN 复查就落到「属性已经没了」。四条出口分别钉住读路非严格、
// 读路严格、写路非严格、写路严格。
const UNSCOPABLES_DELETE: &str = "var o={x:1,get [Symbol.unscopables](){return {get x(){delete o.x;return false;}};}};";

// 读路非严格：复查为假读回 undefined，不向外层查找。
#[test]
fn with_recheck_read_nonstrict_returns_undefined() {
    assert_eq!(
        eval(&format!("{UNSCOPABLES_DELETE} var r; with(o){{ r = x; }} r === undefined")),
        "true",
        "复查为假读回 undefined，不向外层查找"
    );
}

// 读路严格：with 语句须在非严格代码里（严格模式禁止 with），读取落在
// with 块内的严格函数里；复查为假抛 ReferenceError。
#[test]
fn with_recheck_read_strict_throws_reference_error() {
    let s = eval(&format!("{UNSCOPABLES_DELETE} with(o){{ (function(){{ 'use strict'; return x; }})() }}"));
    assert!(
        s.contains("ReferenceError") && s.contains("x is not defined"),
        "复查为假严格模式应抛 ReferenceError，实际 {s}"
    );
}

// 写路非严格：复查为假仍 Set（物化属性），不向外层查找。
#[test]
fn with_recheck_write_nonstrict_still_sets() {
    assert_eq!(
        eval(&format!("{UNSCOPABLES_DELETE} with(o){{ x = 123; }} o.x === 123")),
        "true",
        "复查为假非严格仍写对象属性并物化"
    );
}

// 写路严格：with 语句在非严格代码里，赋值落在 with 块内的严格函数里；
// 复查为假抛 ReferenceError。
#[test]
fn with_recheck_write_strict_throws_reference_error() {
    let s = eval(&format!("{UNSCOPABLES_DELETE} with(o){{ (function(){{ 'use strict'; x = 123; }})() }}"));
    assert!(
        s.contains("ReferenceError") && s.contains("x is not defined"),
        "复查为假严格模式应抛 ReferenceError，实际 {s}"
    );
}

// 嵌套 with 读路：内层域对象无该属性，名字应回退到外层域对象。
#[test]
fn nested_with_read_falls_back_to_outer_domain_object() {
    assert_eq!(
        eval("var o1={n:1},o2={}; with(o1){ with(o2){ n } }"),
        "1",
        "内层域对象未命中，名字回退到外层域对象"
    );
}

// 嵌套 with 读路：内层域对象被 Symbol.unscopables 阻塞的名字，
// 同样回退到外层域对象。
#[test]
fn nested_with_read_blocked_name_falls_back_to_outer_domain_object() {
    assert_eq!(
        eval(
            "var o1={n:1},o2={n:2,get [Symbol.unscopables](){return {n:true};}}; \
             with(o1){ with(o2){ n } }"
        ),
        "1",
        "被 unscopables 阻塞的名字回退到外层域对象"
    );
}

// 嵌套 with 读路：内层域对象未命中，回退到外层域对象（即使全局有同名 var）。
#[test]
fn nested_with_read_outer_domain_object_shadows_global_var() {
    assert_eq!(
        eval("var n=7; var o1={n:1},o2={}; with(o1){ with(o2){ n } }"),
        "1",
        "内层域对象未命中，回退到外层域对象（全局同名 var 被遮蔽）"
    );
}

// 嵌套 with 写路：内层域对象无该属性，写回退到外层域对象。
#[test]
fn nested_with_write_falls_back_to_outer_domain_object() {
    assert_eq!(
        eval("var o1={n:1},o2={}; with(o1){ with(o2){ n = 5; } } o1.n === 5 && !('n' in o2)"),
        "true",
        "写回退到外层域对象，内层域对象不多出属性"
    );
}
