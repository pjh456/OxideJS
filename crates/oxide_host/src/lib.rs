//! oxide_host：宿主 worker 运行时（worker 线程、事件循环、消息交付、Worker 绑定、
//! Atomics 等待者存储与 EventTarget 监听器存储）。
//!
//! 关键约定：
//! - worker 事件循环、`WorkerMail` 通道操作与 Worker 对象绑定全在本 crate；
//!   `oxide_vm` 只留注入槽（[`HostWorkerSlot`]）与句柄类型（`WorkerHandle`）。
//! - Atomics 等待者与 EventTarget 监听器存储类型在 `oxide_vm::vm`（Vm 持有），
//!   读写、标根、剪枝与清表逻辑在本 crate（`state` 模块，经 `HostAtomicsSlot` /
//!   `HostEventSlot` 注入）。
//! - `oxide_engine` 经 `host` 特性注入：注册 Worker spec、宿主对象钩子与
//!   `HostWorkerSlot`（首次 run 前）；`oxide_vm` 关闭 `host` 特性时 worker 面
//!   整体消失（无注册表字段、无 Drop 关停、无 Worker 全局名），等待者与监听器
//!   表消失（登记 no-op、唤醒恒 0）。
//! - worker 脚本编译与执行在 worker 线程内完成；跨线程消息经 `MessageValue`
//!   （Send 中间表示），`JsValue` 不跨线程。

use oxide_vm::vm::HostWorkerSlot;

pub mod bind_worker;
pub mod bindings;
pub mod state;
pub mod worker;

/// Worker 族 spec（表序即安装顺序）：定义随 native 函数迁入
/// `oxide_vm::bindings::bind_host_worker`，两条注册表构造路径（`Engine::new`
/// 与 `Vm::new`）都追加同一份表；本 re-export 保持入口侧路径不变。
pub use oxide_vm::bindings::bind_host_worker::worker_builtin_specs;
pub use state::{host_atomics_slot, host_event_slot};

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
        let mut specs =
            oxide_builtins_primitives::builtin_specs::build_builtin_specs::<oxide_vm::vm::Vm>().into_specs();
        specs.extend(oxide_vm::bindings::builtin_registry::vm_local_builtin_specs());
        specs.extend(worker_builtin_specs());
        let registry: &'static oxide_runtime_api::BuiltinRegistry =
            Box::leak(Box::new(oxide_runtime_api::BuiltinRegistry::new(specs)));
        oxide_runtime_api::register_builtin_registry(registry);
        oxide_builtins_primitives::register_ta_vtable::<oxide_vm::vm::Vm>();
    });
}
