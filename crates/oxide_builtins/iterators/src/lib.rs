//! OxideJS Iterator 域内置实现：Iterator 构造器与 `Iterator.prototype` 方法、
//! 迭代协议辅助（步骤推进、关闭、终止记录）、高阶消费方法（forEach、map、
//! filter、reduce、zip、concat 等）、迭代器包装构造与集合迭代器入口。
//! 存储与共享结构常驻 `oxide_runtime_api`，本 crate 经显式路径取用。

pub mod iterator;
