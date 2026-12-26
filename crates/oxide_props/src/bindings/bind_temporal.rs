use crate::bindings::builtin_registry::{install_temporal, BindEnv};
use oxide_types::object::JsObject;

/// 把 Temporal 命名空间及其子对象绑定到 global。
///
/// Temporal.Now、8 个构造器域与命名空间成员槽、@@toStringTag 经进程级注册表
/// 安装，表序即原手工安装顺序。
pub fn bind_temporal(env: BindEnv<'_>, global: &mut JsObject) {
    install_temporal(env, global);
}
