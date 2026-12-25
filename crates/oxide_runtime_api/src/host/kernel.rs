//! 内核能力面子 trait（perm interner / shape forge / builtin world / global object）。

use std::ffi::c_void;
use std::sync::Arc;

use oxide_kernel::KernelCore;
use oxide_types::mem::P;
use oxide_types::object::JsObject;

use super::{ProtoKind, ShapeNode};

/// 内核能力面（perm interner / shape forge / builtin world / global object）。
pub trait HostKernel {
    /// intern 字符串键，返回其 si（perm interner，零分配共享键空间）。
    fn perm_intern(&self, s: &str) -> u32;
    /// 由 si 反查字符串键文本（si 非已登记字符串键时为 `None`）。
    fn perm_lookup(&self, si: u32) -> Option<&str>;
    /// shape 转换：在 `parent` 上追加属性 `prop_si` 返回新 shape id；
    /// 相同 (parent, prop_si) 组合恒返回同一 id。
    fn make_shape(&self, parent: u32, prop_si: u32) -> u32;
    /// 查 shape `shape_id` 中属性 `prop_si` 的槽位（该 shape 链上无此属性为 `None`）。
    fn lookup_position(&self, shape_id: u32, prop_si: u32) -> Option<u32>;
    /// 读 shape 节点（id 非有效 shape 为 `None`）。
    fn get_shape(&self, id: u32) -> Option<ShapeNode>;
    /// perm interner 裸指针（调用方解引用读键空间；interner 随 VM 存活）。
    fn perm_interner_ptr(&self) -> *const c_void;
    /// shape forge 裸指针（调用方解引用读 shape 链；forge 随 VM 存活）。
    fn shape_forge_ptr(&self) -> *const c_void;
    /// 读当前 session builtin world 的内建对象指针（原型 / 构造器）。
    fn builtin_proto(&self, kind: ProtoKind) -> *mut JsObject;
    /// 读 String 默认迭代器裸指针（绑定层未捕获时为 null 指针）。
    fn string_default_iterator(&self) -> *const JsObject;
    /// 读当前 session 全局对象（引用计数持久指针，跨调用存活）。
    fn global_object(&self) -> P<JsObject>;
    /// 读内核核共享指针（SAB 字节区构造用：`SharedBuffer` 随核的
    /// `shared_buffer_bytes` 账目登记与释放）。
    fn kernel_core(&self) -> Arc<KernelCore>;
}
