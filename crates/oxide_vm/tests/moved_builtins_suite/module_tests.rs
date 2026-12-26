//! module 迁入测试（原 oxide_runtime_api 单元测，随实现迁 oxide_vm 编译）。

use oxide_builtins_module::module::*;
use oxide_runtime_api::module_ns::{deferred_ns_read_target, deferred_state, deferred_state_mut};
use oxide_runtime_api::*;

use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;

use oxide_types::object::JsObject;
use oxide_types::value::JsValue;
use oxide_vm::vm::Vm;
use std::sync::Arc;

use oxide_compiler::DefaultCompilerService;
use oxide_runtime_api::{HostCalls, HostKernel};

/// 建一个带编译服务的 VM 与一个依赖模块函数（deferred ns 的 `[[Module]]` 载荷）。
fn vm_with_function() -> (Vm, JsValue) {
    let mut vm = Vm::new();
    vm.set_compiler_service(Arc::new(DefaultCompilerService));
    let fn_val = vm
        .create_dynamic_function(&[], "return 42;", false, false)
        .expect("create function");
    (vm, fn_val)
}

#[test]
fn module_defer_object_installs_state_box() {
    let (mut vm, fn_val) = vm_with_function();
    vm.set_reg(1, fn_val);
    vm.set_reg(2, JsValue::undefined());
    let path_str = vm.new_string("p");
    vm.set_reg(3, path_str);
    let ns_val = module_defer_object(&mut vm, &[0, 1, 2, 3]).unwrap();
    assert!(ns_val.is_object());
    let ns_ptr = ns_val.as_js_object_ptr();
    assert!(!ns_ptr.is_null());
    let ns_obj = unsafe { &*ns_ptr };
    assert!(ns_obj.is_module_namespace(), "deferred ns 应标记 module namespace");
    assert!(ns_obj.is_deferred(), "deferred ns 应标记 deferred");
    assert!(!ns_obj.is_extensible(), "deferred ns 应 non-extensible");

    // 状态盒三内部槽安装正确：[[Module]] = fn、[[Evaluated]] = false、[[Namespace]] = undefined。
    let state = deferred_state(ns_obj).expect("deferred state 应已安装");
    assert_eq!(state.module, fn_val, "[[Module]] 应存依赖模块函数");
    assert!(!state.evaluated, "[[Evaluated]] 初始应为 false");
    assert_eq!(state.namespace, JsValue::undefined(), "[[Namespace]] 求值前应为 undefined");
}

#[test]
fn module_defer_object_mixed_carries_evaluated_state() {
    let (mut vm, fn_val) = vm_with_function();
    // 真实 ns 对象（mixed：模块已急切求值）。
    let real_ns = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::null()));
    let ns_val = JsValue::from_js_object(real_ns);
    vm.set_reg(1, fn_val);
    vm.set_reg(2, ns_val);
    let path_str = vm.new_string("p");
    vm.set_reg(3, path_str);
    let defer_ns = module_defer_object(&mut vm, &[0, 1, 2, 3]).unwrap();
    let ns_obj = unsafe { &*defer_ns.as_js_object_ptr() };
    let state = deferred_state(ns_obj).expect("deferred state 应已安装");
    assert_eq!(state.module, fn_val, "[[Module]] 应存依赖模块函数");
    assert!(state.evaluated, "mixed 依赖 [[Evaluated]] 构造时应为 true");
    assert_eq!(state.namespace, ns_val, "[[Namespace]] 应存真实 ns");
}

#[test]
fn module_defer_object_sentinel_accepts_undefined_module() {
    let (mut vm, _) = vm_with_function();
    // 哨兵形态：fn 与 real_ns 均为 undefined（自导入/祖先 defer）。
    vm.set_reg(1, JsValue::undefined());
    vm.set_reg(2, JsValue::undefined());
    let path_str = vm.new_string("p");
    vm.set_reg(3, path_str);
    let ns_val = module_defer_object(&mut vm, &[0, 1, 2, 3]).unwrap();
    let ns_obj = unsafe { &*ns_val.as_js_object_ptr() };
    let state = deferred_state(ns_obj).expect("deferred state 应已安装");
    assert_eq!(state.module, JsValue::undefined(), "哨兵 [[Module]] 应为 undefined");
    assert!(!state.evaluated, "哨兵 [[Evaluated]] 应为 false");
    assert_eq!(state.namespace, JsValue::undefined(), "哨兵 [[Namespace]] 应为 undefined");
}

#[test]
fn module_defer_object_rejects_non_function() {
    let (mut vm, _) = vm_with_function();
    vm.set_reg(1, JsValue::int(42));
    vm.set_reg(2, JsValue::undefined());
    let path_str = vm.new_string("p");
    vm.set_reg(3, path_str);
    let result = module_defer_object(&mut vm, &[0, 1, 2, 3]);
    assert!(matches!(result, NativeResult::Err(_)), "非函数应抛 TypeError");
}

#[test]
fn module_defer_object_rejects_non_object_ns() {
    let (mut vm, fn_val) = vm_with_function();
    vm.set_reg(1, fn_val);
    vm.set_reg(2, JsValue::int(42));
    let path_str = vm.new_string("p");
    vm.set_reg(3, path_str);
    let result = module_defer_object(&mut vm, &[0, 1, 2, 3]);
    assert!(matches!(result, NativeResult::Err(_)), "非对象 real_ns 应抛 TypeError");
}

#[test]
fn module_defer_ns_gc_edge_keeps_module_function_alive() {
    let (mut vm, fn_val) = vm_with_function();
    let fn_ptr = fn_val.as_js_object_ptr();

    // 创建 deferred ns（持有 fn）；fn + ns 两个 session 对象。
    vm.set_reg(1, fn_val);
    vm.set_reg(2, JsValue::undefined());
    let path_str = vm.new_string("p");
    vm.set_reg(3, path_str);
    let ns_val = module_defer_object(&mut vm, &[0, 1, 2, 3]).unwrap();
    let count_after_ns = vm.session_object_count();

    // 仅 ns 为根：清掉持有 fn 的寄存器，fn 唯一可达路径是 ns 的 [[Module]] 边。
    vm.set_reg(1, JsValue::undefined());
    vm.set_reg(0, ns_val);

    // 完整收集：若 [[Module]] 边漏登，fn 被回收、计数回落。
    vm.collect_session_gc();

    assert_eq!(vm.session_object_count(), count_after_ns, "依赖模块函数应跨收集存活（GC 边已登记）");
    // 原地 sweep 不搬移：ns 与状态盒原地保留，[[Module]] 指针稳定。
    let ns_obj = unsafe { &*ns_val.as_js_object_ptr() };
    let state = deferred_state(ns_obj).expect("deferred state 应存活");
    assert_eq!(state.module.as_js_object_ptr(), fn_ptr, "[[Module]] 指针应稳定");
}

#[test]
fn module_defer_ns_gc_edge_keeps_error_alive() {
    let (mut vm, _fn_val) = vm_with_function();
    // 失败缓存的错误对象（模拟求值失败后缓存的原值）。
    let err_val = oxide_runtime_api::error::create_type_error(&mut vm, "cached failure");
    let err_ptr = err_val.as_js_object_ptr();

    // 创建 deferred ns（哨兵形态）。
    vm.set_reg(1, JsValue::undefined());
    vm.set_reg(2, JsValue::undefined());
    let path_str = vm.new_string("p");
    vm.set_reg(3, path_str);
    let ns_val = module_defer_object(&mut vm, &[0, 1, 2, 3]).unwrap();

    // 直接写入 error 字段（模拟失败缓存），置已求值。
    {
        let ns_obj = unsafe { &*ns_val.as_js_object_ptr() };
        let state = deferred_state_mut(ns_obj).expect("deferred state 应已安装");
        state.error = Some(err_val);
        state.evaluated = true;
    }

    // 仅 ns 为根：清掉持有 err 与 fn 的寄存器，err 唯一可达路径是 ns 的 error 边。
    vm.set_reg(0, ns_val);
    vm.set_reg(1, JsValue::undefined());
    vm.set_reg(2, JsValue::undefined());

    // 首收集达稳态（fn 无根被回收），记录稳态计数。
    vm.collect_session_gc();
    let steady_count = vm.session_object_count();

    // 再收集一次：若 error 边漏登，err 被回收、计数回落。
    vm.collect_session_gc();
    assert_eq!(vm.session_object_count(), steady_count, "失败缓存错误应跨收集存活（GC 边已登记）");
    // 原地 sweep 不搬移：ns 与状态盒原地保留，error 指针稳定。
    let ns_obj = unsafe { &*ns_val.as_js_object_ptr() };
    let state = deferred_state(ns_obj).expect("deferred state 应存活");
    assert_eq!(state.error.unwrap().as_js_object_ptr(), err_ptr, "error 指针应稳定");
}

#[test]
fn module_eval_state_ns_survives_session_gc() {
    let (mut vm, fn_val) = vm_with_function();
    // 依赖模块函数经寄存器钉为根，首收集达稳态后记录基线。
    vm.set_reg(0, fn_val);
    vm.collect_session_gc();
    let baseline = vm.session_object_count();

    // 命名空间对象为唯一新增 session 对象：per-module 求值状态表是其唯一根。
    let ns = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::null()));
    let ns_val = JsValue::from_js_object(ns);
    let ns_ptr = ns_val.as_js_object_ptr();
    vm.set_module_eval_state("p", true, ns_val);
    assert_eq!(vm.session_object_count(), baseline + 1, "命名空间对象应已分配");

    // 完整收集：若状态表边漏登，命名空间对象被回收、计数回落。
    vm.collect_session_gc();

    assert_eq!(
        vm.session_object_count(),
        baseline + 1,
        "per-module 状态命名空间对象应跨收集存活（GC 边已登记）"
    );
    // 原地 sweep 不搬移：状态表原地保留，命名空间指针稳定。
    let state = vm.get_module_eval_state("p").expect("per-module 状态应存活");
    assert!(state.evaluated, "evaluated 标志应稳定");
    assert_eq!(state.namespace.as_js_object_ptr(), ns_ptr, "命名空间指针应稳定");
}

#[test]
fn deferred_ns_read_target_falls_back_for_non_object_namespace() {
    let (mut vm, fn_val) = vm_with_function();
    // 模块函数返回非对象（42）：求值成功后 [[Namespace]] 为非对象值。
    vm.set_reg(1, fn_val);
    vm.set_reg(2, JsValue::undefined());
    let path_str = vm.new_string("p");
    vm.set_reg(3, path_str);
    let ns_val = module_defer_object(&mut vm, &[0, 1, 2, 3]).unwrap();
    let ns_ptr = ns_val.as_js_object_ptr();

    // 模拟求值完成：[[Evaluated]] 置真、[[Namespace]] 为非对象值 42。
    {
        let ns_obj = unsafe { &*ns_ptr };
        let state = deferred_state_mut(ns_obj).expect("deferred state 应已安装");
        state.evaluated = true;
        state.namespace = JsValue::int(42);
    }

    // 权威读目标回落对象自身（预注册占位槽），非对象 [[Namespace]] 不作读目标。
    let ns_obj = unsafe { &*ns_ptr };
    let target = deferred_ns_read_target(ns_obj);
    assert!(
        std::ptr::eq(target as *const JsObject, ns_ptr as *const JsObject),
        "非对象 [[Namespace]] 应回落对象自身"
    );
}

#[test]
fn deferred_ns_read_target_returns_real_ns_for_object_namespace() {
    let (mut vm, fn_val) = vm_with_function();
    // 真实 ns 对象（求值成功且 [[Namespace]] 为对象，mixed 形态）。
    let real_ns = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::null()));
    let real_ns_val = JsValue::from_js_object(real_ns);
    vm.set_reg(1, fn_val);
    vm.set_reg(2, real_ns_val);
    let path_str = vm.new_string("p");
    vm.set_reg(3, path_str);
    let ns_val = module_defer_object(&mut vm, &[0, 1, 2, 3]).unwrap();
    let ns_ptr = ns_val.as_js_object_ptr();

    // 权威读目标返回真实 ns（活值与真实槽位在真实 ns 条目表）。
    let ns_obj = unsafe { &*ns_ptr };
    let target = deferred_ns_read_target(ns_obj);
    assert!(
        std::ptr::eq(target as *const JsObject, real_ns as *const JsObject),
        "对象 [[Namespace]] 应返回真实 ns"
    );
}

/// 无 try 处理器时，`checked_object_ptr` 失败的文本经 `create_from_text` 恢复
/// 为 TypeError；此断言锁定恢复路径，而非降级为普通 Error。
#[test]
fn module_get_rejects_non_object_target_with_type_error() {
    let mut vm = Vm::new();
    // args[0]=0 为占位；args[1]=寄存器 0（非对象），args[2]=寄存器 1（导出名）。
    vm.set_reg(0, JsValue::int(42));
    let name_val = vm.new_string("x");
    vm.set_reg(1, name_val);
    let result = module_get(&mut vm, &[0, 0, 1]);
    let NativeResult::Err(err) = result else {
        panic!("非对象 target 应返回 Err");
    };
    // name 在 Error 原型上，按原型链解析（与 error_text 同一机制）。
    let name_si = vm.perm_intern("name");
    let name = vm
        .ordinary_get(unsafe { &*err.as_js_object_ptr() }, name_si, err)
        .expect("name 应沿原型链解析");
    assert_eq!(vm.lookup_str(name).as_deref(), Some("TypeError"));
}

/// 未初始化导出的读取经 `ordinary_get` 返回带前缀的 ReferenceError 文本，
/// `create_from_text` 据此恢复真实类型；此断言锁定该恢复路径。
#[test]
fn module_get_uninitialized_export_reads_reference_error() {
    let mut vm = Vm::new();
    // 真实预注册路径建命名空间与未初始化条目：定义占位槽并挂条目表。
    let ns_val = module_object(&mut vm, &[]).unwrap();
    let name_val = vm.new_string("x");
    vm.set_reg(0, ns_val);
    vm.set_reg(1, name_val);
    vm.set_reg(2, JsValue::undefined());
    // args[3]=寄存器 2（var_like=false）走未初始化分支。
    let pre = module_pre_register(&mut vm, &[0, 0, 1, 2]);
    assert!(matches!(pre, NativeResult::Ok(_)), "预注册未初始化导出应成功");

    vm.set_reg(0, ns_val);
    vm.set_reg(1, name_val);
    // args[0]=0 为占位；args[1]=寄存器 0（ns），args[2]=寄存器 1（导出名）。
    let result = module_get(&mut vm, &[0, 0, 1]);
    let NativeResult::Err(err) = result else {
        panic!("未初始化导出读取应返回 Err");
    };
    let name_si = vm.perm_intern("name");
    let name = vm
        .ordinary_get(unsafe { &*err.as_js_object_ptr() }, name_si, err)
        .expect("name 应沿原型链解析");
    assert_eq!(vm.lookup_str(name).as_deref(), Some("ReferenceError"));
}
