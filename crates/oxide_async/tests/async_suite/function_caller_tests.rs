//! Function caller 遗留访问语义：严格调用方进入 sloppy callee 后，
//! callee 的 own caller 数据属性读取抛 TypeError。

use crate::support;

fn eval(source: &str) -> String {
    let mut vm = support::new_vm_with_default_service();
    let result = support::run(&mut vm, source).unwrap();
    support::to_str(&vm, result)
}

#[test]
fn strict_caller_in_sloppy_callee_caller_throws() {
    assert_eq!(
        eval(
            "\"use strict\"; function inner() {} function outer() { return inner.caller } try { outer(); 'none' } catch (e) { e instanceof TypeError ? 'throws' : e.name }"
        ),
        "throws"
    );
}

#[test]
fn sloppy_caller_in_sloppy_callee_caller_returns_caller() {
    assert_eq!(
        eval(
            "var inner = function() {}; var callerFn = Function(\"inner(); return inner.caller === callerFn\"); callerFn()"
        ),
        "true"
    );
}

#[test]
fn inline_sloppy_caller_is_recorded_as_callee_caller() {
    assert_eq!(
        eval(
            "var inner = function() {}; var result; var callback = Function(\"inner(); result = inner.caller === callback\"); [1].forEach(callback); result"
        ),
        "true"
    );
}
