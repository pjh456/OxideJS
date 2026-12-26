#![doc = "OxideJS - Register-based VM with epoch arena memory"]
//!
//! 字节码执行与运行时内核层：基于寄存器的 VM 负责执行 `CompiledModule` 的
//! bytecode，采用 epoch arena 管理 session 内对象内存，并提供 session 级
//! mark-sweep GC、VM 池、native 函数绑定与内置对象初始化。
//!
//! 核心入口为 [`vm::Vm`]；`VmPool` 负责 VM 实例的复用；`session_gc` 提供
//! session 内存回收；`bindings` 把内置对象绑定到每个 session 的 global 上。

mod arguments_gc;
mod async_disposable;
mod async_from_sync;
mod async_func;
mod async_generator;
/// Atomics.waitAsync waiter 核（`host` 特性门控：存储与实现在 oxide_host，
/// 关闭时 Vm 侧走 vmhost 的无存储委托）。
#[cfg(feature = "host")]
mod atomics;
/// 内置对象绑定模块：向 session 的 global 对象安装 Object/Array/... 及各原型。
pub mod bindings;
mod dispatch;
mod generator;
/// session 堆能力接口：分配入口、堆统计与收集入口（[`heap::Heap`]）。
pub mod heap;
/// 属性操作接口与写路径契约（[`PropOps`] / [`SetContract`]）。
pub mod props_api;
pub use props_api::{PropOps, SetContract};
/// 属性访问、内联缓存（IC）与代理逻辑五模块。
pub mod ic_helper;
pub mod prop_ops;
pub mod property;
pub mod props;
pub mod proxy;
pub mod vm_props;
/// 通用消息队列：`crossbeam_channel` 的薄封装，提供命名发送端/接收端类型与统一入口
/// （本体在 `oxide_kernel`，此处再导出保持既有路径有效）。
pub use oxide_kernel::message_queue;
/// native 函数签名类型（[`native::NativeFn`]），builtin 绑定与 VM 调用约定依赖它。
pub mod native;
/// native 载荷家族单点分类与每家族边函数引用（家族表，GC 各链注册面）。
mod native_box_dispatch;
/// Promise 运行时（状态盒 + 微任务队列 + 构造器/方法实现）。
pub mod promise;
/// 每 VM 的 realm 组合：内核会话、session GC 簿记与 10 个内建原型槽。
mod realm;
/// session 级 mark-sweep GC：标记-清扫 session arena 对象与 session 字符串。
pub mod session_gc;
/// ShadowRealm native 实现（构造器建影子 realm 与实例对象、evaluate / importValue 桩）。
mod shadow_realm;
mod suspended;
/// 寄存器 VM 主类型（[`vm::Vm`]）与其执行状态定义。
pub mod vm;
mod vm_dispatch_ctrl;
mod vm_dispatch_misc;
/// VM 层日志宏。
pub mod vm_log;
/// VM 池：多个 VM 实例的创建、复用与归还（[`vm_pool::VmPool`] / [`vm_pool::VmGuard`]）。
pub mod vm_pool;
mod vm_runtime;
mod vm_state;
mod vm_support;
/// JS 值类型再导出（来自 `oxide_types`），作为本 crate 公共 API 的一部分。
pub use oxide_types::value::JsValue;
