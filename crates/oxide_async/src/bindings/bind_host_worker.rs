//! host worker 绑定（oxide_vm `host` 特性门控）：Worker 构造器、
//! `postMessage`/`terminate` 原型方法、`on*` 访问器与 Worker 族 spec 表。
//!
//! spec 表留在本 crate 的理由：进程级注册表有两条构造路径（`Engine::new` 与
//! `Vm::new` 经 `register_builtin_specs`），表若只在 oxide_host 侧，先建 Vm
//! 再建 Engine 的进程里注册表缺 Worker spec，`bind_worker` 查槽即返回，
//! Worker 全局永不绑定。worker 线程、事件循环与消息交付实现在 `oxide_host`，
//! 本模块只放 concrete `&mut Vm` 的 native 函数与 spec 表；worker 派生 /
//! 投递 / 终止经 `HostWorkerDelivery` trait 调用注入表实现。

use crate::PropOps;
use oxide_builtins_host::event_target::ListenerEntry;
use oxide_builtins_host::host::HostWorkerDelivery;
use oxide_builtins_host::message_value::{detach_message, parse_transfer_list};
use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_runtime_api::{BuiltinCtorSlot, BuiltinSpec, HostKernel, NativeResult, ProtoKind};
use oxide_types::object::{JsObject, PropAttributes};
use oxide_types::value::JsValue;

use crate::vm::Vm;

/// Worker 族 spec（表序即安装顺序）：Worker 全局构造器、原型方法、on* 访问器，
/// 以及 MessageChannel / BroadcastChannel 的 on* 访问器（共用 worker 事件处理器）。
///
/// `register_builtin_specs` 与 `Engine::new` 两条注册表构造路径都追加本表；
/// `oxide_vm` 关闭 `host` 特性时本模块不存在，Worker 全局名不绑定。
pub fn worker_builtin_specs() -> Vec<BuiltinSpec> {
    let slot = BuiltinCtorSlot::WorkerConstructor;
    let mut specs = vec![
        BuiltinSpec::global_constructor("Worker", slot, 1, 1, worker_constructor as *const ()),
        BuiltinSpec::proto_method("postMessage", slot, 1, worker_post_message as *const ()),
        BuiltinSpec::proto_method("terminate", slot, 0, worker_terminate as *const ()),
    ];
    for name in ["onmessage", "onerror", "onmessageerror"] {
        specs.push(BuiltinSpec::proto_accessor_getset(
            name,
            slot,
            worker_event_handler_getter as *const (),
            worker_event_handler_setter as *const (),
        ));
    }
    // MessageChannel/MessagePort 与 BroadcastChannel 的 on* 访问器（共用 worker 事件处理器）。
    for channel_slot in [BuiltinCtorSlot::MessageChannelConstructor, BuiltinCtorSlot::BroadcastChannelConstructor] {
        for name in ["onmessage", "onmessageerror", "onerror"] {
            specs.push(BuiltinSpec::proto_accessor_getset(
                name,
                channel_slot,
                worker_event_handler_getter as *const (),
                worker_event_handler_setter as *const (),
            ));
        }
    }
    specs
}

/// `new Worker(url, options)`：读 url 文件与 options.name、派生 worker、建 Worker 对象。
///
/// # 步骤
/// 1. 构造形态校验（HTML 规范只有 `[[Construct]]`，非构造调用抛 TypeError）。
/// 2. 读 `args[1]` 为 url 字符串（非字符串抛 TypeError）。
/// 3. 读 `args[2]` 为 options 对象（缺省 undefined）；是对象时经 `ordinary_get`
///    读 `name` 属性。getter 的副作用照常执行；getter 抛出的异常传不出原始值，
///    会被包成 TypeError。属性值是字符串则取用，否则取空串。
/// 4. 主线程侧读 url 文件（`std::fs::read_to_string`），失败抛 TypeError。
/// 5. `HostWorkerDelivery::spawn_worker(vm, source, name, url)` 派生 worker，得 worker 编号。
/// 6. 建 Worker 对象：PLAIN 对象（`[[Prototype]]` → Worker.prototype）加非枚举
///    `workerId` 数据属性（值为 worker 编号）。`onmessage`/`onerror`/
///    `onmessageerror` 不在对象上建自有属性（改原型访问器属性）。无 native 盒、无 GC 家族。
/// 7. 返回 Worker 对象。
///
/// # 边界与前提
/// - `url` 是 worker 脚本的文件路径（主线程侧读取）。
/// - Worker 对象经 `alloc_object` 入对象表即成 GC 根；`workerId` 是数值（无 GC 边）。
///
/// # 副作用
/// - 派生一个 OS 线程（`spawn_worker`）；登记一个 `WorkerHandle` 与一条
///   Worker 对象注册表条目（GC 根）。
pub fn worker_constructor(vm: &mut Vm, args: &[u8]) -> NativeResult {
    // 构造形态校验（HTML 规范只有 [[Construct]]）。
    if !vm.constructing_native {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "Worker constructor requires new"));
    }

    // 读 url 字符串（args[1]）。
    let url_val = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let url = match vm.lookup_str(url_val) {
        Some(u) => u,
        None => {
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "Worker url must be a string"))
        }
    };

    // 读 options 对象（args[2]，缺省 undefined）。
    let options_val = if args.len() > 2 { vm.reg(args[2]) } else { JsValue::undefined() };
    // name：options 是对象时经 ordinary_get 读 name 属性（getter 副作用发生，
    // getter 抛异常时错误被包成 TypeError），是字符串取之，非字符串或缺省取空串。
    let name = if options_val.is_object() {
        let opts_ptr = options_val.as_js_object_ptr();
        // SAFETY: opts_ptr 是 options 对象，native 调用期间存活。
        let opts_obj = unsafe { &*opts_ptr };
        let si_name = vm.perm_intern("name");
        let name_val = match vm.ordinary_get(opts_obj, si_name, options_val) {
            Ok(v) => v,
            Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &e.to_string())),
        };
        vm.lookup_str(name_val).unwrap_or_default()
    } else {
        String::new()
    };

    // 主线程侧读 url 文件（worker 脚本源码）。
    let source = match std::fs::read_to_string(&url) {
        Ok(s) => s,
        Err(e) => {
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(
                vm,
                &format!("failed to read worker script: {e}"),
            ))
        }
    };

    // 派生 worker（建 WorkerHandle 并 spawn OS 线程），传 name 与 url（location）。
    let id = match HostWorkerDelivery::spawn_worker(vm, &source, &name, &url) {
        Ok(id) => id,
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &e.to_string())),
    };

    // 建 Worker 对象：PLAIN 对象（[[Prototype]] → Worker.prototype）。
    let worker_proto_val = worker_prototype_value(vm);
    let obj = JsObject::new_empty(EMPTY_SHAPE_ID, worker_proto_val);
    let ptr = vm.alloc_object(obj);
    // SAFETY: ptr 是本函数刚 alloc_object 的对象，存活且本段无别名。
    let worker_obj = unsafe { &mut *ptr };

    // onmessage / onerror / onmessageerror 不在对象上建自有属性：改 Worker.prototype
    // 访问器属性（getter 读注册表属性条目、setter 写），经既有 dispatchEvent 路径交付。

    // workerId：非枚举数据属性（值为 worker 编号，数值表示无 GC 边）。
    let si_worker_id = vm.perm_intern("workerId");
    let _ = vm.define_data_property(
        worker_obj,
        si_worker_id,
        JsValue::float(id as f64),
        PropAttributes::new(true, false, true),
    );

    // 登记 Worker 对象进注册表（GC 根，主线程事件循环据编号反查 onmessage）。
    vm.worker_objects.insert(id, JsValue::from_js_object(ptr));

    NativeResult::Ok(JsValue::from_js_object(ptr))
}

/// 读全局 `Worker` 构造器的 `prototype` 属性（Worker.prototype）。
///
/// # 边界
/// - 全局 `Worker` 槽缺失或构造器无 `prototype` 属性时回退到 `%Object.prototype%`
///   （防御性兜底，正常路径 `bind_worker` 已安装）。
fn worker_prototype_value(vm: &mut Vm) -> JsValue {
    let object_proto = JsValue::from_js_object(vm.builtin_proto(ProtoKind::ObjectProto));
    let global = vm.global_object();
    let global_ptr = global.as_ptr() as *mut JsObject;
    // SAFETY: global_ptr 是当前 session 的 global 对象，存活。
    let global_obj = unsafe { &*global_ptr };
    let si_worker = vm.perm_intern("Worker");
    let Some(store) = vm.get_own_property_slot(global_obj, si_worker) else {
        return object_proto;
    };
    let ctor_val = global_obj.get_prop_at(store);
    if !ctor_val.is_object() {
        return object_proto;
    }
    let ctor_ptr = ctor_val.as_js_object_ptr();
    // SAFETY: ctor_ptr 是 Worker 构造器对象，存活。
    let ctor_obj = unsafe { &*ctor_ptr };
    let si_prototype = vm.perm_intern("prototype");
    let Some(proto_store) = vm.get_own_property_slot(ctor_obj, si_prototype) else {
        return object_proto;
    };
    let proto_val = ctor_obj.get_prop_at(proto_store);
    if proto_val.is_object() {
        proto_val
    } else {
        object_proto
    }
}

/// 读 `this` 的 `workerId` 自有属性（快路径：`get_own_property_slot` + `get_prop_at`）。
///
/// # 边界
/// - `this` 非对象或缺 `workerId` 自有属性时抛 TypeError。
/// - `workerId` 数值转 `u64`（非有限数值或负数归 0）。
fn read_worker_id(vm: &mut Vm, this_val: JsValue) -> Result<u64, JsValue> {
    if !this_val.is_object() {
        return Err(oxide_runtime_api::error::create_type_error(vm, "worker method called on non-object"));
    }
    let this_obj = unsafe { &*this_val.as_js_object_ptr() };
    let si_worker_id = vm.perm_intern("workerId");
    let Some(store) = vm.get_own_property_slot(this_obj, si_worker_id) else {
        return Err(oxide_runtime_api::error::create_type_error(vm, "workerId not found"));
    };
    let id_val = this_obj.get_prop_at(store);
    let n = vm
        .coerce_number_bounded(id_val)
        .map_err(|e| oxide_runtime_api::error::create_type_error(vm, &e.to_string()))?;
    Ok(n.max(0.0) as u64)
}

/// `worker.postMessage(msg, transfer)`：读 `workerId`、解析 transfer、detach 消息、投递到 worker。
///
/// # 步骤
/// 1. 读 `this`（`args[0]`）的 `workerId` 自有属性（快路径）。
/// 2. 读 `args[1]` 为 msg、`args[2]` 为 transfer，经 `parse_transfer_list` 解析
///    transfer 集合（undefined 返空集、违例报 DataCloneError）。
/// 3. 经 `detach_message` 转 `MessageValue`（transfer 命中的缓冲源 detach）。
/// 4. 委托 `HostWorkerDelivery::worker_post_message(vm, id, mv)`（内部 `send`）。
///
/// # 边界
/// - DataCloneError 经 `parse_transfer_list` 与 `detach_message` 的 `Err` 臂抛出。
/// - worker 通道已断开（worker 线程退出）时 `worker_post_message` 返 `Err`。
pub fn worker_post_message(vm: &mut Vm, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let id = match read_worker_id(vm, this_val) {
        Ok(id) => id,
        Err(e) => return NativeResult::Err(e),
    };
    let msg_val = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let transfer_val = if args.len() > 2 { vm.reg(args[2]) } else { JsValue::undefined() };
    let transfer = match parse_transfer_list(vm, transfer_val) {
        Ok(s) => s,
        Err(e) => return NativeResult::Err(e),
    };
    let mv = match detach_message(vm, msg_val, &transfer) {
        Ok(mv) => mv,
        Err(e) => return NativeResult::Err(e),
    };
    match HostWorkerDelivery::worker_post_message(vm, id, mv) {
        Ok(()) => NativeResult::Ok(JsValue::undefined()),
        Err(e) => NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &e.to_string())),
    }
}

/// `worker.terminate()`：读 `workerId`、委托 `HostWorkerDelivery::worker_terminate(vm, id)`（置 terminate 位并 join）。
///
/// # 边界
/// - `id` 不存在时 `worker_terminate` 返 `Err`。
pub fn worker_terminate(vm: &mut Vm, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let id = match read_worker_id(vm, this_val) {
        Ok(id) => id,
        Err(e) => return NativeResult::Err(e),
    };
    match HostWorkerDelivery::worker_terminate(vm, id) {
        Ok(()) => NativeResult::Ok(JsValue::undefined()),
        Err(e) => NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &e.to_string())),
    }
}

/// 从当前函数对象的 `name` 读事件类型（`get onmessage` / `set onmessage` →
/// `"message"`）。
///
/// # 步骤
/// 1. 读 callee 槽（寄存器 254）为当前函数对象（native 调用收口置位）。
/// 2. 读函数对象 `name` 自有属性，剥 `get ` / `set ` 前缀与 `on` 前缀得事件类型串。
/// 3. intern 事件类型串返 si。
///
/// # 边界
/// - callee 非对象、无 `name` 属性、或非 `get on<type>` / `set on<type>` 形态时返 `None`。
fn read_event_type_si(vm: &mut Vm) -> Option<u32> {
    let callee = vm.reg(254);
    if !callee.is_object() {
        return None;
    }
    let callee_ptr = callee.as_js_object_ptr();
    // SAFETY: callee 是当前函数对象，native 调用期间存活。
    let callee_obj = unsafe { &*callee_ptr };
    let si_name = vm.perm_intern("name");
    let store = vm.get_own_property_slot(callee_obj, si_name)?;
    let name_val = callee_obj.get_prop_at(store);
    let name = vm.lookup_str(name_val)?;
    let rest = name.strip_prefix("get ").or_else(|| name.strip_prefix("set "))?;
    let type_text = rest.strip_prefix("on")?;
    Some(vm.perm_intern(type_text))
}

/// `onmessage` / `onerror` / `onmessageerror` 访问器 getter（Worker.prototype 与
/// worker global 共用）：读注册表属性条目返回调，无则 null。
///
/// # 步骤
/// 1. 读 `this`（`args[0]`）为目标对象（非对象返 null）。
/// 2. 从函数对象 `name` 读事件类型 si。
/// 3. 查注册表取该目标同类型属性监听器条目，返其回调（无则 null）。
///
/// # 边界
/// - 注册表条目按目标对象裸指针为键（弱引用，不保活）。
pub fn worker_event_handler_getter(vm: &mut Vm, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(args[0]);
    if !this_val.is_object() {
        return NativeResult::Ok(JsValue::null());
    }
    let this_ptr = this_val.as_js_object_ptr();
    let Some(type_si) = read_event_type_si(vm) else {
        return NativeResult::Ok(JsValue::null());
    };
    for entry in vm.et_lookup(this_ptr) {
        if entry.is_attribute && entry.type_si == type_si {
            return NativeResult::Ok(entry.callback);
        }
    }
    NativeResult::Ok(JsValue::null())
}

/// `onmessage` / `onerror` / `onmessageerror` 访问器 setter（Worker.prototype 与
/// worker global 共用）：写注册表属性条目（可调用则登记、null / undefined 则移除）。
///
/// # 步骤
/// 1. 读 `this`（`args[0]`）为目标对象（非对象 no-op）。
/// 2. 从函数对象 `name` 读事件类型 si。
/// 3. 移除该目标同类型的既有属性监听器条目（若有）。
/// 4. 值为可调用时登记新属性监听器条目（`is_attribute` 置位）；null / undefined 不登记。
///
/// # 副作用
/// - 写注册表（`et_unregister` / `et_register`）。
pub fn worker_event_handler_setter(vm: &mut Vm, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(args[0]);
    if !this_val.is_object() {
        return NativeResult::Ok(JsValue::undefined());
    }
    let this_ptr = this_val.as_js_object_ptr();
    let Some(type_si) = read_event_type_si(vm) else {
        return NativeResult::Ok(JsValue::undefined());
    };
    let value = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    // 移除该目标同类型的既有属性监听器条目（若有）。
    for entry in vm.et_lookup(this_ptr) {
        if entry.is_attribute && entry.type_si == type_si {
            vm.et_unregister(this_ptr, entry.type_si, entry.callback, entry.capture);
        }
    }
    // 值为可调用时登记新属性监听器条目。
    if oxide_runtime_api::is_callable(value) {
        vm.et_register(
            this_ptr,
            ListenerEntry {
                type_si,
                callback: value,
                capture: false,
                once: false,
                is_attribute: true,
            },
        );
    }
    NativeResult::Ok(JsValue::undefined())
}
