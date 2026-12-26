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
//! 内置实现模块（error、object 等）落本 crate；原始值域
//! （number、math、boolean、symbol、date）与 TypedArray/DataView、
//! `builtin_specs` 表落 `oxide_builtins_primitives`，String 与 RegExp 落
//! `oxide_builtins_string`，Array 落 `oxide_builtins_array`，Event 族、
//! MessageChannel/MessageValue/BroadcastChannel、structuredClone 与
//! DisposableStack 落 `oxide_builtins_host`，Iterator、JSON、模块命名空间
//! native 组与 toSource 落 `oxide_builtins_core`（均为 `oxide_builtins` 的嵌套
//! crate）。Array 域共享助手（`from_engine_error`、`create_new_array`、
//! `to_integer_or_infinity_bounded`、`is_constructor_value`、
//! `arraylike_get`）与异常恢复助手（`engine_error`、`is_callable`）留本
//! crate 常驻模块。模块命名空间条目表机制落本 crate `module_ns`。
//! `oxide_builtins` 转出各 crate 的模块，内置 spec 表由入口侧
//! （Engine）组装注入。

// 自引用别名：迁入的内置实现模块保留 `oxide_runtime_api::` 路径写法。
extern crate self as oxide_runtime_api;

/// ArrayBuffer 内置对象实现（字节缓冲区与 byteLength/slice/isView）。
pub mod array_buffer;
/// Atomics 全局纯对象实现（10 个原子方法，单线程退化读-改-写）。
pub mod atomics;
/// BigInt 内置对象实现（constructor 与 prototype 的 toString）。
pub mod bigint;
/// builtins 层日志宏（`builtins_error`/`builtins_info` 等），target 为 `oxide::builtins`。
pub mod builtins_log;
/// Console 全局对象实现（log/warn/error/info/debug/trace 方法）。
pub mod console;
/// Error 内置对象实现（各类 Error 构造函数与 stack/toString）。
pub mod error;
/// Function 内置对象实现（call/apply/bind/toString）。
pub mod function;
/// 全局函数模块（URI 编解码与 Annex B 的 escape/unescape）。
pub mod global;
/// Intl 特性域（骨架阶段）：命名空间、十组构造器/原型对、getCanonicalLocales。
pub mod intl;
/// Map 存储结构常驻模块（`MapInner` 槽表与容量访问器）；Map 内置方法与 GC
/// 接线函数族在 `oxide_builtins_collections::map`。
pub mod map;
/// 模块命名空间条目表机制（`ModuleNsTable` 家族、deferred 状态盒与 GC/账目
/// 助手）；`__module*` native 组在 `oxide_builtins_core::module`。
pub mod module_ns;
/// Object 内置对象实现（keys/create/assign/defineProperty 等静态方法）。
pub mod object;
/// Proxy 内置对象实现（%Proxy% 构造器、参数与不变量校验、Proxy.revocable 与撤销函数）。
pub mod proxy;
/// Reflect 内置对象实现（属性操作镜像）。
pub mod reflect;
/// Set 存储结构常驻模块（`SetKey` 键包装与 `SetInner` 类型别名）；Set 内置
/// 方法在 `oxide_builtins_collections::set`。
pub mod set;
/// 未实现特性的占位 native 实现（统一抛 TypeError）。
pub mod stubs;
/// TypedArray base64/hex 编解码纯函数（FromBase64/FromHex 状态机与编码输出）。
pub mod ta_codec;
/// TypedArray/DataView 载荷类型与 vtable（实现在 `oxide_builtins_primitives`，
/// runtime_api 属性路径经 vtable 分派，对本 crate 外的 primitives 零依赖）。
pub mod ta_view;
/// Temporal 内置对象实现（目录模块树：Now / Instant / PlainDate / PlainTime / PlainDateTime / PlainMonthDay / PlainYearMonth / ZonedDateTime / Duration）。
pub mod temporal;

/// 内置绑定声明式注册表（`BuiltinSpec` / `BuiltinRegistry` 与静态注入钩子）。
pub mod builtin_registry;
/// ECMAScript 强转函数族。
mod coercion;
/// 动态编译服务接口（`Vm` 经它解耦对编译器的直接依赖）。
pub mod compiler_service;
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
    to_integer_or_infinity, to_integer_or_infinity_bounded, to_length, to_number, to_number_full, to_object,
    to_primitive, to_string, to_string_for_string_constructor, to_string_full, to_string_value_full, to_uint32,
    to_units_full, well_known_symbol_name, write_number_into, ToPrimitiveHint,
};
pub use compiler_service::{CompilerService, ModuleSourceLoader};
pub use host::{
    EvalCallForm, HostAtomics, HostBroadcast, HostCalls, HostCoercion, HostDynamicCompile, HostErrors, HostKernel,
    HostProperties, HostRegisters, HostSymbols, HostValues, ModuleEvalState, ProtoKind, ShapeNode, VmHost,
};
pub use native_result::{
    arraylike_get, create_new_array, engine_error, from_engine_error, is_callable, is_constructor_value, NativeResult,
};
