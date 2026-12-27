//! array_buffer 迁入测试（原 oxide_runtime_api 单元测，随实现迁 oxide_vm 编译）。

use oxide_builtins_typed_arrays::array_buffer::*;

use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_test262::test262_host::register_host_hook;
use oxide_types::object::{JsObject, NativeFnPtr};
use oxide_types::value::JsValue;
use oxide_vm::vm::Vm;
use std::sync::Arc;

/// 手工构造带载荷盒的 ArrayBuffer 对象（不经 Vm，只验 GC 两自由函数）。
fn ab_object_with_payload(payload: ArrayBufferPayload) -> JsObject {
    let mut obj = JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::undefined());
    obj.type_tag = JsObject::OBJ_TYPE_ARRAY_BUFFER;
    let payload_ptr = Arc::into_raw(Arc::new(payload));
    // SAFETY: 载荷盒形态与 new_array_buffer 的 native_fn 槽存储一致，测试结束前恰好释放一次。
    obj.set_native_fn(Some(unsafe { NativeFnPtr::from_raw(payload_ptr as *const ()) }));
    obj
}

#[test]
fn detached_size_and_drop_idempotent() {
    let mut obj = ab_object_with_payload(ArrayBufferPayload {
        bytes: vec![],
        detached: true,
        max_byte_length: 0,
        immutable: false,
    });
    let struct_bytes = std::mem::size_of::<ArrayBufferPayload>() as u64;
    assert_eq!(array_buffer_native_size(&obj), struct_bytes);
    // 首次 drop 释放结构体（无缓冲容量）；槽置空后二次 drop 零释放。
    assert_eq!(drop_array_buffer_native(&mut obj), struct_bytes);
    assert_eq!(drop_array_buffer_native(&mut obj), 0);
}

#[test]
fn attached_size_and_drop() {
    let mut obj = ab_object_with_payload(ArrayBufferPayload {
        bytes: vec![0u8; 8],
        detached: false,
        max_byte_length: 0,
        immutable: false,
    });
    let bytes = (std::mem::size_of::<ArrayBufferPayload>() + 8) as u64;
    assert_eq!(array_buffer_native_size(&obj), bytes);
    assert_eq!(drop_array_buffer_native(&mut obj), bytes);
    assert_eq!(drop_array_buffer_native(&mut obj), 0);
}

#[test]
fn payload_ptr_brand_guard() {
    // 非 ArrayBuffer 类型标签（PLAIN）对象取载荷指针恒 None。
    let mut obj = JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::undefined());
    let payload_ptr = Arc::into_raw(Arc::new(ArrayBufferPayload {
        bytes: vec![0u8; 4],
        detached: false,
        max_byte_length: 0,
        immutable: false,
    }));
    // SAFETY: 同 ab_object_with_payload 的载荷盒形态。
    obj.set_native_fn(Some(unsafe { NativeFnPtr::from_raw(payload_ptr as *const ()) }));
    assert!(array_buffer_payload_ptr(&obj).is_none());
    // SAFETY: 测试构造的盒，恰好释放一次。
    unsafe { drop(Arc::from_raw(payload_ptr)) };
}

/// JS 求值辅助：单脚本编译执行，返回完成值。
fn eval_ab(vm: &mut Vm, source: &str) -> Result<JsValue, String> {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).map_err(|e| format!("parse: {:?}", e[0].message))?;
    let module = oxide_compiler::compiler::Compiler::new()
        .compile(&program)
        .map_err(|e| format!("compile: {e}"))?;
    vm.run(&std::sync::Arc::new(module)).map_err(|e| e.to_string())
}

/// markImmutable 标志面钉：置位返回 O、二调幂等、resizable/detached 两
/// TypeError 形。
#[test]
fn mark_immutable_flag_and_guard() {
    register_host_hook();
    let mut vm = Vm::new();
    let r = eval_ab(
        &mut vm,
        "var ab = new ArrayBuffer(4); \
             var ret = ab.markImmutable(); \
             ret === ab && ab.immutable === true && ab.markImmutable() === ab \
             && ab.immutable === true && ab.byteLength === 4",
    )
    .unwrap();
    assert!(r.as_bool());
    let e = eval_ab(&mut vm, "new ArrayBuffer(4, {maxByteLength: 8}).markImmutable()").unwrap_err();
    assert!(e.contains("TypeError"), "resizable 应抛 TypeError: {e}");
    let e = eval_ab(
        &mut vm,
        "var ab = new ArrayBuffer(4); $262.detachArrayBuffer(ab); \
             try { ab.markImmutable(); 'no-throw' } catch (err) { err.name }",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(e).unwrap(), "TypeError");
}

/// transfer 族新缓冲存储态字段表：Preserve 源上限原样（+1 编码不变）、
/// Fixed/Immutable 定长，仅 Immutable 置位；源均 detach。
#[test]
fn transfer_dest_payload_field_table() {
    let mut vm = Vm::new();
    let r = eval_ab(
        &mut vm,
        "var src = new ArrayBuffer(4, {maxByteLength: 8}); \
             var v = new Uint8Array(src); v[0] = 9; \
             var dest = src.transfer(5); \
             var a = new Uint8Array(dest)[0]; \
             var src1 = new ArrayBuffer(4, {maxByteLength: 8}); \
             var d1 = src1.transferToFixedLength(5).maxByteLength; \
             var src2 = new ArrayBuffer(4, {maxByteLength: 8}); \
             var d2 = src2.transferToImmutable(5); \
             var fixed = new ArrayBuffer(3); \
             var d3 = fixed.transfer(3).resizable; \
             [a, src.detached, d1, d2.immutable, d2.resizable, fixed.detached, d3].join(',')",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "9,true,5,true,false,true,false");
    // 载荷存储态直读：transfer 产物 max = 8 + 1（+1 编码），ttf/tti 产物 = 0。
    let dest_val = eval_ab(
        &mut vm,
        "var s = new ArrayBuffer(4, {maxByteLength: 8}); \
             globalThis.__d = s.transfer(5); globalThis.__d",
    )
    .unwrap();
    // SAFETY: __d 为已晋升 session 的 ArrayBuffer 对象，借用止于断言、不跨下一次 eval。
    let dest_obj = unsafe { &*dest_val.as_js_object_ptr() };
    let p = array_buffer_payload_ptr(dest_obj).expect("产物应携带载荷盒");
    // SAFETY: p 指向存活载荷盒。
    let payload = unsafe { &*p };
    assert_eq!(payload.max_byte_length, 9);
    assert!(!payload.immutable);
    assert_eq!(payload.bytes.len(), 5);
}

/// resize detach 守卫序钉：守卫在 newLength 求值之后——强转内 detach
/// 与求值前已 detach 两形均先跑完 valueOf 再按 TypeError 抛；
/// immutable 守卫在求值之前（强转不跑）。
#[test]
fn resize_guard_order_pins() {
    register_host_hook();
    let mut vm = Vm::new();
    let r = eval_ab(
        &mut vm,
        "(function () { var calls = 0; var ab = new ArrayBuffer(64, {maxByteLength: 1024}); \
             try { ab.resize({ valueOf() { calls++; $262.detachArrayBuffer(ab); return 0; } }); \
                   return 'no-throw' + calls; } \
             catch (err) { return (err.name === 'TypeError' ? 'T' : 'X') + calls; } })() \
             + '|' + \
             (function () { var c2 = 0; var ab2 = new ArrayBuffer(64, {maxByteLength: 1024}); \
              $262.detachArrayBuffer(ab2); \
              try { ab2.resize({ valueOf() { c2++; return 0; } }); return 'no-throw' + c2; } \
              catch (err) { return (err.name === 'TypeError' ? 'T' : 'X') + c2; } })()",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "T1|T1");
    let r = eval_ab(
        &mut vm,
        "var calls = 0; \
         var ab = new ArrayBuffer(4).transferToImmutable(); \
         try { ab.resize({ valueOf() { calls++; return 0; } }); 'no-throw' } \
         catch (err) { (err.name === 'TypeError' ? 'T' : 'X') + calls }",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "T0");
}

/// slice end 缺省臂钉：end 为 undefined 归 len 不经强转（6, undefined) → 2；
/// start/end 全缺省 → 全长。
#[test]
fn slice_end_undefined_defaults_len() {
    let mut vm = Vm::new();
    let r = eval_ab(
        &mut vm,
        "new ArrayBuffer(8).slice(6, undefined).byteLength === 2 \
             && new ArrayBuffer(8).slice(undefined).byteLength === 8 \
             && new ArrayBuffer(8).slice(6).byteLength === 2 \
             && new ArrayBuffer(8).slice(undefined, undefined).byteLength === 8",
    )
    .unwrap();
    assert!(r.as_bool());
}

/// sliceToImmutable 源不 detach 钉：产物 immutable，源返回后可写/可
/// resize/可 detach，产物内容独立于源。
#[test]
fn sti_source_writable_after_return() {
    let mut vm = Vm::new();
    let r = eval_ab(
        &mut vm,
        "(function () { var ab = new ArrayBuffer(8); \
             var v = new Uint8Array(ab); for (var i = 0; i < 8; i++) v[i] = i + 1; \
             var dest = ab.sliceToImmutable(); \
             var ok = dest.immutable === true && dest.resizable === false && ab.detached === false; \
             v[0] = 86; \
             var v2 = new Uint8Array(dest); \
             return ok && v2[0] === 1 && v2[7] === 8 && ab.byteLength === 8; })()",
    )
    .unwrap();
    assert!(r.as_bool());
}

/// slice 构造窗口源 detach 重检钉：species 构造器内 detach 源 → 构造后
/// 重检抛 TypeError（不交付结果）。
#[test]
fn slice_source_detach_in_construct_throws() {
    register_host_hook();
    let mut vm = Vm::new();
    let r = eval_ab(
        &mut vm,
        "(function () { var ab = new ArrayBuffer(8); \
             var c = {}; c[Symbol.species] = function (len) { \
                 $262.detachArrayBuffer(ab); return new ArrayBuffer(len); }; \
             ab.constructor = c; \
             try { ab.slice(); return 'no-throw'; } catch (err) { return err.name; } })()",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "TypeError");
}

/// growable 构造器预分配账目钉：byteLength 读活长、maxByteLength 读真实
/// 上限、growable 为真；核的 `shared_buffer_bytes` 增量等于真实上限
/// （预分配一次性到位），而非初始活长。定长对照臂：增量即活长、
/// growable 为假、maxByteLength 解码取活长。
#[test]
fn growable_constructor_preallocates_to_max() {
    let mut vm = Vm::new();
    let before = vm.kernel_core().shared_buffer_bytes();
    let r = eval_ab(
        &mut vm,
        "var sab = new SharedArrayBuffer(2, {maxByteLength: 8}); \
             globalThis.__sab = sab; \
             [sab.byteLength, sab.maxByteLength, sab.growable].join(',')",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "2,8,true");
    assert_eq!(
        vm.kernel_core().shared_buffer_bytes() - before,
        8,
        "growable 预分配账目是真实上限而非初始活长"
    );
    // 定长对照臂：账目即活长，growable 为假，maxByteLength 解码取活长。
    let before_fixed = vm.kernel_core().shared_buffer_bytes();
    let r = eval_ab(
        &mut vm,
        "var fixed = new SharedArrayBuffer(4); \
             globalThis.__fixed = fixed; \
             [fixed.byteLength, fixed.maxByteLength, fixed.growable].join(',')",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "4,4,false");
    assert_eq!(vm.kernel_core().shared_buffer_bytes() - before_fixed, 4);
}

/// grow 前缀保留与零填充钉：写入前缀后 grow，前缀字节不变、增补区
/// 全零、活长推进到目标值。
#[test]
fn grow_preserves_prefix_and_zero_fills() {
    let mut vm = Vm::new();
    let r = eval_ab(
        &mut vm,
        "(function () { var sab = new SharedArrayBuffer(2, {maxByteLength: 8}); \
             var v = new Uint8Array(sab); v[0] = 0xAA; v[1] = 0xBB; \
             sab.grow(6); \
             var v2 = new Uint8Array(sab); \
             return v2[0] === 0xAA && v2[1] === 0xBB && v2[2] === 0 && v2[3] === 0 \
               && v2[4] === 0 && v2[5] === 0 && sab.byteLength === 6; })()",
    )
    .unwrap();
    assert!(r.as_bool());
}

/// grow-only 与超上限 RangeError 钉：缩长（当前活长以下任意值）与超
/// 真实上限各抛 RangeError，恰好到上限成功；恰好等于当前活长是 no-op
/// 成功（只增不缩，相等放行）。
#[test]
fn grow_only_and_over_max_range_errors() {
    let mut vm = Vm::new();
    let r = eval_ab(
        &mut vm,
        "(function () { var sab = new SharedArrayBuffer(4, {maxByteLength: 8}); \
             var out = ''; \
             try { sab.grow(3); out += 'no-throw'; } \
             catch (e) { out += (e.name === 'RangeError' ? 'R' : 'X'); } \
             try { sab.grow(4); out += 'ok'; } \
             catch (e) { out += 'X'; } \
             try { sab.grow(9); out += 'no-throw'; } \
             catch (e) { out += (e.name === 'RangeError' ? 'R' : 'X'); } \
             try { sab.grow(8); out += 'ok'; } \
             catch (e) { out += 'X'; } \
             return out + '|' + sab.byteLength; })()",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "RokRok|8");
}

/// grow 非 growable 守卫钉：定长 SAB 调 grow 抛 TypeError，守卫先于
/// 参数强转（valueOf 副作用不运行）。
#[test]
fn grow_non_growable_guard_before_coercion() {
    let mut vm = Vm::new();
    let r = eval_ab(
        &mut vm,
        "(function () { var calls = 0; \
             var sab = new SharedArrayBuffer(4); \
             try { sab.grow({ valueOf() { calls++; return 8; } }); \
                   return 'no-throw' + calls; } \
             catch (err) { return (err.name === 'TypeError' ? 'T' : 'X') + calls; } })()",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "T0");
}

/// grow 强转窗口重取钉：界判消费强转后重取的活长——valueOf 内先
/// grow 推进活长，外层 grow 到重取活长之下抛 RangeError（若消费
/// 求值前快照则会成功）。
#[test]
fn grow_coercion_window_refetch() {
    let mut vm = Vm::new();
    let r = eval_ab(
        &mut vm,
        "(function () { var sab = new SharedArrayBuffer(4, {maxByteLength: 8}); \
             try { sab.grow({ valueOf() { sab.grow(6); return 5; } }); \
                   return 'no-throw|' + sab.byteLength; } \
             catch (e) { return (e.name === 'RangeError' ? 'R' : 'X') + '|' + sab.byteLength; } })()",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "R|6");
}

/// SAB 无 detach 面钉：$262.detachArrayBuffer 对 SAB 抛 TypeError
/// （读入口标签校验臂），SAB 原型无 AB 专属方法（transfer / resize /
/// markImmutable / sliceToImmutable 均 undefined），detach 失败后缓冲
/// 状态不变。
#[test]
fn sab_has_no_detach_surface() {
    register_host_hook();
    let mut vm = Vm::new();
    let r = eval_ab(
        &mut vm,
        "(function () { var sab = new SharedArrayBuffer(4, {maxByteLength: 8}); \
             var out = ''; \
             try { $262.detachArrayBuffer(sab); out += 'no-throw'; } \
             catch (e) { out += (e.name === 'TypeError' ? 'T' : 'X'); } \
             out += ',' + (sab.transfer === undefined ? 'u' : 'x') \
                  + '|' + (sab.resize === undefined ? 'u' : 'x') \
                  + '|' + (sab.markImmutable === undefined ? 'u' : 'x') \
                  + '|' + (sab.sliceToImmutable === undefined ? 'u' : 'x'); \
             return out + '|' + sab.byteLength + '|' + sab.growable; })()",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "T,u|u|u|u|4|true");
}
