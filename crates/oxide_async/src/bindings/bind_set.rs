use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{install_set, BindEnv};

/// 把 Set 构造器与原型方法绑定到 global。
///
/// 方法表、keys/@@iterator 别名、size/species 访问器与 global 槽经进程级注册表
/// 安装；最终 length 0（install_core_ctor_slot 以 nargs 0 收尾）。
///
/// `realm_id` 是目标所属 realm 的编号：well-known 符号键按 (realm 编号, 局部
/// 下标) 编码，realm 编号为 0 时与旧编码逐字节一致。
pub fn bind_set(env: BindEnv<'_>, global: &mut JsObject) {
    install_set(env, global);
}
