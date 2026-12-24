use crate::support;

fn eval(source: &str) -> String {
    let mut vm = support::new_vm_with_default_service();
    match support::run(&mut vm, source) {
        Ok(result) => format!("{result}"),
        Err(e) => e.message,
    }
}

#[test]
fn for_in_null_empty_loop() {
    assert_eq!(eval("var r=0;for(var k in null){r=r+1;}r"), "0", "for-in null iterates zero times");
}

#[test]
fn for_in_undefined_empty_loop() {
    assert_eq!(
        eval("var r=0;for(var k in undefined){r=r+1;}r"),
        "0",
        "for-in undefined iterates zero times"
    );
}

#[test]
fn for_in_null_does_not_execute_body() {
    assert_eq!(
        eval("var hit=false;for(var k in null){hit=true;}hit"),
        "false",
        "for-in null skips the body"
    );
}

#[test]
fn for_in_null_does_not_throw() {
    // 不得产生 "vm error: ..."——静默空循环，然后哨兵值。
    assert_eq!(eval("for(var k in null){} 7"), "7", "for-in null must not throw");
}

#[test]
fn for_in_number_primitive_empty_loop() {
    // 右值经 ToObject 装箱：数字盒无自身可枚举属性，空循环。
    assert_eq!(
        eval("var r=0;for(var k in 42){r=r+1;}r"),
        "0",
        "for-in number primitive iterates zero times"
    );
}
