use crate::bindings::builtin_registry::{install_broadcast_channel, BindEnv};
use oxide_types::object::JsObject;

/// 把 BroadcastChannel 构造器、原型方法与 global 槽绑定到 global。
///
/// 构造器/原型 P 占位、构造器面与 length、原型方法、name/readyState getter 与
/// on* 访问器经进程级注册表安装，表序即原手工安装顺序；on* 访问器为 VM 本地
/// 事件处理器。
pub fn bind_broadcast_channel(env: BindEnv<'_>, global: &mut JsObject) {
    install_broadcast_channel(env, global);
}
