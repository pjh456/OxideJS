#![doc = "OxideJS - Register-based VM with epoch arena memory, Promise runtime and microtask queue"]
//!
//! 字节码执行与运行时内核层：基于寄存器的 VM 负责执行 `CompiledModule` 的
//! bytecode，采用 epoch arena 管理 session 内对象内存，并提供 session 级
//! mark-sweep GC、VM 池、native 函数绑定、内置对象初始化与 Promise 运行时
//! （状态盒 + 微任务队列）。核心入口为 [`vm::Vm`]。

mod arguments_gc;
mod async_disposable;
mod async_from_sync;
mod async_func;
mod async_generator;
/// Atomics.waitAsync waiter 核（`host` 特性门控：存储与实现在 oxide_host，
/// 关闭时 Vm 侧走 vmhost 的无存储委托）。
#[cfg(feature = "host")]
pub mod atomics;
/// 内置对象绑定模块：向 session 的 global 对象安装 Object/Array/... 及各原型。
pub mod bindings;
pub mod dispatch;
pub mod generator;
/// session 堆能力接口：分配入口、堆统计与收集入口（[`heap::Heap`]）。
pub mod heap;
/// 属性访问、内联缓存（IC）与代理逻辑。
pub mod ic_helper;
/// native 函数签名类型（[`native::NativeFn`]），builtin 绑定与 VM 调用约定依赖它。
pub mod native;
/// native 载荷家族单点分类与每家族边函数引用（家族表，GC 各链注册面）。
pub mod native_box_dispatch;
/// Promise 运行时：状态盒 + resolve/reject 闭包 + 微任务队列 + 构造器/方法实现。
pub mod promise;
/// PropOps 单一实现块：五个模块的 trait 方法体汇聚于此。
pub mod prop_ops;
pub mod property;
pub mod props;
/// 属性操作接口与写路径契约（[`PropOps`] / [`SetContract`]）。
pub mod props_api;
pub mod proxy;
/// 每 VM 的 realm 组合：内核会话、session GC 簿记与 10 个内建原型槽。
pub mod realm;
/// session 级 mark-sweep GC：标记-清扫 session arena 对象与 session 字符串。
pub mod session_gc;
/// ShadowRealm native 实现（构造器建影子 realm 与实例对象、evaluate / importValue 桩）。
pub mod shadow_realm;
pub mod suspended;
/// 寄存器 VM 主类型（[`vm::Vm`]）与其执行状态定义。
pub mod vm;
pub mod vm_dispatch_ctrl;
pub mod vm_dispatch_misc;
/// VM 层日志宏。
pub mod vm_log;
/// VM 池：多个 VM 实例的创建、复用与归还（[`vm_pool::VmPool`] / [`vm_pool::VmGuard`]）。
pub mod vm_pool;
pub mod vm_props;
pub mod vm_runtime;
pub mod vm_state;
pub mod vm_support;

/// JS 值类型再导出（来自 `oxide_types`），作为本 crate 公共 API 的一部分。
pub use oxide_types::value::JsValue;
/// Promise 运行时公共 API 再导出（状态盒、微任务类型、GC 边与 settled 读取）。
pub use promise::{
    drop_promise_native, for_each_job_value, promise_native_edges, promise_native_size, promise_settled_value,
    promise_state_ref, Microtask, PromiseReaction, PromiseState, PromiseStateKind,
};
pub use props_api::{PropOps, SetContract};
