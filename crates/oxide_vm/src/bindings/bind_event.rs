use crate::bindings::builtin_registry::{install_event, BindEnv};
use oxide_types::object::JsObject;

/// 把 Event / MessageEvent / ErrorEvent / CustomEvent 构造器、EventTarget 原型
/// 方法与 global 槽绑定到 global。
///
/// 四组构造器/原型 P 占位、构造器面与 length、原型方法、原型 getter、Event
/// 常量与 EventTarget 三方法经进程级注册表安装，表序即原手工安装顺序；
/// global-dirty 保留原型经逐槽 lookup 守卫幂等。
pub fn bind_event(env: BindEnv<'_>, global: &mut JsObject) {
    install_event(env, global);
}
