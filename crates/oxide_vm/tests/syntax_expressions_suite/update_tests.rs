//! 自增自减运算符语义测试：前缀/后缀、变量与表达式、字符串强制与 NaN。

use crate::support;

fn eval(source: &str) -> String {
    let mut vm = support::new_vm_with_default_service();
    match support::run(&mut vm, source) {
        Ok(result) => format!("{result}"),
        Err(e) => e.message,
    }
}

#[test]
fn eval_inc_pre() {
    assert_eq!(eval("var x=0; ++x; x"), "1");
}

#[test]
fn eval_inc_pre_expr() {
    assert_eq!(eval("var x=0; ++x"), "1");
}

#[test]
fn eval_inc_post_var() {
    assert_eq!(eval("var x=0; x++; x"), "1");
}

#[test]
fn eval_inc_post_expr() {
    assert_eq!(eval("var x=0; x++"), "0");
}

#[test]
fn eval_dec_pre() {
    assert_eq!(eval("var x=5; --x; x"), "4");
}

#[test]
fn eval_dec_pre_expr() {
    assert_eq!(eval("var x=5; --x"), "4");
}

#[test]
fn eval_dec_post_var() {
    assert_eq!(eval("var x=5; x--; x"), "4");
}

#[test]
fn eval_dec_post_expr() {
    assert_eq!(eval("var x=5; x--"), "5");
}

#[test]
fn eval_inc_string_coerce() {
    assert_eq!(eval("var x='5'; ++x"), "6");
}

#[test]
fn eval_inc_nan() {
    assert_eq!(eval("var x='hello'; ++x"), "NaN");
}

#[test]
fn eval_multi_update() {
    assert_eq!(eval("var x=1; x++; x; ++x"), "3");
}

#[test]
fn eval_inc_post_in_assign() {
    assert_eq!(eval("var x=0; var y=x++; y"), "0");
}
