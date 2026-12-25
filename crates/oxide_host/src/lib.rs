//! oxide_host：宿主 worker 运行时（worker 线程、事件循环、消息交付与 Worker 绑定）。
//!
//! 关键约定：
//! - worker 事件循环、`WorkerMail` 通道操作与 Worker 对象绑定全在本 crate；
//!   `oxide_vm` 只留注入槽（[`HostWorkerSlot`]）与句柄类型（`WorkerHandle`）。
//! - `oxide_engine` 经 `host` 特性注入：注册 Worker spec、宿主对象钩子与
//!   `HostWorkerSlot`（首次 run 前）；`oxide_vm` 关闭 `host` 特性时 worker 面
//!   整体消失（无注册表字段、无 Drop 关停、无 Worker 全局名）。
//! - worker 脚本编译与执行在 worker 线程内完成；跨线程消息经 `MessageValue`
//!   （Send 中间表示），`JsValue` 不跨线程。

use oxide_runtime_api::{BuiltinCtorSlot, BuiltinSpec};
use oxide_vm::vm::HostWorkerSlot;

pub mod bind_worker;
pub mod bindings;
pub mod worker;

/// Worker 族 spec（表序即安装顺序）：Worker 全局构造器、原型方法、on* 访问器，
/// 以及 MessageChannel / BroadcastChannel 的 on* 访问器（共用 worker 事件处理器）。
///
/// `oxide_engine` 注入进程级注册表时追加本表；`oxide_vm` 关闭 `host` 特性时
/// 本表不存在，Worker 全局名不绑定。
pub fn worker_builtin_specs() -> Vec<BuiltinSpec> {
    let slot = BuiltinCtorSlot::WorkerConstructor;
    let mut specs = vec![
        BuiltinSpec::global_constructor("Worker", slot, 1, 1, bindings::worker_constructor as *const ()),
        BuiltinSpec::proto_method("postMessage", slot, 1, bindings::worker_post_message as *const ()),
        BuiltinSpec::proto_method("terminate", slot, 0, bindings::worker_terminate as *const ()),
    ];
    for name in ["onmessage", "onerror", "onmessageerror"] {
        specs.push(BuiltinSpec::proto_accessor_getset(
            name,
            slot,
            bindings::worker_event_handler_getter as *const (),
            bindings::worker_event_handler_setter as *const (),
        ));
    }
    // MessageChannel/MessagePort 与 BroadcastChannel 的 on* 访问器（共用 worker 事件处理器）。
    for channel_slot in [BuiltinCtorSlot::MessageChannelConstructor, BuiltinCtorSlot::BroadcastChannelConstructor] {
        for name in ["onmessage", "onmessageerror", "onerror"] {
            specs.push(BuiltinSpec::proto_accessor_getset(
                name,
                channel_slot,
                bindings::worker_event_handler_getter as *const (),
                bindings::worker_event_handler_setter as *const (),
            ));
        }
    }
    specs
}

/// 注册宿主对象钩子（进程级，幂等）：绑定层在完整初始化与 global 脏替换两条
/// 路径上执行钩子表，Worker 全局名经本钩子绑定。
pub fn register_host_hooks() {
    oxide_vm::bindings::register_host_object_hook(bind_worker::bind_worker);
}

/// 建 `HostWorkerSlot`：指向本 crate 的 worker 实现入口。
pub fn host_worker_slot() -> HostWorkerSlot {
    HostWorkerSlot {
        spawn_worker: worker::spawn_worker,
        worker_post_message: worker::worker_post_message,
        worker_terminate: worker::worker_terminate,
        worker_request_close: worker::worker_request_close,
        poll_worker_messages: worker::poll_worker_messages,
        deliver_worker_messages: worker::deliver_worker_messages,
        cleanup_disconnected_workers: worker::cleanup_disconnected_workers,
        shutdown_workers: worker::shutdown_workers,
    }
}

// 测试辅助：进程级注册表注入（含 Worker 族 spec），先于任何 Vm 构造调用。
#[cfg(test)]
fn register_specs_once() {
    static REGISTERED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    REGISTERED.get_or_init(|| {
        if oxide_runtime_api::builtin_registry().is_some() {
            return;
        }
        let mut specs = oxide_runtime_api::builtin_specs::build_builtin_specs::<oxide_vm::vm::Vm>().into_specs();
        specs.extend(oxide_vm::bindings::builtin_registry::vm_local_builtin_specs());
        specs.extend(worker_builtin_specs());
        let registry: &'static oxide_runtime_api::BuiltinRegistry =
            Box::leak(Box::new(oxide_runtime_api::BuiltinRegistry::new(specs)));
        oxide_runtime_api::register_builtin_registry(registry);
    });
}
