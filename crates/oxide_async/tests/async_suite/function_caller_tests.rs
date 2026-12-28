//! Function caller 遗留访问语义：严格调用方进入 sloppy callee 后，callee 的
//! own caller 数据属性读取抛 TypeError。严格 eval 帧调用方写 null，native 调用方
//! 不抛错，从未调用的 sloppy 函数读 caller 返回 null。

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

#[test]
fn eval_strict_frame_caller_is_null() {
    // 严格 eval 帧（源码自带指令）调用的 sloppy 函数，own caller 写 null。
    assert_eq!(eval("function sf(){ return sf.caller === null; } eval('\"use strict\"; sf();')"), "true");
}

#[test]
fn native_callback_caller_no_throw() {
    // native 回调（sort 比较器）调用的函数读 own caller，native 调用方不抛错。
    assert_eq!(
        eval("var t = function(){}; var r; [3,1,2].sort(function(a,b){ t(); r = t.caller; }); typeof r"),
        "function"
    );
}

#[test]
fn getter_reads_never_called_caller_null() {
    // native getter 内读从未调用的 sloppy 函数 caller，返回 null 不抛错。
    assert_eq!(
        eval("function g(){}; var o = { get c(){ return g.caller === null; } }; [1].forEach(function(){ o.c; }); o.c"),
        "true"
    );
}
