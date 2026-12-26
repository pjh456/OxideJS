//! OxideJS 二进制缓冲与索引视图内置实现：ArrayBuffer、SharedArrayBuffer、
//! TypedArray、DataView、Atomics 与 base64/hex 编解码。
//!
//! ArrayBuffer 字节缓冲与 resize/slice/transfer/isView 落 `array_buffer`；
//! Atomics 原子方法落 `atomics`；TypedArray 构造器、原型方法与元素访问落
//! `typed_array`；DataView 落 `data_view`；base64/hex 编解码纯函数落
//! `ta_codec`。TypedArray/DataView 载荷类型与 vtable 在
//! `oxide_runtime_api::ta_view`，runtime_api 的属性路径经 vtable 回到本
//! crate；`oxide_builtins_primitives` 的 spec 表与 vtable 组装引用本 crate。

// 自引用别名：迁移文件保留 `oxide_builtins_typed_arrays::` 路径写法。
extern crate self as oxide_builtins_typed_arrays;

pub mod array_buffer;
pub mod atomics;
pub mod data_view;
pub mod ta_codec;
pub mod typed_array;
