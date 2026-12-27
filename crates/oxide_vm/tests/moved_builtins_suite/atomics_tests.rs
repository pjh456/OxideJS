//! atomics 迁入测试（原 oxide_runtime_api 单元测，随实现迁 oxide_vm 编译）。

use oxide_types::value::JsValue;

use oxide_vm::vm::Vm;

/// JS 求值辅助：单脚本编译执行，返回完成值（与 array_buffer 测试同形）。
fn eval_atomics(vm: &mut Vm, source: &str) -> Result<JsValue, String> {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).map_err(|e| format!("parse: {:?}", e[0].message))?;
    let module = oxide_compiler::compiler::Compiler::new()
        .compile(&program)
        .map_err(|e| format!("compile: {e}"))?;
    vm.run(&std::sync::Arc::new(module)).map_err(|e| e.to_string())
}

/// SAB 承载 Uint8Array 上九方法返回值与槽值钉（真原子性面）。
#[test]
fn sab_nine_methods_u8() {
    let mut vm = Vm::new();
    let r = eval_atomics(
        &mut vm,
        "var sab = new SharedArrayBuffer(8); \
             var ta = new Uint8Array(sab); ta[0] = 5; \
             var r1 = Atomics.load(ta, 0); \
             var r2 = Atomics.store(ta, 0, 10); \
             var r3 = Atomics.exchange(ta, 0, 20); \
             var r4 = Atomics.add(ta, 0, 5); \
             var r5 = Atomics.sub(ta, 0, 5); \
             var r6 = Atomics.and(ta, 0, 0xF0); \
             var r7 = Atomics.or(ta, 0, 1); \
             var r8 = Atomics.xor(ta, 0, 0xFF); \
             [r1, r2, r3, r4, r5, r6, r7, r8, ta[0]].join(',')",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "5,10,10,20,25,20,16,17,238");
}

/// Uint32 高位边界规范对齐钉：槽值 4294967295 时 add 1 返 4294967295 且
/// 槽值环绕为 0（SAB 臂原始位路径修复，非回归）。
#[test]
fn sab_uint32_high_bit_wrap() {
    let mut vm = Vm::new();
    let r = eval_atomics(
        &mut vm,
        "var sab = new SharedArrayBuffer(4); \
             var ta = new Uint32Array(sab); ta[0] = 4294967295; \
             var a = Atomics.add(ta, 0, 1); \
             [a, ta[0]].join(',')",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "4294967295,0");
}

/// Int32 / BigInt64 / BigUint64 宽度 SAB 臂 add 与槽值钉。
#[test]
fn sab_int32_and_bigint_widths() {
    let mut vm = Vm::new();
    let r = eval_atomics(
        &mut vm,
        "var r = []; \
             var s1 = new SharedArrayBuffer(8); var i32 = new Int32Array(s1); i32[0] = -100; \
             r.push(Atomics.add(i32, 0, 30)); r.push(i32[0]); \
             var s2 = new SharedArrayBuffer(8); var b64 = new BigInt64Array(s2); b64[0] = 100n; \
             r.push(Atomics.add(b64, 0, 50n)); r.push(b64[0]); \
             var s3 = new SharedArrayBuffer(8); var bu64 = new BigUint64Array(s3); bu64[0] = 10n; \
             r.push(Atomics.add(bu64, 0, 5n)); r.push(bu64[0]); \
             r.join(',')",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "-100,-70,100,150,10,15");
}

/// compareExchange 匹配臂（写 replacement 返旧值）与不匹配臂（不写返旧值）。
#[test]
fn sab_compare_exchange_arms() {
    let mut vm = Vm::new();
    let r = eval_atomics(
        &mut vm,
        "var sab = new SharedArrayBuffer(4); var ta = new Uint32Array(sab); ta[0] = 5; \
             var m = Atomics.compareExchange(ta, 0, 5, 9); var slotM = ta[0]; \
             var nm = Atomics.compareExchange(ta, 0, 7, 12); var slotNM = ta[0]; \
             [m, slotM, nm, slotNM].join(',')",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "5,9,9,9");
}

/// AB 臂零行为钉：同一九方法在 ArrayBuffer 承载 TypedArray 上，结果与 SAB
/// 臂同值（读-改-写路径未动）。
#[test]
fn ab_arm_zero_behavior() {
    let mut vm = Vm::new();
    let r = eval_atomics(
        &mut vm,
        "var ab = new ArrayBuffer(8); var ta = new Uint8Array(ab); ta[0] = 5; \
             var r1 = Atomics.load(ta, 0); \
             var r2 = Atomics.store(ta, 0, 10); \
             var r3 = Atomics.exchange(ta, 0, 20); \
             var r4 = Atomics.add(ta, 0, 5); \
             var r5 = Atomics.sub(ta, 0, 5); \
             var r6 = Atomics.and(ta, 0, 0xF0); \
             var r7 = Atomics.or(ta, 0, 1); \
             var r8 = Atomics.xor(ta, 0, 0xFF); \
             [r1, r2, r3, r4, r5, r6, r7, r8, ta[0]].join(',')",
    )
    .unwrap();
    assert_eq!(vm.lookup_str(r).unwrap(), "5,10,10,20,25,20,16,17,238");
}
