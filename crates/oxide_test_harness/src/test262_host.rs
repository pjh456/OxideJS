//! test262 宿主对象 `$262` 的最小实现。
//!
//! `$262` 是 test262 套件约定的宿主注入对象（非 ECMAScript 标准全局）：
//! 测试经它访问当前 realm 全局、执行脚本、触发 GC 等。最小绑定使引用
//! `$262.*` 的测试真实执行而非一律抛 `ReferenceError` 被 runner 吞为 skip；
//! 未实现的方法抛 `not supported` 错误，runner 按能力缺失归类。

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::time::{Duration, Instant};

use oxide_builtins_host::host::{WorkerMail, WorkerOutMail};
use oxide_builtins_host::message_value::detach_message;
use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_runtime_api::{to_units_full, NativeResult};
use oxide_types::object::{JsObject, NativeFnPtr, PropAttributes};
use oxide_types::private_key::{encode_symbol_key, WELL_KNOWN_SYMBOL_TO_STRING_TAG};
use oxide_types::value::JsValue;

use oxide_vm::bindings::{apply_binding_table, bind_accessor_getter_key, bind_global_value, BindEnv};
use oxide_vm::vm::Vm;

/// `$262` 未实现方法统一抛错：消息带 `not supported`，runner 据此按能力缺失跳过。
fn not_supported(vm: &mut Vm, feature: &str) -> NativeResult {
    NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &format!("{feature} is not supported")))
}

/// `$262.evalScript(code)`：在当前 realm 编译执行一段普通脚本并返回其完成值。
///
/// 按 test262 harness 规范 evalScript 即当前 realm 的 script（非 eval）：
/// 顶层 var/function 声明落全局对象，完成值为末条语句的正常完成值。
///
/// # 步骤
/// 1. 实参 ToString 取脚本源码。
/// 2. 经普通脚本动态编译（`create_plain_dynamic_script` + 同步调用）。
/// 3. 编译失败转 SyntaxError；运行异常原样透传异常值。
///
/// # 边界与前提
/// - 普通脚本语义：var/函数声明落全局对象（configurable:false），let/const
///   落全局词法环境，完成值保留（`evalScript('var y = 1; y')` → 1）。
/// - 无实参或非字符串实参按 ToString 规范处理。
pub fn eval_script(vm: &mut Vm, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return NativeResult::Ok(JsValue::undefined());
    }
    let units = match to_units_full(vm.reg(args[1]), vm) {
        Ok(u) => u,
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    // 动态路径源契约：源码域转义形态传源（见 `create_dynamic_function`）。
    let code = oxide_kernel::string_forge::source_escape(&units);
    match vm.create_plain_dynamic_script(&code) {
        Ok(func) => {
            let global = JsValue::from_js_object(vm.realm.session.borrow().global_object().as_ptr() as *mut JsObject);
            match vm.call_function_sync(func, global, &[]) {
                Ok(val) => NativeResult::Ok(val),
                Err(e) => NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
            }
        }
        Err(e) => NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &format!("SyntaxError: {e}"))),
    }
}

/// `$262.detachArrayBuffer(buf)`：真 detach——品牌守卫后载荷 `data → None`，
/// 返回 undefined。
pub fn detach_array_buffer(vm: &mut Vm, args: &[u8]) -> NativeResult {
    let this_val = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    oxide_builtins_typed_arrays::array_buffer::detach_array_buffer_native::<Vm>(vm, this_val)
}

/// `$262.createRealm()`：跨 realm 未支持，抛能力缺失错误。
pub fn create_realm(vm: &mut Vm, _args: &[u8]) -> NativeResult {
    not_supported(vm, "createRealm")
}

/// `$262.gc()`：请求一次 session 全量强制收集，返回 undefined。
///
/// 收集延迟到下一个顶层指令边界执行，不在 native 重入点就地跑：重入期间
/// dispatch 调用链上的调用方寄存器窗口副本与 callee 引用是 Rust 局部值
/// （非 GC 根），移动式 sweep 就地搬移会使它们悬垂，返回后恢复动作还会
/// 把陈旧指针写回 `regs[254]`。顶层指令边界是无在途局部值的安全点，
/// 收集经既有完整收集入口（与引擎正常触发路径同一函数）执行。
/// 对 JS 可观察语义等价于同步：收集在下一条指令求值前完成。
///
/// # 副作用
/// - 置强制收集旗标；下一个顶层指令边界执行 mark + 移动式 sweep +
///   字符串/BigInt 清扫，重写 session 对象指针。
pub fn gc(vm: &mut Vm, _args: &[u8]) -> NativeResult {
    vm.realm.gc.borrow_mut().pending_forced_collect = true;
    NativeResult::Ok(JsValue::undefined())
}

// ============================== $262.agent ==============================

// agent 线程角色旗标：`__boot` 在 agent worker 线程置位，主线程恒未置位。
// 八方法按本旗标分主线程与 agent 两面（start/broadcast/getReport 主线程，
// receiveBroadcast/report/leaving 等 agent 线程，sleep/monotonicNow 两面通用）。
thread_local! {
    static AGENT_ROLE: Cell<bool> = const { Cell::new(false) };
    /// agent 侧广播回调（receiveBroadcast 登记）；未登记时广播先入积压队列。
    static AGENT_CB: RefCell<Option<JsValue>> = const { RefCell::new(None) };
    /// agent 侧广播积压队列（无回调期间收到的 SAB）。
    static AGENT_QUEUE: RefCell<Vec<JsValue>> = const { RefCell::new(Vec::new()) };
}

/// monotonicNow 的进程级单调起点。
static MONO_EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// 查本线程 agent 角色旗标。
fn agent_role() -> bool {
    AGENT_ROLE.with(|role| role.get())
}

/// agent worker 引导脚本（先于测试代码运行）：置 agent 角色旗标，
/// 装广播监听（收到广播邮件即转 `$262.agent.__broadcast`）。
const AGENT_BOOT: &str = r#"
$262.agent.__boot();
self.onmessage = function(ev) { $262.agent.__broadcast(ev.data); };
"#;

/// `$262.agent.__boot()`（agent 侧内部）：置本线程 agent 角色旗标。
fn agent_boot(_vm: &mut Vm, _args: &[u8]) -> NativeResult {
    AGENT_ROLE.with(|role| role.set(true));
    NativeResult::Ok(JsValue::undefined())
}

/// `$262.agent.__broadcast(sab)`（agent 侧内部）：广播邮件入站。
///
/// # 步骤
/// 1. 先回一条 `Ack`（主线程 broadcast 逐 agent 等确认）。
/// 2. 已登记回调即调用（SAB 为实参）；未登记入积压队列等 receiveBroadcast 排空。
fn agent_broadcast_recv(vm: &mut Vm, args: &[u8]) -> NativeResult {
    let sab = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    oxide_host::bindings::worker_out_send(WorkerOutMail::Ack);
    let cb = AGENT_CB.with(|slot| *slot.borrow());
    match cb {
        Some(cb) => {
            let _ = vm.call_function_sync(cb, JsValue::undefined(), &[sab]);
        }
        None => AGENT_QUEUE.with(|q| q.borrow_mut().push(sab)),
    }
    NativeResult::Ok(JsValue::undefined())
}

/// `$262.agent.start(code)`（主线程）：派生 agent 线程运行 code。
///
/// # 步骤
/// 1. 实参 ToString 取测试代码。
/// 2. 引导脚本前置（装角色旗标与广播监听），经 `spawn_worker` 派生线程。
fn agent_start(vm: &mut Vm, args: &[u8]) -> NativeResult {
    if agent_role() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "start is only for the main agent"));
    }
    let code_val = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let code = match oxide_runtime_api::to_string_full(code_val, vm) {
        Ok(code) => code,
        Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    };
    let script = format!("{AGENT_BOOT}\n{code}");
    match oxide_host::worker::spawn_worker(vm, &script, "", "") {
        Ok(_) => NativeResult::Ok(JsValue::undefined()),
        Err(e) => NativeResult::Err(oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
    }
}

/// `$262.agent.broadcast(sab)`（主线程）：向全部 agent 广播 SharedArrayBuffer。
///
/// # 步骤
/// 1. SAB 经 `detach_message` 转 `MessageValue`（共享 `Arc<SharedBuffer>`）。
/// 2. 逐 agent 投一条 `WorkerMail::Message`。
/// 3. 逐 agent 等一条 `Ack`（确认 SAB 已入站）；等待窗口截获的报告入等待队列。
fn agent_broadcast(vm: &mut Vm, args: &[u8]) -> NativeResult {
    if agent_role() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "broadcast is only for the main agent",
        ));
    }
    let sab = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let mv = match detach_message(vm, sab, &HashSet::new()) {
        Ok(mv) => mv,
        Err(e) => return NativeResult::Err(e),
    };
    let mut ids: Vec<u64> = vm.worker_registry.keys().copied().collect();
    ids.sort_unstable();
    for id in &ids {
        if let Some(worker) = vm.worker_registry.get_mut(id) {
            let _ = worker.tx.send(WorkerMail::Message(mv.clone()));
        }
    }
    for id in &ids {
        let Some(worker) = vm.worker_registry.get_mut(id) else {
            continue;
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            match worker.rx_out.recv_timeout(Duration::from_millis(20)) {
                Ok(WorkerOutMail::Ack) => break,
                Ok(WorkerOutMail::Report(report)) => oxide_host::worker::push_agent_pending(*id, report),
                Ok(_) => {}
                Err(oxide_kernel::message_queue::Timeout) => {
                    if worker.rx_out.is_disconnected() || std::time::Instant::now() > deadline {
                        break;
                    }
                }
            }
        }
    }
    NativeResult::Ok(JsValue::undefined())
}

/// `$262.agent.receiveBroadcast(callback)`（agent 侧）：登记广播回调并排空积压。
fn agent_receive_broadcast(vm: &mut Vm, args: &[u8]) -> NativeResult {
    if !agent_role() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "receiveBroadcast is only for an agent",
        ));
    }
    let cb = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    AGENT_CB.with(|slot| *slot.borrow_mut() = Some(cb));
    let queued = AGENT_QUEUE.with(|q| std::mem::take(&mut *q.borrow_mut()));
    for sab in queued {
        let _ = vm.call_function_sync(cb, JsValue::undefined(), &[sab]);
    }
    NativeResult::Ok(JsValue::undefined())
}

/// `$262.agent.getReport()`（主线程）：非阻塞取下一条 agent 报告。
///
/// 先排空全部 agent 出站通道的报告面入等待队列；队列空返回 null
/// （harness 包装层据此轮询 sleep(1) 直至有报告）。
fn agent_get_report(vm: &mut Vm, _args: &[u8]) -> NativeResult {
    if agent_role() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "getReport is only for the main agent",
        ));
    }
    oxide_host::worker::poll_agent_reports(vm);
    match oxide_host::worker::agent_report_take() {
        Some(report) => NativeResult::Ok(vm.new_string(&report)),
        None => NativeResult::Ok(JsValue::null()),
    }
}

/// `$262.agent.report(data)`（agent 侧）：实参 ToString 后经出站通道报告主线程。
fn agent_report(vm: &mut Vm, args: &[u8]) -> NativeResult {
    if !agent_role() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "report is only for an agent"));
    }
    let val = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let report = oxide_runtime_api::to_string_full(val, vm).unwrap_or_default();
    oxide_host::bindings::worker_out_send(WorkerOutMail::Report(report));
    NativeResult::Ok(JsValue::undefined())
}

/// `$262.agent.leaving()`（agent 侧）：置位自关停请求，事件循环下一轮退出。
fn agent_leaving(vm: &mut Vm, _args: &[u8]) -> NativeResult {
    if !agent_role() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "leaving is only for an agent"));
    }
    oxide_host::bindings::request_worker_close();
    NativeResult::Ok(JsValue::undefined())
}

/// `$262.agent.sleep(ms)`（两面通用）：本线程睡眠毫秒数（负数按 0）。
fn agent_sleep(vm: &mut Vm, args: &[u8]) -> NativeResult {
    let ms = if args.len() > 1 {
        oxide_ecma_ops::coercion::to_number(vm.reg(args[1]))
    } else {
        0.0
    };
    let millis = if ms.is_finite() && ms > 0.0 { ms as u64 } else { 0 };
    std::thread::sleep(Duration::from_millis(millis));
    NativeResult::Ok(JsValue::undefined())
}

/// `$262.agent.monotonicNow()`（两面通用）：进程级单调时钟毫秒数。
fn agent_monotonic_now(_vm: &mut Vm, _args: &[u8]) -> NativeResult {
    let epoch = MONO_EPOCH.get_or_init(Instant::now);
    NativeResult::Ok(JsValue::int(epoch.elapsed().as_millis() as i32))
}

/// 构造 `$262.agent` 对象：八方法 + 两个 agent 侧内部方法（`__boot` / `__broadcast`）。
fn build_agent_object(env: BindEnv<'_>) -> *mut JsObject {
    let object_proto = env.world().object_proto.as_ptr() as *mut JsObject;
    let mut agent = JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(object_proto));
    apply_binding_table(
        env,
        &mut agent,
        &[
            ("start", agent_start as *const (), 1),
            ("broadcast", agent_broadcast as *const (), 1),
            ("receiveBroadcast", agent_receive_broadcast as *const (), 1),
            ("getReport", agent_get_report as *const (), 0),
            ("report", agent_report as *const (), 1),
            ("leaving", agent_leaving as *const (), 0),
            ("sleep", agent_sleep as *const (), 1),
            ("monotonicNow", agent_monotonic_now as *const (), 0),
            ("__boot", agent_boot as *const (), 0),
            ("__broadcast", agent_broadcast_recv as *const (), 1),
        ],
    );
    let ptr = Box::into_raw(Box::new(agent));
    env.world().track_leaked_object(ptr);
    ptr
}

/// `$262.IsHTMLDDA(...)`：B.3.4 宿主对象本体，被调用时返回 null。
///
/// 规范定义无参或首参空串时返回 null（String 方法、迭代器协议经 GetMethod
/// 读得后按可调用值调用即得 null）；其余调用形态行为未定义，统一返回 null。
pub fn is_html_dda_call(_vm: &mut Vm, _args: &[u8]) -> NativeResult {
    NativeResult::Ok(JsValue::null())
}

/// 构造 `%AbstractModuleSource%` 内建（source-phase 导入的 ModuleSource 实例族）：
/// 构造器调用恒抛 TypeError，原型带 `constructor` 与 `@@toStringTag` 访问器。
///
/// # 步骤
/// 1. 建原型对象（Object.prototype 为原型）：`constructor` 指回构造器
///    （可写不可枚举可配置），`@@toStringTag` 装原生 getter（不可枚举可配置）。
/// 2. 建构造器函数对象（Function.prototype 为原型，可构造，原生入口抛 TypeError）：
///    `prototype` 指回原型（不可写不可枚举不可配置）、`name` = "AbstractModuleSource"、
///    `length` = 0（均不可写不可枚举可配置）。
/// 3. 原型与构造器登记进 world 释放表（session 收尾统一释放）。
///
/// # 注意事项
/// - 每次绑定新建对象（与 `$262` 本体同一约定）：选择性重建后旧内建对象随宿主
///   对象泄漏，全量初始化与 full_reset 频率低，可接受。
fn build_abstract_module_source_ctor(env: BindEnv<'_>) -> *mut JsObject {
    let sf = env.core.perm_interner().as_ref();
    let sh = env.core.shape_forge().as_ref();
    let world = env.world();

    // 原型对象：constructor 槽先装（getter 安装会再扩 shape 槽）。
    let object_proto = world.object_proto.as_ptr() as *mut JsObject;
    let proto = Box::new(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(object_proto)));
    let proto_ptr = Box::into_raw(proto);

    // 构造器函数对象：原生入口恒抛 TypeError（规范 28.1.1.1 不可构造）。
    let fn_proto_val = JsValue::from_js_object(world.function_proto.as_ptr() as *mut JsObject);
    let mut ctor = Box::new(JsObject::new_empty(EMPTY_SHAPE_ID, fn_proto_val));
    ctor.set_function(true);
    ctor.type_tag = JsObject::OBJ_TYPE_CONSTRUCTOR;
    ctor.set_native_fn(Some(unsafe {
        NativeFnPtr::from_raw(
            oxide_builtins_module::module::abstract_module_source_ctor::<oxide_vm::vm::Vm> as *const (),
        )
    }));
    ctor.set_native_arg_count(0);

    // 属性面：prototype / name / length 三槽（描述符按规范内建函数约定）。
    let si_prototype = sf.intern("prototype").0;
    let si_name = sf.intern("name").0;
    let si_length = sf.intern("length").0;
    let shape1 = sh.make_shape(EMPTY_SHAPE_ID, si_prototype);
    let shape2 = sh.make_shape(shape1, si_name);
    let shape3 = sh.make_shape(shape2, si_length);
    ctor.set_shape_id(shape3);
    ctor.ensure_hash_props().push(JsValue::from_js_object(proto_ptr));
    ctor.ensure_hash_props()
        .push(JsValue::perm_string(sf.string_ptr(sf.intern("AbstractModuleSource").0)));
    ctor.ensure_hash_props().push(JsValue::int(0));
    ctor.set_data_meta(0, PropAttributes::new(false, false, false));
    ctor.set_data_meta(1, PropAttributes::new(false, false, true));
    ctor.set_data_meta(2, PropAttributes::new(false, false, true));
    let ctor_ptr = Box::into_raw(ctor);

    // 原型 constructor 槽：可写不可枚举可配置（与一般内建原型约定一致）。
    let proto_ref = unsafe { &mut *proto_ptr };
    let si_constructor = sf.intern("constructor").0;
    let ctor_shape = sh.make_shape(proto_ref.shape_id(), si_constructor);
    proto_ref.set_shape_id(ctor_shape);
    proto_ref.ensure_hash_props().push(JsValue::from_js_object(ctor_ptr));
    let ctor_pos = proto_ref.prop_vec_len().saturating_sub(1) as u32;
    proto_ref.set_data_meta(ctor_pos, PropAttributes::new(true, false, true));
    proto_ref.bump_generation();

    // 原型 @@toStringTag 访问器：getter 按实例类名标记返回值，非实例返 undefined。
    let tag_key = encode_symbol_key(env.realm_id(), WELL_KNOWN_SYMBOL_TO_STRING_TAG);
    bind_accessor_getter_key(
        env,
        proto_ref,
        tag_key,
        "get [Symbol.toStringTag]",
        oxide_builtins_module::module::abstract_module_source_to_string_tag::<oxide_vm::vm::Vm> as *const (),
    );

    world.track_leaked_object(ctor_ptr);
    world.track_leaked_object(proto_ptr);
    ctor_ptr
}

/// 把 `$262` 宿主对象绑定到 global：对象本体 + 标准方法 + `global` 数据属性。
///
/// # 步骤
/// 1. 建 `$262` 普通对象（Object.prototype）。
/// 2. 绑定 evalScript/detachArrayBuffer/createRealm/gc 方法。
/// 3. `agent` 数据属性指向 agent 对象（八方法 + 内部两面入口）。
/// 4. `global` 数据属性指向当前 session global；`$262` 本体挂到 global。
/// 5. `IsHTMLDDA` 宿主对象挂到 `$262`（可调用，被调用时返回 null）。
/// 6. `AbstractModuleSource` 内建挂到 `$262`（source-phase 导入的 ModuleSource 实例族）。
///
/// # 注意事项
/// - 宿主对象登记进 world 释放表，session 收尾时统一释放（与 Reflect/Iterator
///   等全局对象同一约定）；每次调用新建对象，同一 session 内重复绑定会泄漏旧对象
///   （全量初始化与 full_reset 频率低，可接受）。
pub fn bind_test262_host(env: BindEnv<'_>, global: &mut JsObject) {
    let object_proto = env.world().object_proto.as_ptr() as *mut JsObject;
    let mut host = JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(object_proto));
    apply_binding_table(
        env,
        &mut host,
        &[
            ("evalScript", eval_script as *const (), 1),
            ("detachArrayBuffer", detach_array_buffer as *const (), 1),
            ("createRealm", create_realm as *const (), 0),
            ("gc", gc as *const (), 0),
        ],
    );
    // $262.agent：agent 线程接口对象（主线程与 agent 线程两面按角色旗标分派）。
    let agent_ptr = build_agent_object(env);
    bind_global_value(env.core, &mut host, "agent", JsValue::from_js_object(agent_ptr));
    let global_this = JsValue::from_js_object(global as *mut JsObject);
    bind_global_value(env.core, &mut host, "global", global_this);
    // %AbstractModuleSource% 内建：source-phase 导入的 ModuleSource 实例族
    // （构造器调用抛 TypeError，原型承载 @@toStringTag 访问器）。
    let amms_ctor = build_abstract_module_source_ctor(env);
    bind_global_value(env.core, &mut host, "AbstractModuleSource", JsValue::from_js_object(amms_ctor));
    // [[IsHTMLDDA]] 宿主值（B.3.4）：可调用（被调用时返回 null），
    // ToBoolean/typeof/宽松相等按 undefined 处理，Type 与其余强制转换按普通对象处理。
    let mut dda = JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(object_proto));
    dda.type_tag = JsObject::OBJ_TYPE_HTML_DDA;
    dda.set_function(true);
    dda.set_native_fn(Some(unsafe { NativeFnPtr::from_raw(is_html_dda_call as *const ()) }));
    dda.set_native_arg_count(0);
    let dda_ptr = Box::into_raw(Box::new(dda));
    env.world().track_leaked_object(dda_ptr);
    bind_global_value(env.core, &mut host, "IsHTMLDDA", JsValue::from_js_object(dda_ptr));
    let host_ptr = Box::into_raw(Box::new(host));
    env.world().track_leaked_object(host_ptr);
    bind_global_value(env.core, global, "$262", JsValue::from_js_object(host_ptr));
}

/// 把 `$262` 宿主对象钩子注册进 oxide_vm 绑定层：进程级，首次注册生效。
/// 完整初始化与 global 脏替换两条路径都会触发该钩子。
pub fn register_host_hook() {
    oxide_vm::bindings::register_host_object_hook(bind_test262_host);
}
