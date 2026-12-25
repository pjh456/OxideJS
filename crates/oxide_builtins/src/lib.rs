//! OxideJS 内置对象层（builtins）：`oxide_runtime_api` 内置实现模块的转出门面。
//!
//! 内置实现（Array、String、Date、Object、Map、Set、JSON、Math、Number、RegExp、
//! Symbol、TypedArray、ArrayBuffer、DataView、Reflect、Function、Error 与全局
//! 函数）全部落 `oxide_runtime_api`，本 crate 仅按原模块名转出，既有
//! `oxide_builtins::<模块>::<函数>` 路径不变。eval 已迁 `oxide_vm` 本地实现，
//! 不再经本 crate。

pub use oxide_runtime_api::{
    array, array_buffer, atomics, bigint, boolean, broadcast_channel, builtin_specs, builtins_log, console, data_view,
    date, disposable_stack, error, event, event_target, function, global, intl, iterator, json, map, math,
    message_channel, message_value, module, number, object, proxy, reflect, regexp, set, string, structured_clone,
    stubs, symbol, ta_codec, temporal, to_source, typed_array, weak_map, weak_set,
};
