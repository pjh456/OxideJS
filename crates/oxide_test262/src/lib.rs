//! oxide_test262 库面：test262 宿主对象 `$262` 的实现与注册。
//!
//! `$262` 经 oxide_vm 绑定层的宿主对象钩子注册（`register_host_hook`），
//! 完整初始化与 global 脏替换两条路径都会触发。runner 二进制经 `main.rs`
//! 引入同一模块；库面供 oxide_vm 的 `$262` 相关测试复用。

pub mod test262_host;

pub use test262_host::register_host_hook;
