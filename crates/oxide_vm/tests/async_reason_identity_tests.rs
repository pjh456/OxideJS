//! 异步拒绝原因与跨原生边界异常值的身份保持回归测试：`throw` 抛出的原始值穿过
//! 微任务边界与原生内置函数边界后必须仍是同一个值（`===` 成立）。引擎把原生调用
//! 的错误展平为文本时，原始值经 uncaught 侧通道传递；兜底路径若先造新错误对象，
//! 拒绝原因的身份就丢了。

use std::sync::Arc;

use oxide_compiler::compiler::Compiler;
use oxide_compiler::DefaultCompilerService;
use oxide_parser::Allocator;
use oxide_vm::promise::promise_settled_value;
use oxide_vm::vm::Vm;

/// 执行源码并格式化顶层结果；Promise 结果取其 drain 后的 settled 值。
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
        Ok(result) => format_value(&vm, result),
        Err(e) => format!("vm error: {e}"),
    }
}

fn format_value(vm: &Vm, val: oxide_vm::JsValue) -> String {
    if val.is_string() {
        format!("\"{}\"", vm.lookup_str(val).unwrap_or_default())
    } else if val.is_object() {
        let obj = unsafe { &*val.as_js_object_ptr() };
        if obj.is_promise_obj() {
            match promise_settled_value(obj) {
                Some((true, v)) => format_value(vm, v),
                Some((false, v)) => format!("<rejected {}>", format_value(vm, v)),
                None => "<pending>".to_string(),
            }
        } else {
            "[object]".to_string()
        }
    } else {
        format!("{val}")
    }
}

/// `onRejected` 处理器接住的无原型对象必须与抛出时同一个体。
#[test]
fn then_reject_handler_keeps_null_proto_object() {
    assert_eq!(
        eval(
            "var s = {__proto__: null};\
             Promise.reject(s).then(null, function (e) { return String(e === s); })"
        ),
        "\"true\""
    );
}

/// `then` fulfilled 处理器内抛出无原型对象：下游拒绝原因须是同一对象。
#[test]
fn then_fulfilled_handler_throw_null_proto_keeps_identity() {
    assert_eq!(
        eval(
            "var s = {__proto__: null};\
             Promise.resolve().then(function () { throw s; }).then(null, function (e) { return String(e === s); })"
        ),
        "\"true\""
    );
}

/// 抛出非 Error 原始值 42：拒绝原因必须仍是数值 42，不得被替换成错误对象。
#[test]
fn async_func_throw_number_reason_is_number() {
    assert_eq!(
        eval(
            "(async function () { throw 42; })().then(null, function (e) { \
             return String(e === 42) + ':' + String(typeof e); })"
        ),
        "\"true:number\""
    );
}

/// 抛出 `TypeError` 实例：拒绝原因须是同一实例（`===` 与 instanceof 同时成立）。
#[test]
fn async_func_throw_type_error_instance_keeps_identity() {
    assert_eq!(
        eval(
            "var e = new TypeError('boom');\
             (async function () { throw e; })().then(null, function (r) { \
             return String(r === e) + ':' + String(r instanceof TypeError); })"
        ),
        "\"true:true\""
    );
}

/// await 之后的抛出（跨一次微任务恢复）：拒绝原因身份不变。
#[test]
fn async_func_throw_after_await_keeps_identity() {
    assert_eq!(
        eval(
            "var s = {__proto__: null};\
             (async function () { await null; throw s; })().then(null, function (e) { return String(e === s); })"
        ),
        "\"true\""
    );
}

/// 拒绝原因连续穿越两次 `then` 重抛（嵌套微任务窗口）：身份不得中途被替换。
#[test]
fn rejection_rethrown_across_two_microtasks_keeps_identity() {
    assert_eq!(
        eval(
            "var s = {__proto__: null};\
             Promise.reject(s).then(null, function (e) { throw e; }).then(null, function (e) { \
             return String(e === s); })"
        ),
        "\"true\""
    );
}

/// async 生成器体内抛出：`next()` 拒绝原因须是同一对象。
#[test]
fn async_generator_body_throw_keeps_identity() {
    assert_eq!(
        eval(
            "var s = {__proto__: null};\
             (async function* () { throw s; })().next().then(null, function (e) { return String(e === s); })"
        ),
        "\"true\""
    );
}

/// async-from-sync：同步迭代器 `next()` 抛出原始值，拒绝原因须是同一对象。
#[test]
fn async_from_sync_next_throw_keeps_identity() {
    assert_eq!(
        eval(
            "var s = {__proto__: null};\
             var it = { [Symbol.iterator]() { return { next() { throw s; } }; } };\
             (async function* () { for await (const x of it) { } })().next().then(null, function (e) { \
             return String(e === s); })"
        ),
        "\"true\""
    );
}

/// async-from-sync：`next()` 抛出 `TypeError` 实例，拒绝原因须是同一实例。
#[test]
fn async_from_sync_next_throw_type_error_keeps_identity() {
    assert_eq!(
        eval(
            "var e = new TypeError('sync-next');\
             var it = { [Symbol.iterator]() { return { next() { throw e; } }; } };\
             (async function* () { for await (const x of it) { } })().next().then(null, function (r) { \
             return String(r === e); })"
        ),
        "\"true\""
    );
}

/// async-from-sync 内层 `return()` 也抛出原始值：循环体抛出的原因不得被 `return()`
/// 抛出的残留值替换（按规范在途异常优先）。
#[test]
fn async_from_sync_return_throw_does_not_replace_body_reason() {
    assert_eq!(
        eval(
            "var body = {__proto__: null};\
             var bye = {__proto__: null};\
             var it = { [Symbol.iterator]() { return { \
             next() { return { value: 1, done: false }; }, return() { throw bye; } }; } };\
             (async function* () { for await (const x of it) { throw body; } })().next().then(null, function (e) { \
             return String(e === body); })"
        ),
        "\"true\""
    );
}

/// async 函数体内 `for await` 的 `return()` 抛出：拒绝原因仍是循环体抛出的原始值。
#[test]
fn async_func_for_await_close_preserves_body_reason() {
    assert_eq!(
        eval(
            "var body = {__proto__: null};\
             var bye = {__proto__: null};\
             var it = { [Symbol.asyncIterator]() { return { \
             next() { return Promise.resolve({ value: 1, done: false }); }, return() { throw bye; } }; } };\
             (async function () { try { for await (const x of it) { throw body; } } catch (e) { return e === body; } })() \
             .then(function (ok) { return String(ok); })"
        ),
        "\"true\""
    );
}

/// 模板字符串插值项的 `toString` 抛出原始值：同一性不得被展平后的文本替换
/// （ECMA-262 §13.8.4.3 RuntimeError 原样上抛）。
#[test]
fn template_literal_tostring_throw_keeps_identity() {
    assert_eq!(
        eval(
            "var s = {__proto__: null};\
             var o = { toString: function () { throw s; } };\
             var r; try { `a${o}b`; } catch (e) { r = e === s; } String(r);"
        ),
        "\"true\""
    );
}

/// 模板字符串在 async 函数内抛出：拒绝原因须是同一对象。
#[test]
fn async_template_literal_reject_reason_keeps_identity() {
    assert_eq!(
        eval(
            "var s = {__proto__: null};\
             var o = { toString: function () { throw s; } };\
             (async function () { `a${o}b`; })().then(null, function (e) { return String(e === s); })"
        ),
        "\"true\""
    );
}

/// `Object.assign` 读源对象访问器属性时抛出原始值：同一性不得被新错误对象替换
/// （ECMA-262 §20.1.1.1.3 CopyDataProperties 的 Get 原样上抛）。
#[test]
fn object_assign_source_getter_throw_keeps_identity() {
    assert_eq!(
        eval(
            "var s = {__proto__: null};\
             var r; try { Object.assign({}, {get x() { throw s; }}); } catch (e) { r = e === s; } String(r);"
        ),
        "\"true\""
    );
}

/// `Object.assign` 触发目标对象 setter 抛出原始值：同一性同样不得被替换
/// （§20.1.1.1.3 Set(to, key, value, true) 原样上抛）。
#[test]
fn object_assign_target_setter_throw_keeps_identity() {
    assert_eq!(
        eval(
            "var s = {__proto__: null};\
             var target = { set x(v) { throw s; } };\
             var r; try { Object.assign(target, {x: 1}); } catch (e) { r = e === s; } String(r);"
        ),
        "\"true\""
    );
}

/// 数组迭代器读类数组 `length` 时抛出原始值：`next()` 的异常须是同一对象
/// （§23.1.3.4 Array Iterator next 的 Length Get 原样上抛）。
#[test]
fn array_iterator_length_getter_throw_keeps_identity() {
    assert_eq!(
        eval(
            "var s = {__proto__: null};\
             var it = Array.prototype.values.call({ get length() { throw s; } });\
             var r; try { it.next(); } catch (e) { r = e === s; } String(r);"
        ),
        "\"true\""
    );
}

/// 同一条约定覆盖 `keys`/`entries` 两种迭代器种类。
#[test]
fn array_iterator_keys_entries_length_throw_keeps_identity() {
    assert_eq!(
        eval(
            "var s = {__proto__: null};\
             var k = Array.prototype.keys.call({ get length() { throw s; } });\
             var e2 = Array.prototype.entries.call({ get length() { throw s; } });\
             var a; try { k.next(); } catch (e) { a = e === s; }\
             var b; try { e2.next(); } catch (e) { b = e === s; } String(a) + ':' + String(b);"
        ),
        "\"true:true\""
    );
}

/// 兜底路径不得误取残留值：目标属性不可写时引擎自己造的 TypeError 仍是 TypeError
/// （侧通道为空时按文本重建错误对象的既有口径不变）。
#[test]
fn object_assign_engine_failure_still_type_error() {
    assert_eq!(
        eval(
            "var target = Object.freeze({x: 1});\
             var r; try { Object.assign(target, {x: 2}); } catch (e) { r = String(e instanceof TypeError); } r;"
        ),
        "\"true\""
    );
}
