use crate::bindings::builtin_registry::{install_message_channel, BindEnv};
use oxide_types::object::JsObject;

/// 把 MessageChannel 构造器、MessagePort 原型方法与 global 槽绑定到 global。
///
/// 构造器/原型 P 占位、构造器面与 length、原型方法、readyState 与 on* 访问器
/// 经进程级注册表安装，表序即原手工安装顺序；on* 访问器为 VM 本地事件处理器。
pub fn bind_message_channel(env: BindEnv<'_>, global: &mut JsObject) {
    install_message_channel(env, global);
}
