//! OxideJS 集合族内置实现：Map、Set、WeakMap、WeakSet 构造器、原型方法与
//! native 载荷盒接线函数族。存储结构常驻 `oxide_runtime_api`：`MapInner`
//! 在 `map` 模块、`SetKey`/`SetInner` 在 `set` 模块（runtime_api 的
//! structured_clone、message_value 与 iterator 反向取用，防依赖环），
//! 本 crate 经显式路径取用。

pub mod map;
pub mod set;
pub mod weak_map;
pub mod weak_set;
