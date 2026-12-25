//! EventTarget 监听器注册表子 trait（per-realm 弱引用，目标对象裸指针为键）。

use oxide_types::object::JsObject;
use oxide_types::value::JsValue;

use crate::event_target::ListenerEntry;

/// EventTarget 监听器注册表（per-realm 弱引用，目标对象裸指针为键）。
pub trait HostEventTarget {
    /// 把一条监听器登记追加到目标对象的注册表条目（无条目时新建）。
    ///
    /// # 边界与前提
    /// - `target` 为登记时刻的目标对象指针（弱引用，不保活）；重复登记
    ///   （同 type + callback + capture）由调用方保证不发生。
    /// # 副作用
    /// - 写注册表（内部可变）；`entry` 的 callback 是 GC 对象边，mark 期经根枚举标活。
    fn et_register(&self, target: *mut JsObject, entry: ListenerEntry);
    /// 从目标对象的注册表移除同 type + callback + capture 的监听器条目；
    /// 不存在时 no-op。空集合条目随移除删除（不留空壳）。
    ///
    /// # 副作用
    /// - 写注册表（内部可变）；幂等，重复移除不报错。
    fn et_unregister(&self, target: *mut JsObject, type_si: u32, callback: JsValue, capture: bool);
    /// 查目标对象的监听器条目列表（返回克隆；无条目为空列表）。
    ///
    /// # 边界与前提
    /// - 列表元素含 callback 的 GC 对象边，调用方不得跨用户调用持有
    ///   （GC 可回收目标对象，须在下一次使用前重新查表校验）。
    fn et_lookup(&self, target: *mut JsObject) -> Vec<ListenerEntry>;
}
