//! 块内 `if` 支臂裸函数声明与同名 `var` 的绑定归属：Annex B 下支臂函数声明属
//! 隐式支臂块，其名在 var 面落函数/全局作用域 `var`，不得在外层块建块级绑定
//! 遮蔽该 `var`；块内前读须见 `var` 值、外层读须见支臂求值写回。
//!
//! 覆盖：块内前读/typeof 前读/后读、`if(false)` 未求值支、标签包裹支臂、支臂
//! 前 `var` 重赋值、块外后读、外层词法/形参同名不覆写、嵌套 `if`/`else if` 支臂
//! （eval 顶层与形参抑制面）、容器（循环/`with`/标签）内嵌套 `if` 支臂、只读三
//! 常量名支臂、strict 早期错误、非 eval 位置词法压掉（同块/祖先 let 压掉支臂
//! 函数、catch 参数豁免写回承载）与对照表 8 行验收。

use oxide_types::value::JsValue;

use crate::support;

/// 求值返回完成值。JsValue 的堆对象随 VM 析构消亡，调用方只用 as_int / as_bool /
/// is_undefined 等立即值访问器；要字符串内容走 eval_str。
fn eval(source: &str) -> Result<JsValue, String> {
    let mut vm = support::new_vm_with_default_service();
    support::run(&mut vm, source).map_err(|e| e.message)
}

/// 求值为字符串的用例：函数内新建 VM，字符串内容在 VM 存活期内经 support::to_str 拷出。
fn eval_str(source: &str) -> Result<String, String> {
    let mut vm = support::new_vm_with_default_service();
    let value = support::run(&mut vm, source).map_err(|e| e.message)?;
    if value.is_string() {
        Ok(support::to_str(&vm, value))
    } else {
        Err(format!("expected string, got {value:?}"))
    }
}

#[test]
fn if_arm_fn_var_read_before_branch_sees_var() {
    // 主形：支臂前读与支臂同名的块内 `var`，须见 `var` 已写的 1，
    // 不得取到支臂块绑定槽的陈旧值。
    let source = "function f(){ var g=1; { var r=g; if(true) function g(){return 2}; return r } } f()";
    assert_eq!(eval(source).unwrap().as_int(), 1);
}

#[test]
fn if_arm_fn_var_typeof_before_branch_sees_var() {
    // 主形变体：支臂前 `typeof` 读同名 `var`，须见 "number"。
    let source = "function f(){ var g=1; { var t=typeof g; if(true) function g(){return 2}; return t } } f()";
    assert_eq!(eval_str(source).unwrap(), "number");
}

#[test]
fn if_arm_fn_var_read_before_untaken_branch_sees_var() {
    // if(false) 支臂不求值：块外后读仍见 `var` 值 1。
    let source = "function f(){ var g=1; { if(false) function g(){}; } return g } f()";
    assert_eq!(eval(source).unwrap().as_int(), 1);
}

#[test]
fn if_arm_fn_var_read_after_taken_branch_calls_arm_fn() {
    // 支臂求值后块内读：闭包已写回同名 `var`，调用得支臂返回值 2。
    let source = "function f(){ var g=1; { if(true) function g(){return 2}; return g() } } f()";
    assert_eq!(eval(source).unwrap().as_int(), 2);
}

#[test]
fn labeled_if_arm_fn_var_read_before_branch_sees_var() {
    // 标签包裹的 if 支臂走同一路径：支臂前 `typeof` 见 `var` 值 "number"。
    let source = "function f(){ var g=1; { var t=typeof g; l: if(true) function g(){return 2}; return t } } f()";
    assert_eq!(eval_str(source).unwrap(), "number");
}

#[test]
fn if_arm_fn_var_reassigned_between_reads() {
    // 前读记为 `var` 原值、支臂求值写回后读为函数：读数与求值顺序一致。
    // 结果经布尔比对，避免在 VM 释放后读取拼接字符串指针。
    let source = "function f(){ var g=1; { var r=g; var g=2; if(true) function g(){return 2}; \
                  return r + ' ' + typeof g === '1 function' } } f()";
    assert!(eval(source).unwrap().as_bool());
}

#[test]
fn if_arm_fn_var_outer_read_after_block_is_fn() {
    // 块外后读：支臂闭包经外层 `var` 写回泄漏块外，`typeof` 见 "function"。
    let source = "function f(){ var g=1; { if(true) function g(){return 2}; } return typeof g } f()";
    assert_eq!(eval_str(source).unwrap(), "function");
}

#[test]
fn if_arm_fn_keeps_outer_let_binding() {
    // 守卫：函数体顶层 `let` 与嵌套块内支臂函数同名时，支臂不覆写该词法绑定。
    let source = "function f(){ let g=1; { if(true) function g(){} } return g } f()";
    assert_eq!(eval(source).unwrap().as_int(), 1);
}

#[test]
fn if_arm_fn_keeps_outer_param_binding() {
    // 守卫：形参与嵌套块内支臂函数同名时，支臂不覆写形参值。
    let source = "function f(g){ { if(true) function g(){} } return g } f(42)";
    assert_eq!(eval(source).unwrap().as_int(), 42);
}

#[test]
fn if_arm_fn_param_typeof_inside_block_sees_param() {
    // 形参同名时块内读须见形参值，支臂函数不建块级绑定。
    let source = "function f(g){ { var t=typeof g; if(true) function g(){return 2}; return t } } f(42)";
    assert_eq!(eval_str(source).unwrap(), "number");
}

#[test]
fn if_arm_fn_param_second_branch_does_not_reuse_first_binding() {
    // 两个支臂各自压掉，第二次声明不得复用第一次自建的块绑定，块内读仍见形参。
    let source =
        "function f(g){ { if(true) function g(){return 1}; if(true) function g(){return 2}; return typeof g } } f(42)";
    assert_eq!(eval_str(source).unwrap(), "number");
}

#[test]
fn nested_else_if_arm_fn_eval_top_level_keeps_block_binding() {
    // 嵌套 `else if` 支臂在 eval 顶层无外层 var 面承载：须下钻到叶子并建块级
    // 绑定，否则声明点无绑定可物化而报 `Identifier is not defined`。
    let source = "eval(\"{ if(false) {} else if(true) function g(){}; typeof g }\")";
    assert_eq!(eval_str(source).unwrap(), "function");
}

#[test]
fn nested_if_if_arm_fn_eval_top_level_keeps_block_binding() {
    // 嵌套 `if` 支臂（不带 `else`）同形：逐层下钻后叶子建块级绑定。
    let source = "eval(\"{ if(true) if(true) function g(){}; typeof g }\")";
    assert_eq!(eval_str(source).unwrap(), "function");
}

#[test]
fn nested_else_if_arm_fn_keeps_outer_param_binding() {
    // 形参抑制面嵌套 `else if`：支臂闭包写块槽，块外读仍见形参 42。
    let source = "function f(g){ { if(false){} else if(true) function g(){} } return g } f(42)";
    assert_eq!(eval(source).unwrap().as_int(), 42);
}

#[test]
fn if_arm_fn_named_undefined_at_script_top_keeps_block_binding() {
    // 脚本顶层只读三常量无外层 var 绑定承载：块内支臂须建块级绑定，
    // 否则声明点无绑定可物化而编译错。
    let source = "{ if(true) function undefined(){} }";
    assert!(eval(source).unwrap().is_undefined());
}

#[test]
fn if_arm_fn_named_nan_at_script_top_keeps_block_binding() {
    // 同只读三常量面：`NaN` 名为只读全局内置，块内支臂须建块级绑定。
    let source = "{ if(true) function NaN(){} }";
    assert!(eval(source).unwrap().is_undefined());
}

#[test]
fn container_do_if_arm_fn_eval_top_level_keeps_block_binding() {
    // 支臂为 `do` 容器、容器体内嵌套 `if` 子句函数：eval 顶层无外层 var 面承载，
    // 须下钻容器到叶子并建块级绑定，否则声明点无绑定可物化而报未定义。
    let source = "eval(\"{ if(true) do if(true) function g(){} while(false); typeof g }\")";
    assert_eq!(eval_str(source).unwrap(), "function");
}

#[test]
fn container_while_if_arm_fn_keeps_outer_param_binding() {
    // 支臂为 `while` 容器、容器体内嵌套 `if` 子句函数同名形参：门控须下钻容器
    // 到达叶子并为抑制名建块槽，支臂不覆写形参值。
    let source = "function f(g){ { if(true) while(false) if(true) function g(){} } return g } f(42)";
    assert_eq!(eval(source).unwrap().as_int(), 42);
}

#[test]
fn container_do_if_arm_fn_keeps_outer_param_binding() {
    // 同形但容器体求值一次：门控失效时闭包会写进形参槽，`return g` 变函数对象。
    let source = "function f(g){ { if(true) do if(true) function g(){} while(false) } return g } f(42)";
    assert_eq!(eval(source).unwrap().as_int(), 42);
}

#[test]
fn if_arm_fn_strict_is_early_error() {
    // strict 代码中 if 子句内的函数声明是早期错误（Annex B 仅 sloppy）。
    let err = eval("'use strict'; if(true) function g(){}").unwrap_err();
    assert!(err.to_string().contains("Invalid function declaration"), "got: {err}");
}

// ── 验收：对照表 8 行与 node v20.19.2 一致（任务 204）──

#[test]
fn acceptance_row1_let_then_if_arm_fn_typeof_undefined() {
    // 行 1：块内 let 压掉支臂函数，typeof 见 undefined。
    let source = "{ let f; if(true) function f(){} typeof f }";
    assert_eq!(eval_str(source).unwrap(), "undefined");
}

#[test]
fn acceptance_row2_let_init_then_if_arm_fn_keeps_value() {
    // 行 2：支臂函数不覆写同块 let 的初始化值。
    let source = "{ let f = 42; if(true) function f(){} f }";
    assert_eq!(eval(source).unwrap().as_int(), 42);
}

#[test]
fn acceptance_row3_function_body_let_then_if_arm_fn() {
    // 行 3：函数体口径同判。IIFE 无 return，完成值为 undefined。
    let source = "(function t(){ { let f; if(true) function f(){} typeof f } })()";
    assert!(eval(source).unwrap().is_undefined());
}

#[test]
fn acceptance_row4_if_arm_fn_then_let_typeof_undefined() {
    // 行 4：let 声明在支臂函数之后，词法声明列表内提升仍压掉支臂。
    let source = "{ if(true) function f(){} let f; typeof f }";
    assert_eq!(eval_str(source).unwrap(), "undefined");
}

#[test]
fn acceptance_row5_switch_case_let_then_if_arm_fn() {
    // 行 5：switch case 内 let 压掉支臂函数。
    let source = "(function(){ switch(0){default: let f; if(true) function f(){} return typeof f} })()";
    assert_eq!(eval_str(source).unwrap(), "undefined");
}

#[test]
fn multi_case_switch_if_arm_fn_case1_let_suppresses_case2_carrier() {
    // CaseBlock 是单一词法环境：case 1 的 let 压掉 case 2 if 支臂函数的
    // 外层 var 承载，函数体与脚本顶层块外 typeof 均为 undefined。
    let inner = "(function F(){ switch(1){ case 1: let f; case 2: if(true) function f(){} } return typeof f })()";
    assert_eq!(eval_str(inner).unwrap(), "undefined");
    let outer = "switch(1){ case 1: let f; case 2: if(true) function f(){} } typeof f";
    assert_eq!(eval_str(outer).unwrap(), "undefined");
}

#[test]
fn acceptance_row6_ancestor_let_suppresses_carrier() {
    // 行 6：祖先函数体 let 压掉支臂函数——不建外层 var 承载，块内 typeof 与
    // 块外 typeof 均 undefined（对照表拆成两断言，避开既有 concat 形符号混淆）。
    let inner = "(function F(){ let f; var r; { if(true) function f(){} r=typeof f } return r })()";
    assert_eq!(eval_str(inner).unwrap(), "undefined");
    let outer = "(function F(){ let f; { if(true) function f(){} } return typeof f })()";
    assert_eq!(eval_str(outer).unwrap(), "undefined");
}

#[test]
fn acceptance_row7_inner_block_let_only_shadows_inner() {
    // 行 7：let 只压内层块内位置，支臂函数在块外仍见 var 承载的函数对象。
    let inner = "(function u(){ var r; { { let g; } if(true) function g(){} r=typeof g } return r })()";
    assert_eq!(eval_str(inner).unwrap(), "function");
    let outer = "(function u(){ { { let g; } if(true) function g(){} } return typeof g })()";
    assert_eq!(eval_str(outer).unwrap(), "function");
}

#[test]
fn acceptance_row8_same_block_fn_and_let_is_real_error() {
    // 行 8：同块直接成员的函数与 let 同名是真错，不得剔除。
    let err = eval("{ let g; function g(){} }").unwrap_err();
    assert!(err.to_string().contains("already been declared"), "got: {err}");
}

#[test]
fn acceptance_catch_param_block_fn_writes_var_carrier() {
    // B.3.5 豁免形：绑定标识符 catch 参数不入抑制集，catch 内块函数写回 var
    // 承载，catch 块外 typeof 见函数对象（test262 no-skip-try 三面钉锁）。
    let source = "try { throw null } catch (f) { { function f() { return 123 } } } typeof f";
    assert_eq!(eval_str(source).unwrap(), "function");
}
