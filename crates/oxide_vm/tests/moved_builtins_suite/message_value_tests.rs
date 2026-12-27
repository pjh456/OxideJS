//! message_value 迁入测试（原 oxide_runtime_api 单元测，随实现迁 oxide_vm 编译）。

use oxide_builtins_host::message_value::*;
use oxide_vm::PropOps;

use oxide_runtime_api::map::MapInner;
use oxide_runtime_api::set::{SetInner, SetKey};
use oxide_types::object::JsObject;
use oxide_types::private_key::WELL_KNOWN_SYMBOL_COUNT;
use oxide_types::value::JsValue;
use oxide_vm::vm::Vm;
use std::collections::HashSet;
use std::sync::Arc;

use oxide_runtime_api::HostKernel;

/// 编译并执行单脚本，返回 VM 与完成值。
fn eval(source: &str) -> Result<(Vm, JsValue), String> {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).map_err(|e| format!("parse: {:?}", e))?;
    let module = oxide_compiler::compiler::Compiler::new()
        .compile(&program)
        .map_err(|e| format!("compile: {e}"))?;
    let mut vm = Vm::new();
    let result = vm.run(&Arc::new(module)).map_err(|e| e.to_string())?;
    Ok((vm, result))
}

/// 在源 realm detach 一个值（空 transfer 集合）。
fn detach(vm: &mut Vm, value: JsValue) -> Result<MessageValue, JsValue> {
    let empty: HashSet<*const JsObject> = HashSet::new();
    detach_message(vm, value, &empty)
}

/// 在目标 realm rehydrate 一个 `MessageValue`。
fn rehydrate(vm: &mut Vm, value: &MessageValue) -> JsValue {
    rehydrate_message(vm, value)
}

/// 读对象自身属性值（按名称），无则 undefined。
fn obj_prop(vm: &Vm, obj: &JsObject, name: &str) -> JsValue {
    let si = vm.perm_intern(name);
    match vm.get_own_property_slot(obj, si) {
        Some(idx) => obj.get_prop_at(idx),
        None => JsValue::undefined(),
    }
}

#[test]
fn detach_rehydrate_primitives() {
    for src in ["42", "'hello'", "true", "null", "undefined", "1.5", "10n"] {
        let (mut vm, v) = eval(src).unwrap();
        let mv = detach(&mut vm, v).unwrap();
        let mut target = Vm::new();
        let r = rehydrate(&mut target, &mv);
        // rehydrate 产值与源值同类型（跨 realm 原始值恒等）。
        assert_eq!(r.js_type(), v.js_type(), "rehydrate 类型应与源一致: {src}");
        match (src, &mv) {
            ("42", MessageValue::Number(n)) => assert_eq!(*n, 42.0),
            ("'hello'", MessageValue::String(u)) => {
                assert_eq!(String::from_utf16(u).unwrap(), "hello")
            }
            ("true", MessageValue::Boolean(b)) => assert!(*b),
            ("null", MessageValue::Null) => {}
            ("undefined", MessageValue::Undefined) => {}
            ("1.5", MessageValue::Number(n)) => assert_eq!(*n, 1.5),
            ("10n", MessageValue::BigInt(b)) => assert_eq!(b.to_string(), "10"),
            _ => panic!("unexpected: {src} => {mv:?}"),
        }
    }
}

#[test]
fn detach_rehydrate_object() {
    let (mut vm, v) = eval("var o = {a: 1, b: 'x', c: null}; o").unwrap();
    let mv = detach(&mut vm, v).unwrap();
    let mut target = Vm::new();
    let r = rehydrate(&mut target, &mv);
    assert!(r.is_object());
    let cl = unsafe { &*r.as_js_object_ptr() };
    assert_eq!(obj_prop(&target, cl, "a"), JsValue::int(1));
    assert_eq!(target.lookup_str(obj_prop(&target, cl, "b")).unwrap(), "x");
    assert!(obj_prop(&target, cl, "c").is_null());
}

#[test]
fn detach_rehydrate_array() {
    let (mut vm, v) = eval("var a = [1, 'two', null]; a").unwrap();
    let mv = detach(&mut vm, v).unwrap();
    let mut target = Vm::new();
    let r = rehydrate(&mut target, &mv);
    let cl = unsafe { &*r.as_js_object_ptr() };
    assert!(cl.is_array());
    assert_eq!(cl.logical_len(), 3);
    assert_eq!(cl.get_prop_at(0), JsValue::int(1));
    assert_eq!(target.lookup_str(cl.get_prop_at(1)).unwrap(), "two");
    assert!(cl.get_prop_at(2).is_null());
}

#[test]
fn detach_rehydrate_map() {
    let (mut vm, v) = eval("var m = new Map(); m.set('k', 1); m.set(2, 'v'); m").unwrap();
    let mv = detach(&mut vm, v).unwrap();
    let mut target = Vm::new();
    let r = rehydrate(&mut target, &mv);
    let cl = unsafe { &*r.as_js_object_ptr() };
    assert!(cl.is_map());
    let inner = cl.native_data() as *const MapInner;
    assert!(!inner.is_null());
    let entries: Vec<(SetKey, JsValue)> = unsafe { (*inner).iter() }.collect();
    assert_eq!(entries.len(), 2);
}

#[test]
fn detach_rehydrate_set() {
    let (mut vm, v) = eval("var s = new Set([1, 'two', 3]); s").unwrap();
    let mv = detach(&mut vm, v).unwrap();
    let mut target = Vm::new();
    let r = rehydrate(&mut target, &mv);
    let cl = unsafe { &*r.as_js_object_ptr() };
    assert!(cl.is_set());
    let inner = cl.native_data() as *const SetInner;
    assert!(!inner.is_null());
    let entries: Vec<SetKey> = unsafe { (*inner).iter() }.copied().collect();
    assert_eq!(entries.len(), 3);
}

#[test]
fn detach_rehydrate_date() {
    let (mut vm, v) = eval("var d = new Date(1234567890); d").unwrap();
    let mv = detach(&mut vm, v).unwrap();
    let mut target = Vm::new();
    let r = rehydrate(&mut target, &mv);
    let cl = unsafe { &*r.as_js_object_ptr() };
    assert!(cl.is_date_obj());
    assert_eq!(cl.get_prop_at(0), JsValue::float(1234567890.0));
}

#[test]
fn detach_rehydrate_regexp() {
    let (mut vm, v) = eval("var r = /abc/gi; r").unwrap();
    let mv = detach(&mut vm, v).unwrap();
    let mut target = Vm::new();
    let r = rehydrate(&mut target, &mv);
    let cl = unsafe { &*r.as_js_object_ptr() };
    assert!(cl.is_regexp_obj());
    assert_eq!(target.lookup_str(cl.get_regexp_source()).unwrap(), "abc");
    let flags = target.lookup_str(cl.get_regexp_flags()).unwrap();
    assert!(flags.contains('g') && flags.contains('i'), "flags 应含 g 与 i: {flags}");
}

#[test]
fn detach_rehydrate_error() {
    let (mut vm, v) = eval("var e = new TypeError('boom'); e").unwrap();
    let mv = detach(&mut vm, v).unwrap();
    let mut target = Vm::new();
    let r = rehydrate(&mut target, &mv);
    let cl = unsafe { &*r.as_js_object_ptr() };
    assert!(cl.is_error_obj());
    assert_eq!(target.lookup_str(obj_prop(&target, cl, "message")).unwrap(), "boom");
}

#[test]
fn detach_rehydrate_arraybuffer_clone() {
    let (mut vm, v) = eval("var ab = new Uint8Array([1, 2, 3, 4]).buffer; ab").unwrap();
    let mv = detach(&mut vm, v).unwrap();
    let mut target = Vm::new();
    let r = rehydrate(&mut target, &mv);
    let cl = unsafe { &*r.as_js_object_ptr() };
    assert!(cl.is_array_buffer_obj());
    let ptr = oxide_builtins_typed_arrays::array_buffer::array_buffer_payload_ptr(cl).unwrap();
    // SAFETY: ptr 经 array_buffer_payload_ptr 校验为存活载荷盒。
    assert_eq!(unsafe { &*ptr }.bytes.as_slice(), &[1, 2, 3, 4]);
}

#[test]
fn detach_rehydrate_arraybuffer_transfer() {
    let (mut vm, v) = eval("var ab = new Uint8Array([9, 8, 7]).buffer; ab").unwrap();
    let src_ptr = v.as_js_object_ptr() as *const JsObject;
    let mut transfer: HashSet<*const JsObject> = HashSet::new();
    transfer.insert(src_ptr);
    let mv = detach_message(&mut vm, v, &transfer).unwrap();
    // 源缓冲已 detach。
    let src = unsafe { &*v.as_js_object_ptr() };
    let src_ptr2 = oxide_builtins_typed_arrays::array_buffer::array_buffer_payload_ptr(src).unwrap();
    // SAFETY: src_ptr2 经校验为存活载荷盒。
    assert!(unsafe { &*src_ptr2 }.detached, "transfer 后源应 detach");
    let mut target = Vm::new();
    let r = rehydrate(&mut target, &mv);
    let cl = unsafe { &*r.as_js_object_ptr() };
    let ptr = oxide_builtins_typed_arrays::array_buffer::array_buffer_payload_ptr(cl).unwrap();
    // SAFETY: ptr 经校验为存活载荷盒。
    assert_eq!(unsafe { &*ptr }.bytes.as_slice(), &[9, 8, 7]);
}

#[test]
fn detach_symbol_well_known() {
    let (mut vm, v) = eval("Symbol.iterator").unwrap();
    let mv = detach(&mut vm, v).unwrap();
    let mut target = Vm::new();
    let r = rehydrate(&mut target, &mv);
    assert!(r.is_symbol());
    // well-known 符号映目标 realm 同 local_index。
    assert_eq!(r.as_symbol_local_index(), 0);
}

#[test]
fn detach_symbol_user() {
    let (mut vm, v) = eval("Symbol('desc')").unwrap();
    let mv = detach(&mut vm, v).unwrap();
    let mut target = Vm::new();
    let r = rehydrate(&mut target, &mv);
    assert!(r.is_symbol());
    // 用户符号经描述重新 intern（目标 realm 新局部下标）。
    assert!(r.as_symbol_local_index() >= WELL_KNOWN_SYMBOL_COUNT);
}

#[test]
fn detach_function_data_clone_error() {
    let (mut vm, v) = eval("function f() {}; f").unwrap();
    let e = detach(&mut vm, v).unwrap_err();
    assert!(e.is_object());
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn detach_promise_data_clone_error() {
    let (mut vm, v) = eval("Promise.resolve(1)").unwrap();
    let e = detach(&mut vm, v).unwrap_err();
    assert!(e.is_object());
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn detach_shared_array_buffer_data_clone_error() {
    let (mut vm, v) = eval("var sab = new SharedArrayBuffer(4); sab").unwrap();
    let e = detach(&mut vm, v).unwrap_err();
    assert!(e.is_object());
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn detach_cycle_data_clone_error() {
    let (mut vm, v) = eval("var a = {}; a.self = a; a").unwrap();
    let e = detach(&mut vm, v).unwrap_err();
    assert!(e.is_object());
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn detach_boxed_unboxed() {
    let (mut vm, v) = eval("new Boolean(true)").unwrap();
    let mv = detach(&mut vm, v).unwrap();
    assert!(matches!(mv, MessageValue::Boolean(true)));
}

#[test]
fn message_value_is_send() {
    // 跨线程传递的前提：`MessageValue` 须满足 `Send`（编译期断言）。
    fn assert_send<T: Send>() {}
    assert_send::<MessageValue>();
}
