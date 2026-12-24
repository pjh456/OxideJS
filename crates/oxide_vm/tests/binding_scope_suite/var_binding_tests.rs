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

#[test]
fn eval_var_declaration() {
    // 变量声明语句完成值按规范为空记录（对外 undefined），不回填初始化器值。
    assert_eq!(eval("var x = 42"), "undefined");
}

#[test]
fn eval_multi_stmt_last_value() {
    assert_eq!(eval("1; 2; 3"), "3");
}

#[test]
fn eval_reassignment() {
    assert_eq!(eval("var x = 1; x = 2; x"), "2");
}

#[test]
fn eval_multi_var_declaration() {
    assert_eq!(eval("var x = 1; var y = 2; x + y"), "3");
}

#[test]
fn eval_compound_assignment_reads_old_value_before_rhs() {
    // 复合赋值保规范求值序：先解析引用并读出旧值，再求值 RHS。
    // 右侧副作用把同一变量改写为 10，参与运算的旧值仍是 1，1+10=11。
    assert_eq!(eval("var x=1; x += (x=10)"), "11");
}
