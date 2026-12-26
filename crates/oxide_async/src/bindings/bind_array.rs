use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{install_array, BindEnv};

/// 把 Array 构造器与原型方法绑定到 global。
///
/// 方法表、@@iterator 别名、global 槽与 species 访问器经进程级注册表安装；
/// kernel `bind_array_methods` 路径（36 原型方法 + 3 静态方法 + @@iterator）保留。
///
/// `realm_id` 是目标所属 realm 的编号：well-known 符号键按 (realm 编号, 局部
/// 下标) 编码，realm 编号为 0 时与旧编码逐字节一致。
pub fn bind_array(env: BindEnv<'_>, global: &mut JsObject) {
    install_array(env, global);
}
