//! OxideJS 内置对象层（builtins）：内置实现模块的转出门面。
//!
//! 原始值域（Number、Math、Boolean、Symbol、Date）与 spec 表落嵌套 crate
//! `oxide_builtins_primitives`；ArrayBuffer、SharedArrayBuffer、TypedArray、
//! DataView、Atomics 与 base64/hex 编解码落嵌套 crate
//! `oxide_builtins_typed_arrays`；String 与 RegExp 落嵌套
//! crate `oxide_builtins_string`；Array 落嵌套 crate `oxide_builtins_array`；
//! Map、Set、WeakMap、WeakSet 落嵌套 crate `oxide_builtins_collections`；
//! JSON 落嵌套 crate `oxide_builtins_json`；Object、Reflect、Function、Error 构造器与原型方法、
//! Proxy、Console、全局
//! 函数、占位 stub 落嵌套 crate
//! `oxide_builtins_core`；模块命名空间 native 组、toSource 与 eval 落嵌套 crate
//! `oxide_builtins_module`；Iterator 落嵌套 crate `oxide_builtins_iterators`；
//! Event 族、MessageChannel/MessageValue/
//! BroadcastChannel、structuredClone 与 DisposableStack 落嵌套 crate
//! `oxide_builtins_host`；Error 的 `create_*` 助手与存储常驻结构落
//! `oxide_runtime_api`。本 crate 按原模块名转出各 crate 的模块，
//! 既有 `oxide_builtins::<模块>::<函数>` 路径不变。

pub use oxide_builtins_array::array;
pub use oxide_builtins_collections::{map, set, weak_map, weak_set};
pub use oxide_builtins_core::{console, error, function, global, object, proxy, reflect, stubs};
pub use oxide_builtins_host::{
    broadcast_channel, disposable_stack, event, event_target, host, message_channel, message_value, structured_clone,
};
pub use oxide_builtins_intl::intl;
pub use oxide_builtins_iterators::iterator;
pub use oxide_builtins_json::json;
pub use oxide_builtins_module::{eval, module, to_source};
pub use oxide_builtins_primitives::{boolean, builtin_specs, date, math, number, symbol};
pub use oxide_builtins_string::{regexp, string};
pub use oxide_builtins_temporal::temporal;
pub use oxide_builtins_typed_arrays::{array_buffer, atomics, data_view, ta_codec, typed_array};
pub use oxide_runtime_api::{bigint, builtins_log};
