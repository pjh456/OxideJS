//! OxideJS 内置对象层（builtins）：内置实现模块的转出门面。
//!
//! 原始值域（Number、Math、Boolean、Symbol、Date）与 TypedArray、DataView、
//! spec 表落嵌套 crate `oxide_builtins_primitives`；String 与 RegExp 落嵌套
//! crate `oxide_builtins_string`；Array 落嵌套 crate `oxide_builtins_array`；
//! Map、Set、WeakMap、WeakSet 落嵌套 crate `oxide_builtins_collections`；
//! 其余组合对象域（Object、JSON、Reflect、Function、Error 与全局函数）落
//! `oxide_runtime_api`。本 crate 按原模块名转出各 crate 的模块，
//! 既有 `oxide_builtins::<模块>::<函数>` 路径不变。eval 已迁 `oxide_vm`
//! 本地实现，不再经本 crate。

pub use oxide_builtins_array::array;
pub use oxide_builtins_collections::{map, set, weak_map, weak_set};
pub use oxide_builtins_primitives::{boolean, builtin_specs, data_view, date, math, number, symbol, typed_array};
pub use oxide_builtins_string::{regexp, string};
pub use oxide_runtime_api::{
    array_buffer, atomics, bigint, broadcast_channel, builtins_log, console, disposable_stack, error, event,
    event_target, function, global, intl, iterator, json, message_channel, message_value, module, object, proxy,
    reflect, structured_clone, stubs, ta_codec, temporal, to_source,
};
