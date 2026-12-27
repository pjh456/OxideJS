//! Worker API 的 concrete `&mut Vm` native 函数：构造器、`postMessage`/`terminate`
//! 原型方法、`self` 面（`self.postMessage`/`self.close`/`self.name`/`self.location`）、
//! `importScripts` 与 `MessageEvent` / 错误事件构造辅助。
//!
//! 关键约定：
//! - 函数是 concrete `&mut Vm` 形态（`NativeFn`）；worker 派生 / 投递 / 终止 /
//!   自关停走 `HostWorkerDelivery` trait 调用，不绕过 trait 直调固有方法。
//! - Worker 构造器走 Box 分配（不占 `BuiltinWorld` P 字段、不新增 `BuiltinId`、
//!   不占 `BuiltinDirtySet` 脏位），由 `crate::bind_worker::bind_worker` 安装。
//! - `self_*` 方法绑 worker realm 的 global（`self` === global 故经 `self` 可达）；
//!   主 realm 无 `self`，方法作为全局函数存在（无害占位）。
//! - worker → 主线程输出通道与自关停请求位经 thread-local 传递（worker 线程独占，
//!   不跨线程共享），`worker_event_loop` 建 Vm 后注入。

use std::cell::{Cell, RefCell};

use oxide_builtins_host::host::HostWorkerDelivery;
use oxide_builtins_host::message_value::{detach_message, parse_transfer_list};
use oxide_kernel::message_queue::Sender;
use oxide_runtime_api::{HostCalls, NativeResult};
use oxide_types::object::JsObject;
use oxide_types::value::JsValue;
use oxide_vm::vm::Vm;

use crate::worker::WorkerOutMail;

// Worker 构造器、postMessage/terminate 原型方法与 on* 访问器定义随 spec 表迁入
// oxide_vm（bind_host_worker），本 crate re-export 保持绑定层路径不变。
pub use oxide_vm::bindings::bind_host_worker::{
    worker_constructor, worker_event_handler_getter, worker_event_handler_setter, worker_post_message, worker_terminate,
};

// worker → 主线程输出通道（worker realm 专用，`worker_event_loop` 建 Vm 后注入）。
// thread-local：worker 线程独占，不跨线程共享。主 realm 的 Vm 不注入（恒 `None`）。
thread_local! {
    static WORKER_OUT_TX: RefCell<Option<Sender<WorkerOutMail>>> = const { RefCell::new(None) };
}

// worker 自关停请求位（`self.close()` 置位，事件循环每轮检查）。
thread_local! {
    static WORKER_CLOSE_REQUESTED: Cell<bool> = const { Cell::new(false) };
}

// worker 名称（构造器 options.name，worker 线程独占，主 realm 不置位）。
thread_local! {
    static WORKER_NAME: RefCell<Option<String>> = const { RefCell::new(None) };
}

// worker 位置（构造器 url 字符串，worker 线程独占，主 realm 不置位）。
thread_local! {
    static WORKER_LOCATION: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// 注入 worker → 主线程输出通道（`worker_event_loop` 建 Vm 后调用）。
///
/// # 副作用
/// - 覆盖本线程的 `WORKER_OUT_TX`（worker 线程内恰好一次）。
pub fn set_worker_out_tx(tx: Sender<WorkerOutMail>) {
    WORKER_OUT_TX.with(|slot| *slot.borrow_mut() = Some(tx));
}

/// 经本线程 worker 出站通道发一封邮件（agent 报告 / 广播确认面）。
///
/// # 返回值
/// 发送成功 `true`；主线程或无出站通道（主 realm）时 `false`。
pub fn worker_out_send(mail: WorkerOutMail) -> bool {
    let mut sent = false;
    WORKER_OUT_TX.with(|slot| {
        if let Some(tx) = slot.borrow().as_ref() {
            sent = tx.send(mail).is_ok();
        }
    });
    sent
}

/// 置位 worker 自关停请求（`self.close()` 调用）。
///
/// # 副作用
/// - 置位本线程的 `WORKER_CLOSE_REQUESTED`（事件循环每轮检查后退出）。
pub fn request_worker_close() {
    WORKER_CLOSE_REQUESTED.with(|flag| flag.set(true));
}

/// 查询 worker 自关停请求位（事件循环每轮检查）。
pub fn worker_close_requested() -> bool {
    WORKER_CLOSE_REQUESTED.with(|flag| flag.get())
}

/// 注入 worker 名称与位置（`worker_event_loop` 建 Vm 前调用）。
///
/// # 副作用
/// - 覆盖本线程的 `WORKER_NAME` 与 `WORKER_LOCATION`（worker 线程内恰好一次）。
/// - 建 Vm 前调用：`bind_worker` 据本线程是否置位区分 worker realm 与主 realm。
pub fn set_worker_identity(name: String, location: String) {
    WORKER_NAME.with(|slot| *slot.borrow_mut() = Some(name));
    WORKER_LOCATION.with(|slot| *slot.borrow_mut() = Some(location));
}

/// 查询当前线程是否 worker 线程（绑定层区分 worker realm 与主 realm）。
pub fn worker_thread() -> bool {
    WORKER_NAME.with(|slot| slot.borrow().is_some())
}

/// `self.postMessage(msg, transfer)`（worker 侧）：解析 transfer、detach 消息、发回主线程。
///
/// # 步骤
/// 1. 读 `args[1]` 为 msg、`args[2]` 为 transfer，经 `parse_transfer_list` 解析
///    transfer 集合（undefined 返空集、违例报 DataCloneError）。
/// 2. 经 `detach_message` 转 `MessageValue`（transfer 命中的缓冲源 detach）。
/// 3. 经 thread-local `WORKER_OUT_TX` 发回主线程（主 realm 无通道时静默丢弃）。
///
/// # 边界
/// - DataCloneError 经 `parse_transfer_list` 与 `detach_message` 的 `Err` 臂抛出。
/// - 主 realm（无 `WORKER_OUT_TX`）或主线程已 drop 接收端时静默丢弃。
pub fn self_post_message(vm: &mut Vm, args: &[u8]) -> NativeResult {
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
    WORKER_OUT_TX.with(|slot| {
        if let Some(tx) = slot.borrow().as_ref() {
            let _ = tx.send(WorkerOutMail::Message(mv));
        }
    });
    NativeResult::Ok(JsValue::undefined())
}

/// `self.close()`（worker 侧）：置位自关停请求（事件循环每轮检查后退出）。
///
/// # 副作用
/// - 置位本线程的 `WORKER_CLOSE_REQUESTED`（事件循环下一轮检查后退出）。
pub fn self_close(vm: &mut Vm, _args: &[u8]) -> NativeResult {
    HostWorkerDelivery::worker_request_close(vm);
    NativeResult::Ok(JsValue::undefined())
}

/// `importScripts(...urls)`（worker 全局）：逐 URL 同步读文件、编译、执行。
///
/// # 步骤
/// 1. 逐个 URL 实参（`args[1..]`）：读文件（`std::fs::read_to_string`，失败抛
///    TypeError）。
/// 2. 经 `create_plain_dynamic_script` 编译（失败抛 SyntaxError）。
/// 3. 经 `call_function_sync` 以 global 为 this 同步执行（运行异常原值透传）。
/// 4. 全部成功后返回 undefined。
///
/// # 边界与前提
/// - URL 是脚本文件路径（worker 线程侧读取，与 worker 脚本同一线程）。
/// - 主 realm 的 Vm 未注入编译服务时编译抛「未安装编译服务」错误（无害占位，
///   与 self 侧 postMessage/close 在主 realm 的占位同一模式）。
///
/// # 副作用
/// - 每个 URL 扩展当前代际平表（动态脚本模块）并同步执行一段脚本
///   （顶层 var/function 声明落全局对象）。
pub fn import_scripts(vm: &mut Vm, args: &[u8]) -> NativeResult {
    for i in 1..args.len() {
        let url_val = vm.reg(args[i]);
        let url = match vm.lookup_str(url_val) {
            Some(u) => u,
            None => {
                return NativeResult::Err(oxide_runtime_api::error::create_type_error(
                    vm,
                    "importScripts url must be a string",
                ))
            }
        };

        // 读文件（脚本源码）。
        let source = match std::fs::read_to_string(&url) {
            Ok(s) => s,
            Err(e) => {
                return NativeResult::Err(oxide_runtime_api::error::create_type_error(
                    vm,
                    &format!("failed to read importScripts script: {e}"),
                ))
            }
        };

        // 动态路径源契约：源码域转义形态传源（Rust String 无孤立 surrogate，
        // 转义为恒等映射）。
        let units: Vec<u16> = source.encode_utf16().collect();
        let code = oxide_kernel::string_forge::source_escape(&units);

        // 编译（失败抛 SyntaxError）。
        let func = match vm.create_plain_dynamic_script(&code) {
            Ok(f) => f,
            Err(e) => return NativeResult::Err(oxide_runtime_api::error::create_syntax_error(vm, &e.to_string())),
        };

        // 以 global 为 this 同步执行（运行异常原值透传）。
        let global = JsValue::from_js_object(vm.realm.session.borrow().global_object().as_ptr() as *mut JsObject);
        if let Err(e) = vm.call_function_sync(func, global, &[]) {
            // 原异常值在 last_uncaught_value（Err 文本是展平形态）；槽空时
            // （内部不变量违例）按文本恢复错误对象兜底。
            return NativeResult::Err(
                vm.take_uncaught_value()
                    .unwrap_or_else(|| oxide_runtime_api::error::create_from_text(vm, &e.to_string())),
            );
        }
    }
    NativeResult::Ok(JsValue::undefined())
}

/// `self.name` getter（worker 侧）：读本线程 worker 名称（未置位时返空串）。
pub fn self_name(vm: &mut Vm, _args: &[u8]) -> NativeResult {
    let name = WORKER_NAME.with(|slot| slot.borrow().as_deref().unwrap_or("").to_string());
    NativeResult::Ok(vm.new_string(&name))
}

/// `self.location` getter（worker 侧）：读本线程 worker 位置（未置位时返空串）。
pub fn self_location(vm: &mut Vm, _args: &[u8]) -> NativeResult {
    let location = WORKER_LOCATION.with(|slot| slot.borrow().as_deref().unwrap_or("").to_string());
    NativeResult::Ok(vm.new_string(&location))
}

/// 消息事件构造辅助：建真实 MessageEvent 盒（`data` + `type`，`ports` 空数组）。
///
/// 消息路径（`deliver_worker_messages` / `deliver_self_message`）经本辅助建
/// 真实 MessageEvent，`e instanceof MessageEvent` 与 `e instanceof Event` 均
/// 成立，`e.data` 经原型 getter 读盒字段。
///
/// # 步骤
/// 1. 读 `data`（`args[1]`）与 `type`（`args[2]`）。
/// 2. 委托 `create_message_event_box` 建真实 MessageEvent 盒（`origin` 空串、
///    `lastEpoch` 0、`source` null、`ports` 空数组，`[[Prototype]]` →
///    `MessageEvent.prototype`），使 `dispatchEvent` 品牌守卫通过。
/// 3. 返回对象。
///
/// # 边界与前提
/// - `data` 是 rehydrate 后的消息值（GC 边，经盒边入 mark）。
/// - `type` 是事件类型串（`"message"`）。
///
/// # 副作用
/// - 新建一个 MessageEvent 盒对象（经 `alloc_object` 入对象表）。
pub fn message_event_constructor(vm: &mut Vm, args: &[u8]) -> NativeResult {
    let data_val = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let type_val = if args.len() > 2 { vm.reg(args[2]) } else { JsValue::undefined() };

    // 建真实 MessageEvent 盒（type 取 type_val 的字符串形态）。
    let type_text = vm.lookup_str(type_val).unwrap_or_default();
    let ptr = oxide_builtins_host::event::create_message_event_box(vm, data_val, &type_text);
    NativeResult::Ok(JsValue::from_js_object(ptr))
}

/// 错误事件构造辅助：建真实 ErrorEvent 盒（`message` 为错误串、`filename`
/// 空串、`lineno` 与 `colno` 为 0、`error` 为 null）。
///
/// 错误路径（`deliver_error_event`）经本辅助建真实 ErrorEvent，
/// `e instanceof ErrorEvent` 与 `e instanceof Event` 均成立，`e.message`
/// 经原型 getter 读盒字段。
///
/// # 步骤
/// 1. 读 `type`（`args[1]`）与 `message`（`args[2]`）。
/// 2. 委托 `create_error_event_box` 建真实 ErrorEvent 盒（`[[Prototype]]` →
///    `ErrorEvent.prototype`），使 `dispatchEvent` 品牌守卫通过。
/// 3. 返回对象。
///
/// # 边界与前提
/// - `type` 是事件类型串（`"error"`/`"messageerror"`）。
/// - `message` 是错误消息串（GC 边，经盒边入 mark）。
///
/// # 副作用
/// - 新建一个 ErrorEvent 盒对象（经 `alloc_object` 入对象表）。
pub fn build_error_event(vm: &mut Vm, args: &[u8]) -> NativeResult {
    let type_val = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let message_val = if args.len() > 2 { vm.reg(args[2]) } else { JsValue::undefined() };

    // 建真实 ErrorEvent 盒（type 与 message 取实参的字符串形态）。
    let type_text = vm.lookup_str(type_val).unwrap_or_default();
    let message_text = vm.lookup_str(message_val).unwrap_or_default();
    let ptr = oxide_builtins_host::event::create_error_event_box(vm, &message_text, &type_text);
    NativeResult::Ok(JsValue::from_js_object(ptr))
}
