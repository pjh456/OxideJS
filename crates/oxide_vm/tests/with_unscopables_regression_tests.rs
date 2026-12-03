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
