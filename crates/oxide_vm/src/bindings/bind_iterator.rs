use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{install_iterator_ctor, BindEnv};

/// 绑定 `Iterator` 全局构造器（`prototype` = %IteratorPrototype%、`from`/`zip`/
/// `zipKeyed`/`concat` 方法）。
///
/// 构造器 Box 自建、identity 与静态方法表经进程级注册表安装；与 dirty reset 路径
/// 的 `bind_iterator_global` 共用 `install_iterator_ctor`。迭代器原型方法
/// （%IteratorPrototype% 的 `@@iterator` 与各集合原型 `next`）由
/// `rebind_dirty_builtins` 的 object 分支统一安装，本入口不重复绑定。
pub fn bind_iterator(env: BindEnv<'_>, global: &mut JsObject) {
    install_iterator_ctor(env, global);
}
