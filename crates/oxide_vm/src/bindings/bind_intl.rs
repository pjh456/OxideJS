use crate::bindings::builtin_registry::{install_intl, BindEnv};
use oxide_types::object::JsObject;

/// 把 Intl 命名空间对象与十组构造器/原型对绑定到 global。
///
/// 命名空间静态方法、十组构造器（length 与 supportedLocalesOf）、原型
/// @@toStringTag、命名空间成员槽与全局槽经进程级注册表安装，表序即原手工
/// 安装顺序。
pub fn bind_intl(env: BindEnv<'_>, global: &mut JsObject) {
    install_intl(env, global);
}
