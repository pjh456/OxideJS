/// 字节码缓存（自 `oxide_code_cache` 再导出）：按编译后的 module 缓存字节码，
/// 避免重复编译。
pub use oxide_code_cache::CodeForge;
/// kernel 会话与内置对象 id（本体在 `oxide_builtin_world`，此处再导出保持既有路径有效）。
pub mod kernel {
    pub use oxide_builtin_world::kernel::{
        BuiltinDirtySet, BuiltinFamily, BuiltinId, BuiltinSnapshot, KernelSession, NUM_BUILTINS,
    };
    pub use oxide_forge::{KernelConfig, KernelCore};
}
/// 内置对象世界（本体在 `oxide_builtin_world`）。
pub use oxide_builtin_world::builtin;
/// kernel 对外的核心类型（本体在 `oxide_forge` / `oxide_builtin_world`）。
pub use oxide_builtin_world::{bind_methods, KernelSession};
/// 通用消息队列与共享字节缓冲（本体在 `oxide_concurrency`）。
pub use oxide_concurrency::message_queue;
pub use oxide_concurrency::{SharedBuffer, SharedBufferError, SharedBufferLedger};
/// kernel 层日志宏（本体在 `oxide_forge`，target 仍为 `oxide::kernel`）。
pub use oxide_forge::kernel_log;
pub use oxide_forge::{kernel_debug, kernel_error, kernel_info, kernel_trace, kernel_warn};
/// 属性模板缓存与 shape 存储（本体在 `oxide_forge`）。
pub use oxide_forge::{prop_forge, shape_forge};
pub use oxide_forge::{KernelConfig, KernelCore};
/// 永久字符串 intern 表与键编码（本体在 `oxide_types`，此处再导出保持既有路径有效）。
pub use oxide_types::string_forge;
/// 模块命名空间再导出的绑定身份哨兵（本体在 `oxide_types`，此处再导出）。
pub use oxide_types::MODULE_NAMESPACE_BINDING;
