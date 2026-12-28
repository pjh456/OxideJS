use crate::support;

fn eval(source: &str) -> String {
    let mut vm = support::new_vm_with_default_service();
    match support::run(&mut vm, source) {
        Ok(result) => format!("{result}"),
        Err(e) => e.message,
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

// with 自增自减的值消费：属性在位、复查为假 sloppy 物化、回退外层三条分支
// 共用同一结果寄存器，调用方读到的必须是本分支写入的值。对照 Node：
// 后缀返回旧值，前缀返回新值。

#[test]
fn with_update_postfix_value_consumed() {
    assert_eq!(eval("(function(){with({z:3}){return z--;}})()"), "3", "with 自减后缀把旧值 3 交给调用方");
}

#[test]
fn with_update_prefix_value_consumed() {
    assert_eq!(eval("(function(){with({z:3}){return ++z;}})()"), "4", "with 自增前缀把新值 4 交给调用方");
}

#[test]
fn with_update_statement_form_writes_back() {
    assert_eq!(
        eval("(function(){var o={z:3}; with(o){z--;} return o.z;})()"),
        "2",
        "with 自减语句形式写回对象属性"
    );
}

#[test]
fn with_update_rhs_read_goes_through_with() {
    assert_eq!(
        eval("(function(){with({z:3}){return z = z + 1;}})()"),
        "4",
        "with 域内赋值右侧读命中对象属性"
    );
}

#[test]
fn with_update_member_write_back() {
    assert_eq!(
        eval("(function(){with({o:{z:3}}){o.z--; return o.z;}})()"),
        "2",
        "with 域内成员自减写回成员对象"
    );
}

#[test]
fn with_update_fallback_value_consumed() {
    assert_eq!(
        eval("(function(){var o={}, z=3; with(o){return z--;}})()"),
        "3",
        "with 未命中时自减回退外层 var 并返回旧值"
    );
}

#[test]
fn with_update_getter_removed_prop_sloppy_materializes_on_object() {
    // getter 读时删掉属性：复查为假，sloppy 物化写回对象数据属性，getter 已把
    // setter 删掉所以 setter 不触发。Node 的 PutValue 此时落全局，oxide 物化
    // 在对象上，分歧由本断言钉住。
    assert_eq!(
        eval("(function(){var o={get z(){delete this.z; return 5;}, set z(v){this.w=v;}}; with(o){z--; return o.z===4 && o.w===undefined && globalThis.z===undefined;}})()"),
        "true",
        "getter 删属性后自减把数据属性 4 物化在对象上，不落全局"
    );
    assert_eq!(
        eval("(function(){var o={get z(){delete this.z; return 5;}}; with(o){return z--;}})()"),
        "5",
        "getter 删属性后自减返回旧值 5"
    );
}
