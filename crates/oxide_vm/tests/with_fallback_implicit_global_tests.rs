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

// 规范（ECMA-262 `with` 写解析）：with 对象无该属性且名字未在静态作用域
// 声明时，写落隐式全局——sloppy 物化全局属性；对象命中臂与已声明绑定的
// 回退分支行为不变。严格模式禁止 `with` 语句（解析期 SyntaxError），
// 故回退臂的 strict 抛错分支仅经静态写路径可达。

#[test]
fn with_fallback_undeclared_write_goes_to_implicit_global() {
    assert_eq!(
        eval("var o={}; with(o){x=42;} globalThis.x===42"),
        "true",
        "sloppy with 回退未声明名写物化隐式全局属性"
    );
}

#[test]
fn with_hit_write_stays_on_object() {
    assert_eq!(
        eval("var o={x:1}; with(o){x=42;} o.x===42 && globalThis.x===undefined"),
        "true",
        "with 对象命中臂写对象属性，不落全局"
    );
}

#[test]
fn with_fallback_declared_var_writes_outer_binding() {
    assert_eq!(
        eval(
            "(function(){var o={}, y=0; with(o){y=1;} \
             return y===1 && globalThis.y===undefined;})()"
        ),
        "true",
        "with 回退已声明 var 写外层绑定，不落全局"
    );
}

#[test]
fn with_fallback_compound_undeclared_write_throws() {
    // 复合赋值回退臂走静态复合路径：未声明名旧值读在 lval 求值步抛
    // ReferenceError（未解析引用不可 GetValue，两模式同），不物化隐式全局。
    let s = eval("var o={}; with(o){x+=1;}");
    assert!(
        s.contains("ReferenceError") && s.contains("x is not defined"),
        "with 回退未声明名复合赋值应抛 ReferenceError，实际 {s}"
    );
}

// 规范（ECMA-262 `typeof` 对解析不到的引用）：typeof 不抛 ReferenceError，求值
// "undefined"；with 对象命中的名按属性真实值求类型；普通读取解析不到才抛。
// with 域内的读改走全局词法环境读之后，typeof 若共用普通读的那条指令就会抛错，
// 故 typeof 单独走不抛的全局值读。
#[test]
fn typeof_in_with_unresolvable_yields_undefined() {
    assert_eq!(
        eval("with({a:1}) { typeof noSuchNameAnywhere === 'undefined' }"),
        "true",
        "typeof 对解析不到的名求值 undefined，不得抛 ReferenceError"
    );
}

#[test]
fn typeof_in_with_object_property_yields_real_type() {
    assert_eq!(
        eval("with({b:1}) { typeof b === 'number' }"),
        "true",
        "with 对象命中的名按属性真实值求类型"
    );
}

#[test]
fn typeof_in_with_builtin_name_does_not_throw() {
    assert_eq!(
        eval("with({a:1}) { typeof Math === 'object' }"),
        "true",
        "with 域内 typeof 读内建名走不抛的全局值读"
    );
}

#[test]
fn plain_read_in_with_unresolvable_throws_reference_error() {
    assert!(
        eval("with({a:1}) { noSuchNameAnywhere }").contains("ReferenceError"),
        "普通读取解析不到须抛 ReferenceError，不因 typeof 的豁免一起改掉"
    );
}
