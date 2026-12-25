//! `oxide_runtime_api` —— builtins 与 VM 之间的抽象接口。
//!
//! Builtins 以泛型方式针对 [`VmHost`] trait 编写
//! （`fn xxx<H: VmHost>(host: &mut H, args: &[u8]) -> NativeResult`）；`Vm`
//! 实现 `VmHost`。这打破了 builtins crate 与 `oxide_vm` 之间本会形成的
//! 循环依赖：
//!
//! `oxide_types ← oxide_runtime_api ← oxide_builtins ← oxide_vm`
//!
//! trait 面向泛型而非对象安全：单态化 `H = Vm` 使每个 `host.*()` 调用内联，
//! 相对 builtins 直接位于 `oxide_vm` 内部没有运行时开销。
//!
//! 内置实现模块（error、iterator、object、string、typed_array 等）与
//! `builtin_specs` 表均落本 crate：`oxide_builtins` 只转出本 crate 的模块，
//! `oxide_vm` 常规依赖只到本层，内置 spec 表由入口侧（Engine）组装注入。

// 自引用别名：迁入的内置实现模块保留 `oxide_runtime_api::` 路径写法。
extern crate self as oxide_runtime_api;

/// Array 内置对象实现（目录模块：common 共享助手、from 构造器与静态方法、element 元素变更、iterate 高阶迭代、sort_iterator 排序与迭代协议、immutable ES2023 不可变方法族）。
pub mod array;
/// ArrayBuffer 内置对象实现（字节缓冲区与 byteLength/slice/isView）。
pub mod array_buffer;
/// Atomics 全局纯对象实现（10 个原子方法，单线程退化读-改-写）。
pub mod atomics;
/// BigInt 内置对象实现（constructor 与 prototype 的 toString）。
pub mod bigint;
/// Boolean 内置对象实现（constructor 与 prototype 的 valueOf/toString）。
pub mod boolean;
/// BroadcastChannel 载荷盒（mpsc 发送/接收对与通道名，GC size/drop 两自由函数）。
pub mod broadcast_channel;
/// 内置声明式 spec 汇总（global 函数表与 Object 构造器/原型表）。
pub mod builtin_specs;
/// builtins 层日志宏（`builtins_error`/`builtins_info` 等），target 为 `oxide::builtins`。
pub mod builtins_log;
/// Console 全局对象实现（log/warn/error/info/debug/trace 方法）。
pub mod console;
/// DataView 内置对象实现（对 ArrayBuffer 的定点读写视图）。
pub mod data_view;
/// Date 内置对象实现（时间戳存取、get/set 系列与 to*String 系列）。
pub mod date;
/// DisposableStack/AsyncDisposableStack 内置对象实现（资源栈状态盒与 GC 追踪）。
pub mod disposable_stack;
/// Error 内置对象实现（各类 Error 构造函数与 stack/toString）。
pub mod error;
/// Event 基类实现（构造器、原型 getter 与传播方法，载荷盒与 GC 三自由函数族）。
pub mod event;
/// Function 内置对象实现（call/apply/bind/toString）。
pub mod function;
/// 全局函数模块（URI 编解码与 Annex B 的 escape/unescape）。
pub mod global;
/// Intl 特性域（骨架阶段）：命名空间、十组构造器/原型对、getCanonicalLocales。
pub mod intl;
/// 迭代器相关实现（Iterator 包装、for-of 底层迭代逻辑）。
pub mod iterator;
/// JSON 内置对象实现（parse/stringify）。
pub mod json;
/// Map 内置对象实现（键值集合与 entries/keys/values 迭代）。
pub mod map;
/// Math 内置对象实现（数学函数）。
pub mod math;
/// MessagePort 载荷盒（mpsc 双端与对端端口边，GC 三自由函数族）。
pub mod message_channel;
/// MessageValue 跨 realm 值传递抽象（`detach_message` / `rehydrate_message` 与
/// `Send` 中间表示，供 worker 调度跨线程消息复用）。
pub mod message_value;
/// 模块命名空间与求值辅助（import 实现内部用）。
pub mod module;
/// Number 内置对象实现（constructor 与 toFixed/isInteger 等）。
pub mod number;
/// Object 内置对象实现（keys/create/assign/defineProperty 等静态方法）。
pub mod object;
/// Proxy 内置对象实现（%Proxy% 构造器、参数与不变量校验、Proxy.revocable 与撤销函数）。
pub mod proxy;
/// Reflect 内置对象实现（属性操作镜像）。
pub mod reflect;
/// RegExp 内置对象实现（constructor/test/exec/toString）。
pub mod regexp;
/// Set 内置对象实现（值集合与 entries/values/keys 迭代）。
pub mod set;
/// String 内置对象实现（目录模块：common 共享工具、basic 基础方法、regex 正则与匹配）。
pub mod string;
/// 结构化克隆核（递归遍历加 seen 映射保共享引用、逐类型分派、DataCloneError 报错路径）。
pub mod structured_clone;
/// 未实现特性的占位 native 实现（统一抛 TypeError）。
pub mod stubs;
/// Symbol 内置对象实现（constructor/for/keyFor/toString）。
pub mod symbol;
/// TypedArray base64/hex 编解码纯函数（FromBase64/FromHex 状态机与编码输出）。
pub mod ta_codec;
/// Temporal 内置对象实现（目录模块树：Now / Instant / PlainDate / PlainTime / PlainDateTime / PlainMonthDay / PlainYearMonth / ZonedDateTime / Duration）。
pub mod temporal;
/// toSource 遗留扩展（九原型 own 方法与 null/undefined this 门禁）。
pub mod to_source;
/// TypedArray 内置对象实现（元素访问、fill/slice/subarray/set 等）。
pub mod typed_array;
/// WeakMap 条目表实现（弱键 → 强值盒与 GC 六站点接线函数族）。
pub mod weak_map;
/// WeakSet 条目表实现（弱键集合盒与 GC 四站点接线函数族）。
pub mod weak_set;

/// 内置绑定声明式注册表（`BuiltinSpec` / `BuiltinRegistry` 与静态注入钩子）。
pub mod builtin_registry;
/// ECMAScript 强转函数族。
mod coercion;
/// 动态编译服务接口（`Vm` 经它解耦对编译器的直接依赖）。
pub mod compiler_service;
/// EventTarget 监听器注册表数据类型（`ListenerEntry` / `EventTargetState`）。
pub mod event_target;
/// builtins 依赖的 `VmHost` 能力面：门面组合各能力子 trait。
mod host;
/// builtin native 函数的三态返回值。
mod native_result;
mod runtime_api_log;

pub use builtin_registry::{
    builtin_registry, register_builtin_registry, BuiltinConstValue, BuiltinCtorSlot, BuiltinRegistry, BuiltinSpec,
    BuiltinTarget,
};
pub use coercion::{
    abstract_eq, abstract_eq_primitives, bigint_data, bigint_to_f64, bigint_to_string, format_error_message,
    js_number_to_string, materialize_string_box, push_to_string, push_units_to, relational_compare, same_value,
    same_value_zero, strict_equality, string_concat, string_value_eq, to_bigint_full, to_boolean, to_int32,
    to_integer_or_infinity, to_length, to_number, to_number_full, to_object, to_primitive, to_string,
    to_string_for_string_constructor, to_string_full, to_string_value_full, to_uint32, to_units_full,
    well_known_symbol_name, write_number_into, ToPrimitiveHint,
};
pub use compiler_service::{CompilerService, ModuleSourceLoader};
pub use event_target::{EventTargetState, ListenerEntry};
pub use host::{
    EvalCallForm, HostAtomics, HostBroadcast, HostCalls, HostCoercion, HostDynamicCompile, HostErrors, HostEventTarget,
    HostKernel, HostProperties, HostRegisters, HostSymbols, HostValues, HostWorkerDelivery, ModuleEvalState, ProtoKind,
    ShapeNode, VmHost, WorkerMail, WorkerOutMail, WorkerPoll,
};
pub use native_result::NativeResult;
