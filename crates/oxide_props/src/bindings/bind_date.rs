use crate::bindings::builtin_registry::{install_date, BindEnv};
use oxide_types::object::JsObject;

/// 把 Date 构造器与原型方法绑定到 global。
///
/// 构造器（length 7）、3 个静态方法、48 个原型方法、@@toPrimitive 与全局槽
/// 经进程级注册表安装，表序即原手工安装顺序；@@toPrimitive 绑定后描述符
/// 改不可写由安装器复刻。
pub fn bind_date(env: BindEnv<'_>, global: &mut JsObject) {
    install_date(env, global);
}
