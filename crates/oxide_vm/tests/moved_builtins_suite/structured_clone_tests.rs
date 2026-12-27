//! structured_clone 迁入测试（原 oxide_runtime_api 单元测，随实现迁 oxide_vm 编译）。

use oxide_builtins_host::structured_clone::*;
use oxide_runtime_api::*;

use oxide_runtime_api::map::MapInner;
use oxide_runtime_api::set::{SetInner, SetKey};
use oxide_test262::test262_host::register_host_hook;
use oxide_types::object::JsObject;
use oxide_types::object::PropAttributes;
use oxide_types::value::JsValue;
use oxide_vm::vm::Vm;
use std::sync::Arc;

use oxide_runtime_api::HostKernel;

/// 编译并执行单脚本，返回 VM 与完成值。
fn eval(source: &str) -> Result<(Vm, JsValue), String> {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).map_err(|e| format!("parse: {:?}", e))?;
    let module = oxide_compiler::compiler::Compiler::new()
        .compile(&program)
        .map_err(|e| format!("compile: {e}"))?;
    register_host_hook();
    let mut vm = Vm::new();
    let result = vm.run(&Arc::new(module)).map_err(|e| e.to_string())?;
    Ok((vm, result))
}

/// 把 value 置入寄存器并调克隆入口，返回克隆值或 DataCloneError。
fn clone(vm: &mut Vm, value: JsValue) -> Result<JsValue, JsValue> {
    vm.set_reg(1, value);
    let args = [0u8, 1];
    match structured_clone_entry(vm, &args) {
        NativeResult::Ok(v) => Ok(v),
        NativeResult::Err(e) => Err(e),
        NativeResult::TailCall { .. } => unreachable!("structuredClone 不返回 TailCall"),
    }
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
fn clone_primitives_identity() {
    for src in ["42", "'hello'", "true", "null", "undefined", "1.5", "10n"] {
        let (mut vm, v) = eval(src).unwrap();
        let c = clone(&mut vm, v).unwrap();
        assert_eq!(c, v, "原始值应原样拷贝: {src}");
    }
}

#[test]
fn clone_plain_object() {
    let (mut vm, v) = eval("var o = {a: 1, b: 'x', c: null}; o").unwrap();
    let c = clone(&mut vm, v).unwrap();
    assert!(c.is_object());
    assert!(!std::ptr::eq(v.as_js_object_ptr(), c.as_js_object_ptr()), "克隆应为新对象");
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(!cl.is_function());
    assert_eq!(obj_prop(&vm, cl, "a"), JsValue::int(1));
    assert_eq!(vm.lookup_str(obj_prop(&vm, cl, "b")).unwrap(), "x");
    assert!(obj_prop(&vm, cl, "c").is_null());
}

#[test]
fn clone_array() {
    let (mut vm, v) = eval("var a = [1, 'two', null]; a").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_array());
    assert_eq!(cl.logical_len(), 3);
    assert_eq!(cl.get_prop_at(0), JsValue::int(1));
    assert_eq!(vm.lookup_str(cl.get_prop_at(1)).unwrap(), "two");
    assert!(cl.get_prop_at(2).is_null());
}

#[test]
fn clone_map() {
    let (mut vm, v) = eval("var m = new Map(); m.set('k', 1); m.set(2, 'v'); m").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_map());
    let inner = cl.native_data() as *const MapInner;
    assert!(!inner.is_null());
    let entries: Vec<(SetKey, JsValue)> = unsafe { (*inner).iter() }.collect();
    assert_eq!(entries.len(), 2);
    // 键 'k' → 1，键 2 → 'v'（SameValueZero 键语义）。
    let mut found = [false; 2];
    for (key, val) in &entries {
        if key.0.is_string() && vm.lookup_str(key.0).as_deref() == Some("k") {
            found[0] = true;
            assert_eq!(*val, JsValue::int(1));
        }
        if key.0.is_int() && key.0.as_int() == 2 {
            found[1] = true;
            assert_eq!(vm.lookup_str(*val).unwrap(), "v");
        }
    }
    assert!(found[0] && found[1], "两个条目均应克隆: {entries:?}");
}

#[test]
fn clone_set() {
    let (mut vm, v) = eval("var s = new Set([1, 'two', 3]); s").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_set());
    let inner = cl.native_data() as *const SetInner;
    assert!(!inner.is_null());
    let entries: Vec<SetKey> = unsafe { (*inner).iter() }.copied().collect();
    assert_eq!(entries.len(), 3);
}

#[test]
fn clone_date() {
    let (mut vm, v) = eval("var d = new Date(1234567890); d").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_date_obj());
    assert_eq!(cl.get_prop_at(0), JsValue::float(1234567890.0));
}

#[test]
fn clone_regexp() {
    let (mut vm, v) = eval("var r = /abc/gi; r").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_regexp_obj());
    assert_eq!(vm.lookup_str(cl.get_regexp_source()).unwrap(), "abc");
    let flags = vm.lookup_str(cl.get_regexp_flags()).unwrap();
    assert!(flags.contains('g') && flags.contains('i'), "flags 应含 g 与 i: {flags}");
}

#[test]
fn clone_error() {
    let (mut vm, v) = eval("var e = new TypeError('boom'); e").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_error_obj());
    assert!(!std::ptr::eq(v.as_js_object_ptr(), c.as_js_object_ptr()));
    assert_eq!(vm.lookup_str(obj_prop(&vm, cl, "message")).unwrap(), "boom");
    // 原型与源一致（同类型 Error）。
    assert!(std::ptr::eq(unsafe { &*v.as_js_object_ptr() }.proto().as_ptr(), cl.proto().as_ptr()));
}

#[test]
fn clone_shared_reference() {
    let (mut vm, v) = eval("var a = {x: 1}; var b = {ref: a, ref2: a}; b").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    let si_ref = vm.perm_intern("ref");
    let si_ref2 = vm.perm_intern("ref2");
    let ref1 = cl.get_prop_at(vm.get_own_property_slot(cl, si_ref).unwrap());
    let ref2 = cl.get_prop_at(vm.get_own_property_slot(cl, si_ref2).unwrap());
    assert!(ref1.is_object() && ref2.is_object());
    assert!(std::ptr::eq(ref1.as_js_object_ptr(), ref2.as_js_object_ptr()), "共享引用应映射到同一克隆");
}

#[test]
fn clone_cycle() {
    let (mut vm, v) = eval("var a = {}; a.self = a; a").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    let si_self = vm.perm_intern("self");
    let self_ref = cl.get_prop_at(vm.get_own_property_slot(cl, si_self).unwrap());
    assert!(std::ptr::eq(self_ref.as_js_object_ptr(), c.as_js_object_ptr()), "循环引用应指向克隆自身");
}

#[test]
fn clone_function_data_clone_error() {
    let (mut vm, v) = eval("function f() {}; f").unwrap();
    let e = clone(&mut vm, v).unwrap_err();
    assert!(e.is_object());
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
    assert!(vm.lookup_str(obj_prop(&vm, err, "message")).is_some());
}

/// 把 value 与 options 置入寄存器并调克隆入口，返回克隆值或错误。
fn clone_with_options(vm: &mut Vm, value: JsValue, options: JsValue) -> Result<JsValue, JsValue> {
    vm.set_reg(1, value);
    vm.set_reg(2, options);
    let args = [0u8, 1, 2];
    match structured_clone_entry(vm, &args) {
        NativeResult::Ok(v) => Ok(v),
        NativeResult::Err(e) => Err(e),
        NativeResult::TailCall { .. } => unreachable!("structuredClone 不返回 TailCall"),
    }
}

/// 读 ArrayBuffer 载荷字节序列（detached 返回 None）。
fn ab_bytes(ab: &JsObject) -> Option<Vec<u8>> {
    let ptr = oxide_builtins_typed_arrays::array_buffer::array_buffer_payload_ptr(ab)?;
    // SAFETY: ptr 经 array_buffer_payload_ptr 校验为存活载荷盒。
    let p = unsafe { &*ptr };
    if p.detached {
        None
    } else {
        Some(p.bytes.clone())
    }
}

/// 读 TypedArray 视图状态盒（Copy）。
fn ta_data(ta: &JsObject) -> oxide_builtins_typed_arrays::typed_array::TypedArrayData {
    let ptr = ta
        .native_fn()
        .map(|p| p.as_ptr() as *const oxide_builtins_typed_arrays::typed_array::TypedArrayData)
        .unwrap();
    // SAFETY: ptr 经对象类型标签校验为存活状态盒。
    unsafe { *ptr }
}

#[test]
fn clone_arraybuffer() {
    let (mut vm, v) = eval("var ab = new Uint8Array([1, 2, 3, 4]).buffer; ab").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_array_buffer_obj());
    assert!(!std::ptr::eq(v.as_js_object_ptr(), c.as_js_object_ptr()), "克隆应为新对象");
    assert_eq!(ab_bytes(cl), Some(vec![1, 2, 3, 4]));
    // 源缓冲未 detach。
    assert_eq!(ab_bytes(unsafe { &*v.as_js_object_ptr() }), Some(vec![1, 2, 3, 4]));
}

#[test]
fn clone_arraybuffer_transfer() {
    let (mut vm, v) =
        eval("var ab = new Uint8Array([9, 8, 7]).buffer; var opts = {transfer: [ab]}; ({ab: ab, opts: opts})").unwrap();
    let holder = unsafe { &*v.as_js_object_ptr() };
    let si_ab = vm.perm_intern("ab");
    let si_opts = vm.perm_intern("opts");
    let ab = holder.get_prop_at(vm.get_own_property_slot(holder, si_ab).unwrap());
    let opts = holder.get_prop_at(vm.get_own_property_slot(holder, si_opts).unwrap());
    let c = clone_with_options(&mut vm, ab, opts).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_array_buffer_obj());
    assert_eq!(ab_bytes(cl), Some(vec![9, 8, 7]));
    // 源缓冲已 detach。
    assert!(ab_bytes(unsafe { &*ab.as_js_object_ptr() }).is_none());
}

#[test]
fn clone_typed_array() {
    let (mut vm, v) = eval("var ta = new Uint8Array([5, 6, 7]); ta").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_typed_array_obj());
    let data = ta_data(cl);
    let src_data = ta_data(unsafe { &*v.as_js_object_ptr() });
    assert!(
        !std::ptr::eq(data.buffer.as_js_object_ptr(), src_data.buffer.as_js_object_ptr()),
        "克隆缓冲应为新对象"
    );
    assert_eq!(data.length, 3);
    assert_eq!(data.byte_offset, 0);
    let buf = unsafe { &*data.buffer.as_js_object_ptr() };
    assert_eq!(ab_bytes(buf), Some(vec![5, 6, 7]));
}

#[test]
fn clone_typed_array_with_transfer() {
    let (mut vm, v) =
        eval("var ta = new Uint8Array([1, 2, 3]); var opts = {transfer: [ta.buffer]}; ({ta: ta, opts: opts})").unwrap();
    let holder = unsafe { &*v.as_js_object_ptr() };
    let si_ta = vm.perm_intern("ta");
    let si_opts = vm.perm_intern("opts");
    let ta = holder.get_prop_at(vm.get_own_property_slot(holder, si_ta).unwrap());
    let opts = holder.get_prop_at(vm.get_own_property_slot(holder, si_opts).unwrap());
    let c = clone_with_options(&mut vm, ta, opts).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_typed_array_obj());
    let data = ta_data(cl);
    let buf = unsafe { &*data.buffer.as_js_object_ptr() };
    assert_eq!(ab_bytes(buf), Some(vec![1, 2, 3]));
    // 源缓冲已 detach。
    let src_data = ta_data(unsafe { &*ta.as_js_object_ptr() });
    let src_buf = unsafe { &*src_data.buffer.as_js_object_ptr() };
    assert!(ab_bytes(src_buf).is_none());
}

#[test]
fn clone_data_view() {
    let (mut vm, v) = eval("var dv = new DataView(new Uint8Array([10, 20, 30, 40]).buffer); dv").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_data_view_obj());
    let data_ptr = cl
        .native_fn()
        .map(|p| p.as_ptr() as *const oxide_builtins_typed_arrays::data_view::DataViewData)
        .unwrap();
    // SAFETY: data_ptr 经对象类型标签校验为存活状态盒。
    let data = unsafe { *data_ptr };
    assert_eq!(data.byte_length, 4);
    assert_eq!(data.byte_offset, 0);
    let buf = unsafe { &*data.buffer.as_js_object_ptr() };
    assert_eq!(ab_bytes(buf), Some(vec![10, 20, 30, 40]));
}

#[test]
fn clone_shared_array_buffer_shares_payload() {
    let (mut vm, v) = eval("var sab = new SharedArrayBuffer(4); sab").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_shared_array_buffer_obj());
    // 两对象共享同一载荷盒（克隆侧写入对源侧可见）。
    let src_payload =
        oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_payload_ptr(unsafe { &*v.as_js_object_ptr() })
            .unwrap();
    let cl_payload = oxide_builtins_typed_arrays::array_buffer::shared_array_buffer_payload_ptr(cl).unwrap();
    assert!(std::ptr::eq(src_payload, cl_payload), "克隆应共享同一载荷");
    // 内层字节缓冲为同一 Arc（克隆侧写入对源侧可见）。
    assert!(
        std::ptr::eq(
            Arc::as_ptr(&unsafe { &*src_payload }.buffer),
            Arc::as_ptr(&unsafe { &*cl_payload }.buffer),
        ),
        "克隆应共享同一内层字节缓冲"
    );
    // SAFETY: 载荷盒存活。
    unsafe { (*cl_payload).buffer.write_range(0, &[0xAB]).unwrap() };
    assert_eq!(unsafe { &*src_payload }.buffer.as_slice()[0], 0xAB);
}

#[test]
fn transfer_non_arraybuffer_data_clone_error() {
    let (mut vm, v) =
        eval("var sab = new SharedArrayBuffer(4); var opts = {transfer: [sab]}; ({v: sab, opts: opts})").unwrap();
    let holder = unsafe { &*v.as_js_object_ptr() };
    let si_v = vm.perm_intern("v");
    let si_opts = vm.perm_intern("opts");
    let val = holder.get_prop_at(vm.get_own_property_slot(holder, si_v).unwrap());
    let opts = holder.get_prop_at(vm.get_own_property_slot(holder, si_opts).unwrap());
    let e = clone_with_options(&mut vm, val, opts).unwrap_err();
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn transfer_duplicate_buffer_data_clone_error() {
    let (mut vm, v) =
        eval("var ab = new ArrayBuffer(4); var opts = {transfer: [ab, ab]}; ({v: ab, opts: opts})").unwrap();
    let holder = unsafe { &*v.as_js_object_ptr() };
    let si_v = vm.perm_intern("v");
    let si_opts = vm.perm_intern("opts");
    let val = holder.get_prop_at(vm.get_own_property_slot(holder, si_v).unwrap());
    let opts = holder.get_prop_at(vm.get_own_property_slot(holder, si_opts).unwrap());
    let e = clone_with_options(&mut vm, val, opts).unwrap_err();
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn options_non_object_primitive_clones() {
    // 非 null 原始值 options 装箱后无 transfer，等价空转移，克隆照常成功。
    let (mut vm, v) = eval("1").unwrap();
    let c = clone_with_options(&mut vm, v, JsValue::int(42)).unwrap();
    assert_eq!(c, JsValue::int(1));
    let (mut vm2, v2) = eval("1").unwrap();
    let str_opt = vm2.new_string("x");
    let c2 = clone_with_options(&mut vm2, v2, str_opt).unwrap();
    assert_eq!(c2, JsValue::int(1));
}

#[test]
fn options_null_type_error() {
    // null options 经 ToObject(null) 抛 TypeError。
    let (mut vm, v) = eval("1").unwrap();
    let e = clone_with_options(&mut vm, v, JsValue::null()).unwrap_err();
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn transfer_string_iterable_data_clone_error() {
    // 字符串经 ToList 逐字符迭代，'x' 非 ArrayBuffer → DataCloneError。
    let (mut vm, v) = eval("var opts = {transfer: 'x'}; ({v: 1, opts: opts})").unwrap();
    let holder = unsafe { &*v.as_js_object_ptr() };
    let si_v = vm.perm_intern("v");
    let si_opts = vm.perm_intern("opts");
    let val = holder.get_prop_at(vm.get_own_property_slot(holder, si_v).unwrap());
    let opts = holder.get_prop_at(vm.get_own_property_slot(holder, si_opts).unwrap());
    let e = clone_with_options(&mut vm, val, opts).unwrap_err();
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
    assert_eq!(vm.lookup_str(obj_prop(&vm, err, "name")).unwrap(), "DataCloneError");
}

#[test]
fn transfer_non_iterable_type_error() {
    // 不可迭代对象经 GetIterator 抛 TypeError。
    let (mut vm, v) = eval("var opts = {transfer: {}}; ({v: 1, opts: opts})").unwrap();
    let holder = unsafe { &*v.as_js_object_ptr() };
    let si_v = vm.perm_intern("v");
    let si_opts = vm.perm_intern("opts");
    let val = holder.get_prop_at(vm.get_own_property_slot(holder, si_v).unwrap());
    let opts = holder.get_prop_at(vm.get_own_property_slot(holder, si_opts).unwrap());
    let e = clone_with_options(&mut vm, val, opts).unwrap_err();
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn transfer_generator_iterable() {
    // 生成器经 ToList 迭代，产出 AB 转移成功（源 detach）。
    let (mut vm, v) = eval(
        "var ab = new Uint8Array([1, 2, 3]).buffer; \
             function* gen() { yield ab; } \
             var opts = {transfer: gen()}; \
             ({ab: ab, opts: opts})",
    )
    .unwrap();
    let holder = unsafe { &*v.as_js_object_ptr() };
    let si_ab = vm.perm_intern("ab");
    let si_opts = vm.perm_intern("opts");
    let ab = holder.get_prop_at(vm.get_own_property_slot(holder, si_ab).unwrap());
    let opts = holder.get_prop_at(vm.get_own_property_slot(holder, si_opts).unwrap());
    let c = clone_with_options(&mut vm, ab, opts).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert_eq!(ab_bytes(cl), Some(vec![1, 2, 3]));
    // 源缓冲已 detach。
    assert!(ab_bytes(unsafe { &*ab.as_js_object_ptr() }).is_none());
}

#[test]
fn clone_promise_data_clone_error() {
    let (mut vm, v) = eval("Promise.resolve(1)").unwrap();
    let e = clone(&mut vm, v).unwrap_err();
    assert!(e.is_object());
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn clone_symbol_primitive_data_clone_error() {
    let (mut vm, v) = eval("Symbol('x')").unwrap();
    let e = clone(&mut vm, v).unwrap_err();
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn clone_symbol_box_data_clone_error() {
    let (mut vm, v) = eval("Object(Symbol('x'))").unwrap();
    let e = clone(&mut vm, v).unwrap_err();
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn clone_boolean_box() {
    let (mut vm, v) = eval("new Boolean(true)").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_boolean_obj());
    assert!(!std::ptr::eq(v.as_js_object_ptr(), c.as_js_object_ptr()), "克隆应为新对象");
    assert_eq!(cl.boxed_value(), JsValue::bool(true));
}

#[test]
fn clone_number_box() {
    let (mut vm, v) = eval("new Number(42)").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_number_obj());
    assert_eq!(cl.boxed_value(), JsValue::int(42));
}

#[test]
fn clone_string_box() {
    let (mut vm, v) = eval("new String('hi')").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert!(cl.is_string_obj());
    assert_eq!(vm.lookup_str(cl.boxed_value()).unwrap(), "hi");
    // 字符索引与 length 面已物化（与构造器一致；字符索引为整数键，按物理槽位读）。
    assert_eq!(obj_prop(&vm, cl, "length"), JsValue::int(2));
    assert_eq!(vm.lookup_str(cl.get_prop_at(0)).unwrap(), "h");
    assert_eq!(vm.lookup_str(cl.get_prop_at(1)).unwrap(), "i");
}

#[test]
fn clone_bigint_wrapper() {
    let (mut vm, v) = eval("Object(10n)").unwrap();
    let src = unsafe { &*v.as_js_object_ptr() };
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    // BigInt 包装是 PLAIN 标签加大整数载荷，克隆保标签与载荷。
    assert_eq!(cl.type_tag, JsObject::OBJ_TYPE_PLAIN);
    assert!(cl.boxed_value().is_bigint());
    assert!(oxide_runtime_api::same_value_zero(cl.boxed_value(), src.boxed_value()));
}

#[test]
fn clone_class_instance() {
    let (mut vm, v) = eval("class C { constructor() { this.x = 1; } } new C()").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    // 克隆是 plain 对象：原型链丢弃，回落 Object 原型，自有属性带过。
    assert_eq!(cl.type_tag, JsObject::OBJ_TYPE_PLAIN);
    let object_proto = vm.builtin_proto(ProtoKind::ObjectProto) as *const u8;
    assert!(std::ptr::eq(cl.proto().as_ptr(), object_proto));
    assert_eq!(obj_prop(&vm, cl, "x"), JsValue::int(1));
}

#[test]
fn clone_null_proto_object() {
    let (mut vm, v) = eval("Object.create(null)").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert_eq!(cl.type_tag, JsObject::OBJ_TYPE_PLAIN);
}

#[test]
fn clone_weak_map_data_clone_error() {
    let (mut vm, v) = eval("var w = new WeakMap(); var k = {}; w.set(k, 1); w").unwrap();
    let e = clone(&mut vm, v).unwrap_err();
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn clone_generator_data_clone_error() {
    let (mut vm, v) = eval("function* g() { yield 1; } g()").unwrap();
    let e = clone(&mut vm, v).unwrap_err();
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn clone_frozen_plain_object_flattens_descriptors() {
    let (mut vm, v) = eval("var o = {a: 1}; Object.freeze(o); o").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    let si = vm.perm_intern("a");
    let store = vm.get_own_property_slot(cl, si).unwrap();
    let meta = cl.prop_meta_at(store).unwrap();
    assert_eq!(meta.attributes, PropAttributes::DEFAULT_DATA, "克隆侧描述符应 w/e/c 全真");
    assert_eq!(cl.get_prop_at(store), JsValue::int(1));
}

#[test]
fn clone_skips_non_enumerable_own_property() {
    let (mut vm, v) = eval("var o = {a: 1}; Object.defineProperty(o, 'b', {value: 2, enumerable: false}); o").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert_eq!(obj_prop(&vm, cl, "a"), JsValue::int(1));
    let si_b = vm.perm_intern("b");
    assert!(vm.get_own_property_slot(cl, si_b).is_none(), "不可枚举自有属性不应复制");
}

#[test]
fn clone_enumerable_symbol_key() {
    let (mut vm, v) = eval("var s = Symbol('k'); var o = {}; o[s] = 7; o").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    let sym_keys = oxide_builtins_core::object::walk_own_symbol_keys(&vm, cl);
    assert_eq!(sym_keys.len(), 1);
    let (_, store) = sym_keys[0];
    assert_eq!(cl.get_prop_at(store), JsValue::int(7));
}

#[test]
fn clone_error_cause_flattened_to_data_property() {
    let (mut vm, v) = eval("var e = new Error('boom'); e.cause = {x: 1}; e").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    let si_cause = vm.perm_intern("cause");
    let store = vm.get_own_property_slot(cl, si_cause).unwrap();
    let meta = cl.prop_meta_at(store).unwrap();
    assert_eq!(meta.attributes, PropAttributes::DEFAULT_DATA, "克隆侧 cause 应全真数据属性");
}

#[test]
fn clone_error_subclass_instance() {
    let (mut vm, v) = eval("class E extends Error {} var e = new E('msg'); e").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    // 引擎给 Error 子类实例打 Error 家族标签，克隆走 Error 臂；name 归一
    // "Error"，原型回落 %Error.prototype%（源子类原型丢弃），message 带过。
    assert!(cl.is_error_obj());
    let error_proto = vm.builtin_proto(ProtoKind::ErrorProto) as *const u8;
    assert!(std::ptr::eq(cl.proto().as_ptr(), error_proto), "克隆原型应回落 %Error.prototype%");
    assert_eq!(vm.lookup_str(obj_prop(&vm, cl, "message")).unwrap(), "msg");
}

#[test]
fn clone_error_standard_type_keeps_proto() {
    // 标准 TypeError 克隆：name 归一 "TypeError"，原型为 %TypeError.prototype%。
    let (mut vm, v) = eval("var e = new TypeError('boom'); e").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    let type_proto = vm.builtin_proto(ProtoKind::TypeErrorProto) as *const u8;
    assert!(std::ptr::eq(cl.proto().as_ptr(), type_proto), "克隆原型应为 %TypeError.prototype%");
    assert_eq!(vm.lookup_str(obj_prop(&vm, cl, "message")).unwrap(), "boom");
}

/// 读 ArrayBuffer 载荷存储态上限（0 定长，非 0 为请求上限加 1）。
fn ab_max_byte_length(ab: &JsObject) -> Option<usize> {
    let ptr = oxide_builtins_typed_arrays::array_buffer::array_buffer_payload_ptr(ab)?;
    // SAFETY: ptr 经 array_buffer_payload_ptr 校验为存活载荷盒。
    Some(unsafe { &*ptr }.max_byte_length)
}

/// 读 ArrayBuffer 载荷 immutable 标志。
fn ab_immutable(ab: &JsObject) -> Option<bool> {
    let ptr = oxide_builtins_typed_arrays::array_buffer::array_buffer_payload_ptr(ab)?;
    // SAFETY: ptr 经 array_buffer_payload_ptr 校验为存活载荷盒。
    Some(unsafe { &*ptr }.immutable)
}

#[test]
fn transfer_failure_does_not_detach() {
    let (mut vm, v) = eval(
        "var ab = new Uint8Array([1, 2, 3]).buffer; \
                   var opts = {transfer: [ab]}; \
                   ({ab: ab, fn: function f() {}, opts: opts})",
    )
    .unwrap();
    let holder = unsafe { &*v.as_js_object_ptr() };
    let si_ab = vm.perm_intern("ab");
    let si_opts = vm.perm_intern("opts");
    let ab = holder.get_prop_at(vm.get_own_property_slot(holder, si_ab).unwrap());
    let opts = holder.get_prop_at(vm.get_own_property_slot(holder, si_opts).unwrap());
    // 克隆持有者对象（含函数值，不可克隆）→ DataCloneError。
    let e = clone_with_options(&mut vm, v, opts).unwrap_err();
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
    // 克隆失败时转移未完成，源缓冲未 detach。
    assert_eq!(ab_bytes(unsafe { &*ab.as_js_object_ptr() }), Some(vec![1, 2, 3]));
}

#[test]
fn transfer_outside_value_graph_detaches() {
    let (mut vm, v) = eval(
        "var ab = new Uint8Array([1, 2, 3]).buffer; var opts = {transfer: [ab]}; \
             ({v: 42, ab: ab, opts: opts})",
    )
    .unwrap();
    let holder = unsafe { &*v.as_js_object_ptr() };
    let si_v = vm.perm_intern("v");
    let si_ab = vm.perm_intern("ab");
    let si_opts = vm.perm_intern("opts");
    let val = holder.get_prop_at(vm.get_own_property_slot(holder, si_v).unwrap());
    let ab = holder.get_prop_at(vm.get_own_property_slot(holder, si_ab).unwrap());
    let opts = holder.get_prop_at(vm.get_own_property_slot(holder, si_opts).unwrap());
    let c = clone_with_options(&mut vm, val, opts).unwrap();
    assert_eq!(c, JsValue::int(42));
    // 值图外转移条目同样 detach。
    assert!(ab_bytes(unsafe { &*ab.as_js_object_ptr() }).is_none());
}

#[test]
fn clone_detached_arraybuffer_data_clone_error() {
    let (mut vm, v) = eval("var ab = new ArrayBuffer(4); $262.detachArrayBuffer(ab); ab").unwrap();
    let e = clone(&mut vm, v).unwrap_err();
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn transfer_detached_buffer_data_clone_error() {
    let (mut vm, v) = eval(
        "var ab = new ArrayBuffer(4); $262.detachArrayBuffer(ab); \
             var opts = {transfer: [ab]}; ({v: 1, opts: opts})",
    )
    .unwrap();
    let holder = unsafe { &*v.as_js_object_ptr() };
    let si_v = vm.perm_intern("v");
    let si_opts = vm.perm_intern("opts");
    let val = holder.get_prop_at(vm.get_own_property_slot(holder, si_v).unwrap());
    let opts = holder.get_prop_at(vm.get_own_property_slot(holder, si_opts).unwrap());
    let e = clone_with_options(&mut vm, val, opts).unwrap_err();
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
}

#[test]
fn clone_map_key_cycle() {
    let (mut vm, v) = eval("var m = new Map(); var k = {}; k.m = m; m.set(k, 1); m").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    let inner = cl.native_data() as *const MapInner;
    let entries: Vec<(SetKey, JsValue)> = unsafe { (*inner).iter() }.collect();
    assert_eq!(entries.len(), 1);
    // 克隆键引用克隆的 map（循环保持）。
    let key = &entries[0].0;
    assert!(key.0.is_object());
    let key_obj = unsafe { &*key.0.as_js_object_ptr() };
    let si_m = vm.perm_intern("m");
    let key_m = key_obj.get_prop_at(vm.get_own_property_slot(key_obj, si_m).unwrap());
    assert!(std::ptr::eq(key_m.as_js_object_ptr(), c.as_js_object_ptr()), "克隆键应引用克隆的 map");
}

#[test]
fn clone_local_map_independent_calls() {
    let (mut vm, v) = eval("var o = {a: 1}; o").unwrap();
    let c1 = clone(&mut vm, v).unwrap();
    let c2 = clone(&mut vm, v).unwrap();
    assert!(
        !std::ptr::eq(c1.as_js_object_ptr(), c2.as_js_object_ptr()),
        "两次调用应产独立克隆（seen 映射本地）"
    );
}

#[test]
fn clone_deep_cycle() {
    let (mut vm, v) = eval("var a = {}; var b = {}; a.b = b; b.a = a; a").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    let si_b = vm.perm_intern("b");
    let b_clone = cl.get_prop_at(vm.get_own_property_slot(cl, si_b).unwrap());
    let b_obj = unsafe { &*b_clone.as_js_object_ptr() };
    let si_a = vm.perm_intern("a");
    let a_back = b_obj.get_prop_at(vm.get_own_property_slot(b_obj, si_a).unwrap());
    assert!(std::ptr::eq(a_back.as_js_object_ptr(), c.as_js_object_ptr()), "深循环应指回克隆的 a");
}

#[test]
fn clone_shared_reference_and_cycle_mixed() {
    let (mut vm, v) = eval("var a = {x: 1}; var b = {ref: a, ref2: a}; b.self = b; b").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    let si_ref = vm.perm_intern("ref");
    let si_ref2 = vm.perm_intern("ref2");
    let si_self = vm.perm_intern("self");
    let ref1 = cl.get_prop_at(vm.get_own_property_slot(cl, si_ref).unwrap());
    let ref2 = cl.get_prop_at(vm.get_own_property_slot(cl, si_ref2).unwrap());
    let self_ref = cl.get_prop_at(vm.get_own_property_slot(cl, si_self).unwrap());
    assert!(std::ptr::eq(ref1.as_js_object_ptr(), ref2.as_js_object_ptr()), "共享引用应映射到同一克隆");
    assert!(std::ptr::eq(self_ref.as_js_object_ptr(), c.as_js_object_ptr()), "循环应指向克隆自身");
}

#[test]
fn transfer_resizable_preserves_max_byte_length() {
    let (mut vm, v) = eval(
        "var ab = new ArrayBuffer(4, {maxByteLength: 8}); var opts = {transfer: [ab]}; \
             ({ab: ab, opts: opts})",
    )
    .unwrap();
    let holder = unsafe { &*v.as_js_object_ptr() };
    let si_ab = vm.perm_intern("ab");
    let si_opts = vm.perm_intern("opts");
    let ab = holder.get_prop_at(vm.get_own_property_slot(holder, si_ab).unwrap());
    let opts = holder.get_prop_at(vm.get_own_property_slot(holder, si_opts).unwrap());
    let c = clone_with_options(&mut vm, ab, opts).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    // 克隆保留存储态上限（请求上限加 1）与源字节。
    assert_eq!(ab_max_byte_length(cl), Some(9));
    assert_eq!(ab_bytes(cl), Some(vec![0, 0, 0, 0]));
    // 源缓冲已 detach。
    assert!(ab_bytes(unsafe { &*ab.as_js_object_ptr() }).is_none());
}

#[test]
fn transfer_clone_does_not_inherit_immutable() {
    let (mut vm, v) = eval(
        "var ab = new ArrayBuffer(4); ab.markImmutable(); var opts = {transfer: [ab]}; \
             ({ab: ab, opts: opts})",
    )
    .unwrap();
    let holder = unsafe { &*v.as_js_object_ptr() };
    let si_ab = vm.perm_intern("ab");
    let si_opts = vm.perm_intern("opts");
    let ab = holder.get_prop_at(vm.get_own_property_slot(holder, si_ab).unwrap());
    let opts = holder.get_prop_at(vm.get_own_property_slot(holder, si_opts).unwrap());
    let c = clone_with_options(&mut vm, ab, opts).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    // 转移产物是新缓冲，不继承 immutable 标志。
    assert_eq!(ab_immutable(cl), Some(false));
    assert_eq!(ab_bytes(cl), Some(vec![0, 0, 0, 0]));
    assert!(ab_bytes(unsafe { &*ab.as_js_object_ptr() }).is_none());
}

#[test]
fn data_clone_error_name() {
    // DataCloneError 的 name 归一为自有 "DataCloneError"。
    let (mut vm, v) = eval("function f() {}; f").unwrap();
    let e = clone(&mut vm, v).unwrap_err();
    let err = unsafe { &*e.as_js_object_ptr() };
    assert!(err.is_error_obj());
    assert_eq!(vm.lookup_str(obj_prop(&vm, err, "name")).unwrap(), "DataCloneError");
}

#[test]
fn clone_error_message_accessor_not_copied() {
    // message 为访问器时不复制（getter 不触发），克隆无 message 自有属性。
    let (mut vm, v) = eval(
        "var e = new Error('base'); \
             Object.defineProperty(e, 'message', {get: function() { return 'from-getter'; }}); \
             e",
    )
    .unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    let si_msg = vm.perm_intern("message");
    assert!(vm.get_own_property_slot(cl, si_msg).is_none(), "访问器 message 不应复制");
}

#[test]
fn clone_error_message_number_to_string() {
    // 数据描述符 message 存 42（非字符串），克隆经 ToString 落 "42"。
    let (mut vm, v) = eval("var e = new Error('base'); e.message = 42; e").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert_eq!(vm.lookup_str(obj_prop(&vm, cl, "message")).unwrap(), "42");
}

#[test]
fn clone_error_no_message_own() {
    // 无 message 自有属性的 Error，克隆无 message 自有属性。
    let (mut vm, v) = eval("var e = new Error('base'); delete e.message; e").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    let si_msg = vm.perm_intern("message");
    assert!(vm.get_own_property_slot(cl, si_msg).is_none());
}

#[test]
fn clone_arraybuffer_does_not_inherit_immutable() {
    // 源 markImmutable() 后克隆：克隆是新缓冲（不继承 immutable），源仍 immutable。
    let (mut vm, v) = eval("var ab = new ArrayBuffer(4); ab.markImmutable(); ab").unwrap();
    let c = clone(&mut vm, v).unwrap();
    let cl = unsafe { &*c.as_js_object_ptr() };
    assert_eq!(ab_immutable(cl), Some(false), "克隆不应继承 immutable");
    assert_eq!(ab_bytes(cl), Some(vec![0, 0, 0, 0]));
    assert_eq!(ab_immutable(unsafe { &*v.as_js_object_ptr() }), Some(true), "源应仍 immutable");
}

#[test]
fn structured_clone_global_metadata() {
    // 全局绑定面：length 为 1、name 为 "structuredClone"（防绑定面回归）。
    let (vm, v) = eval("({len: structuredClone.length, name: structuredClone.name})").unwrap();
    let holder = unsafe { &*v.as_js_object_ptr() };
    let si_len = vm.perm_intern("len");
    let si_name = vm.perm_intern("name");
    let len = holder.get_prop_at(vm.get_own_property_slot(holder, si_len).unwrap());
    let name = holder.get_prop_at(vm.get_own_property_slot(holder, si_name).unwrap());
    assert_eq!(len, JsValue::int(1));
    assert_eq!(vm.lookup_str(name).unwrap(), "structuredClone");
}
