//! switch CaseBlock 块作用域：case 内函数/词法声明按块绑定，switch 外不可见；
//! sloppy 下 case 内函数声明的外层 var 半仍按 Annex B 写回，块绑定在 CaseBlock
//! 入口即持有函数对象（声明点前读命中函数）。
//!
//! 覆盖：strict 不泄漏、声明点前读、跨 case 可见、同名重复源序末位、lexical
//! （let/const/class）不泄漏与遮蔽、嵌套块隔离、var 穿透提升、标签直接子体、
//! 捕获逃逸、块绑定与外层 var 独立、重复声明拒绝、完成值守卫。

use std::sync::Arc;

use oxide_compiler::compiler::Compiler;
use oxide_compiler::DefaultCompilerService;
use oxide_types::value::JsValue;
use oxide_vm::vm::Vm;

fn eval(source: &str) -> Result<JsValue, String> {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).map_err(|e| format!("Parse: {:?}", e))?;
    let module = Compiler::new().compile(&program).map_err(|e| format!("Compile: {}", e))?;
    let mut vm = Vm::new();
    vm.set_compiler_service(Arc::new(DefaultCompilerService));
    vm.run(&Arc::new(module))
}

/// 求值为字符串的用例：断言 `is_string` 后取内容。
fn eval_str(source: &str) -> String {
    let value = eval(source).unwrap();
    assert!(value.is_string(), "expected string, got {value:?}");
    // SAFETY: is_string 已确认值为字符串指针，借用仅在断言语句内消费。
    unsafe { &*value.as_string_ptr() }.as_str().to_string()
}

#[test]
fn switch_case_function_strict_not_leaked() {
    // strict 下 case 内函数声明是 CaseBlock 块绑定，switch 外不可见。
    assert_eq!(eval_str("'use strict'; switch(0){case 0:function g(){}} typeof g"), "undefined");
}

#[test]
fn switch_case_function_read_before_decl() {
    // 块函数在 CaseBlock 入口物化：声明语句前读为函数对象。
    assert_eq!(
        eval_str("function f(){ switch(0){case 0: var t=typeof g; function g(){return 1}; return t } } f()"),
        "function"
    );
}

#[test]
fn switch_case_function_visible_across_cases() {
    // 未命中 case 的函数声明同样参与入口物化，case 选择与环境无关。
    assert_eq!(eval_str("switch(1){case 0:function g(){return 1}; default: typeof g }"), "function");
}

#[test]
fn switch_case_duplicate_function_last_wins() {
    // 同名重复声明共享 CaseBlock 块绑定：入口值取源序末次声明。
    assert_eq!(
        eval("switch(0){case 0:function g(){return 1}; break; case 1:function g(){return 2}} g()")
            .unwrap()
            .as_int(),
        2
    );
}

#[test]
fn switch_case_lexical_not_leaked() {
    // case 内 lexical 属 CaseBlock，switch 外读取抛 ReferenceError。
    let err = eval("switch(0){default:const x=1;} x").unwrap_err();
    assert!(err.contains("is not defined"), "got: {err}");
}

#[test]
fn switch_case_let_shadows_outer() {
    // case 内 let 遮蔽外层同名绑定，switch 外读仍是外层值。
    assert_eq!(eval("let x=1; switch(0){case 0:let x=2;} x").unwrap().as_int(), 1);
}

#[test]
fn switch_case_const_not_leaked() {
    let err = eval("switch(0){case 0:const c=1;} c").unwrap_err();
    assert!(err.contains("is not defined"), "got: {err}");
}

#[test]
fn switch_case_class_not_leaked() {
    assert_eq!(eval_str("switch(0){case 0:class C{}} typeof C"), "undefined");
}

#[test]
fn switch_case_lexical_tdz_before_decl() {
    // 声明点前读 case 内 let：命中 TDZ 占位而非隐式全局。
    let err = eval("function f(){ switch(0){case 0: return x; case 1: let x=1;} } f()").unwrap_err();
    assert!(err.contains("before initialization"), "got: {err}");
}

#[test]
fn switch_case_nested_block_lexical_not_leaked() {
    // case 内嵌套块的 lexical 归嵌套块自身，不泄漏到 CaseBlock。
    assert_eq!(
        eval_str("function f(){ switch(0){case 0:{ let y=3; }} return typeof y; } f()"),
        "undefined"
    );
}

#[test]
fn switch_case_var_hoists_to_function_scope() {
    // var 声明穿透 CaseBlock 提升到函数作用域。
    assert_eq!(
        eval("function f(){ switch(0){case 0: var x=1;} return x; } f()")
            .unwrap()
            .as_int(),
        1
    );
}

#[test]
fn switch_case_labeled_function_leaks_outer() {
    // 标签直接子体函数声明同样按块函数处理，sloppy 外层 var 写回。
    assert_eq!(eval_str("switch(0){case 0: l: function g(){return 1}} typeof g"), "function");
}

#[test]
fn switch_case_function_captured_by_outer() {
    // case 内函数被外层引用（捕获路径）后块外可调用。
    assert_eq!(
        eval("var f; switch(0){case 0: function g(){return 5}; f=g; } f()")
            .unwrap()
            .as_int(),
        5
    );
}

#[test]
fn switch_case_test_closure_captures_case_lexical() {
    // 只出现在 case 选择表达式里的闭包也要进捕获扫描：x 是 CaseBlock 词法绑定，
    // 选择器求值时建立的闭包在 case 体声明后调用，必须读到 'inside'。
    // 字符串比较收敛在引擎内完成，完成值取布尔，避免跨 Vm 生命周期读字符串指针。
    assert!(
        eval("switch(0){case (p=function(){return x;},0): let x='inside';} p() === 'inside'")
            .unwrap()
            .as_bool(),
        "case 选择表达式里的闭包应捕获 case 体词法绑定"
    );
}

#[test]
fn switch_case_function_binding_independent_of_outer_var() {
    // 块级函数（Annex B.3.3）块绑定为可变 var 绑定：体内容器 `f = 123` 覆写块绑定，
    // currentBV 取 123；外层 var 绑定（globalThis.f）独立，仍为函数对象。
    let src = "var r1, r2; (function(){ var initialBV, currentBV; \
        switch(1){case 1: function f(){ initialBV=f; f=123; currentBV=f; return 'decl'; }} \
        var varBinding=f; f(); r1 = initialBV() === 'decl'; \
        r2 = currentBV === 123 && varBinding() === 'decl'; }()); r1 && r2";
    assert!(eval(src).unwrap().as_bool(), "块函数块绑定可变覆写，外层 var 绑定独立");
}

#[test]
fn switch_case_function_let_conflict_rejected() {
    // case 内 let 与函数声明同名：重复声明早期错误。
    let err = eval("switch(0){case 0:let g; function g(){}}").unwrap_err();
    assert!(err.contains("already been declared"), "got: {err}");
}

#[test]
fn switch_case_completion_value_preserved() {
    // CaseBlock 作用域压/弹不影响 switch 完成值收敛。
    assert_eq!(eval("switch(1){case 1: 42}").unwrap().as_int(), 42);
    assert_eq!(eval("switch(2){case 1: 42; default: 7}").unwrap().as_int(), 7);
}

#[test]
fn switch_case_eval_discriminant_leaks_var_to_caller() {
    // eval 调用点位于 switch 判别式：eval 顶层 var q 泄漏到调用方变量环境，
    // switch 外读到 7（卡例形状）。
    assert_eq!(
        eval("function outer(){ switch(eval(\"var q = 7\")){case 1:} return q } outer()")
            .unwrap()
            .as_int(),
        7
    );
}

#[test]
fn switch_case_eval_func_init_caller_no_param() {
    // 带环境 eval（调用方无同名形参）：泄漏块函数名 f 实例化为调用方变量环境的
    // undefined 绑定。init 见 undefined，f=123 更值后 changed 见 123，eval 结束后
    // 全局不建 f 属性（裸 f 抛 ReferenceError）。
    let src = "var init, changed, threw; \
        (function() { eval('init = f; f = 123; changed = f; switch (1) { case 1: function f() { } }'); }()); \
        threw = false; try { f; } catch (e) { threw = true; } \
        (init === undefined) && (changed === 123) && threw";
    assert!(eval(src).unwrap().as_bool(), "init=undefined, changed=123, 全局 f 抛 ReferenceError");
}

#[test]
fn switch_case_eval_func_no_skip_param() {
    // 带环境 eval（调用方有同名形参 f=123）：HasBinding 为真，实例化不覆盖形参值。
    // init 见 123，case 函数声明更新绑定后 after 见函数对象。
    let src = "var init, after; \
        (function(f){ eval('init = f; switch (1) { case 1: function f() { } } after = f;'); }(123)); \
        (init === 123) && (typeof after === 'function')";
    assert!(eval(src).unwrap().as_bool(), "init=123（形参不被覆盖），after 为函数");
}

#[test]
fn switch_dflt_eval_func_init_caller_no_param() {
    // default 子句同 case：泄漏块函数名实例化为调用方变量环境的 undefined 绑定。
    let src = "var init, changed, threw; \
        (function() { eval('init = f; f = 123; changed = f; switch (1) { default: function f() { } }'); }()); \
        threw = false; try { f; } catch (e) { threw = true; } \
        (init === undefined) && (changed === 123) && threw";
    assert!(eval(src).unwrap().as_bool(), "init=undefined, changed=123, 全局 f 抛 ReferenceError");
}

#[test]
fn switch_dflt_eval_func_no_skip_param() {
    // default 子句同 case：形参不被覆盖，default 函数声明更新绑定。
    let src = "var init, after; \
        (function(f){ eval('init = f; switch (1) { default: function f() { } } after = f;'); }(123)); \
        (init === 123) && (typeof after === 'function')";
    assert!(eval(src).unwrap().as_bool(), "init=123（形参不被覆盖），after 为函数");
}

#[test]
fn switch_case_eval_in_case_test_captures_outer_var_for_nested_eval() {
    // 嵌套 eval 在 case.test 内读外层 var z：own_at_nested 使 z 进 outer 捕获集，
    // inner 的 eval 经 upvalue 见 z=5。补扫前 case.test 的 eval 点不被记录，z 无
    // cell，inner 的 eval 读 z 抛 ReferenceError。
    assert_eq!(
        eval("function outer(){ var z = 5; var seen = -1; function inner(){ switch(1){case (seen = eval(\"z\"), 1):} } inner(); return seen; } outer()")
            .unwrap()
            .as_int(),
        5
    );
}

#[test]
fn switch_case_eval_func_bare_assign_writes_back_env() {
    // P1 形态：纯泄漏名（case 未命中、调用方无同名绑定）的裸赋值写回调用方变量
    // 环境。赋值同步落环境对象与 overlay，eval 后调用方内裸读 f 见 123（node
    // 行为），不落隐式全局 ReferenceError。
    let src = "var after; \
        (function() { eval('switch (2) { case 1: function f() { } } f = 123;'); after = f; }()); \
        after === 123";
    assert!(eval(src).unwrap().as_bool(), "eval 后裸读纯泄漏名应见赋值 123");
}

#[test]
fn switch_case_eval_var_bare_assign_writes_back_env() {
    // eval 自身顶层 var 的裸赋值同写回调用方变量环境：赋值后 eval 后调用方内
    // 裸读见 5（node 行为），不是声明旧值 undefined。
    let src = "var after; \
        (function() { eval('var q; q = 5;'); after = q; }()); \
        after === 5";
    assert!(eval(src).unwrap().as_bool(), "eval 后裸读 eval var 应见赋值 5");
}
