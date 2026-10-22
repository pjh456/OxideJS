//! WeakSet 条目表：弱键集合。
//!
//! 成员为弱引用（GC mark 不产键边，死键由原地 sweep 的 mark 位判定后丢条目），
//! 无强值边（集合无值槽）。存储盒经 `Box::into_raw` 挂 `JsObject.native_data`，
//! GC 四站点（mark 边 / 原地 sweep 弱键定夺 / drop / 字节账目）经本模块四函数族
//! 接线，口径与 WeakMap 同形。
//! 弱键构建与 DDA 排除逻辑与 WeakMap 同形，直接复用 `weak_map::WeakKey` 与
//! `weak_map::weak_key_of`；构造器与 add/has/delete 方法归后续卡。

use std::collections::HashMap;

use oxide_types::object::JsObject;
use oxide_types::value::JsValue;

use crate::weak_map::{weak_key_of, WeakKey};

/// WeakSet 内部槽 [[WeakSetData]]：`HashMap` 免迭代序需求（弱族无迭代器
/// 协议），无墓碑槽复杂度。
pub(crate) struct WeakSetInner {
    members: HashMap<WeakKey, ()>,
}

impl WeakSetInner {
    pub(crate) fn new() -> Self {
        Self {
            members: HashMap::new(),
        }
    }

    /// 按活条目数构造：原地重写整表重建时不缩容量口径。
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            members: HashMap::with_capacity(capacity),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.members.len()
    }

    pub(crate) fn contains(&self, key: &WeakKey) -> bool {
        self.members.contains_key(key)
    }

    pub(crate) fn insert(&mut self, key: WeakKey) {
        self.members.insert(key, ());
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = WeakKey> + '_ {
        self.members.keys().copied()
    }
}

/// 读出 WeakSet 对象的条目表指针；非 WeakSet 或盒缺失返回空指针。
/// 品牌三分枝（非对象 / 无内部槽 / 盒缺失）的守卫入口在方法族，此处只读。
pub(crate) fn weak_set_inner_of(obj: &JsObject) -> *const WeakSetInner {
    if !obj.is_weak_set_obj() {
        return std::ptr::null();
    }
    obj.native_data() as *const WeakSetInner
}

/// 收集 WeakSet 强边（GC mark）：成员为弱边、无强值边，边恒为空。函数族保留
/// 与 WeakMap 同形，供家族表按同一引用口径驱动。
pub fn weak_set_native_edges(_obj: &JsObject) -> Vec<JsValue> {
    Vec::new()
}

/// 原地重写 WeakSet 条目表的键：键经 `key_resolve` 判定（返回 `None` 即死键，
/// 条目丢弃；`Some` 改指新键）。键不提前改写，键的生死统一由弱键定夺路径
/// 判定（原地 sweep 弱键定夺按 mark 位定生死、死键条目丢弃）；提前改写键会
/// 引入定夺序依赖。按原表整表重建，免条目级原位换键的容量抖动。
pub fn rewrite_weak_set_native<K>(obj: &mut JsObject, mut key_resolve: K)
where
    K: FnMut(WeakKey) -> Option<WeakKey>,
{
    if !obj.is_weak_set_obj() {
        return;
    }
    // native_data 为构造路径写入的有效 Box 指针，原地重写期间独占。
    let inner = obj.native_data() as *mut WeakSetInner;
    if inner.is_null() {
        return;
    }
    unsafe {
        let mut rewritten = WeakSetInner::with_capacity((*inner).len());
        for key in (*inner).iter() {
            if let Some(new_key) = key_resolve(key) {
                rewritten.members.insert(new_key, ());
            }
        }
        *inner = rewritten;
    }
}

/// 只读核算 WeakSet 条目表字节（不释放），供 GC 账目核算；与
/// `drop_weak_set_native` 同口径（盒本体 + 桶容量按条目尺寸计）。
pub fn weak_set_native_size(obj: &JsObject) -> u64 {
    if !obj.is_weak_set_obj() {
        return 0;
    }
    let inner = weak_set_inner_of(obj);
    if inner.is_null() {
        return 0;
    }
    unsafe {
        let inner = &*inner;
        (std::mem::size_of::<WeakSetInner>() + inner.members.capacity() * std::mem::size_of::<(WeakKey, ())>())
            as u64
    }
}

/// 释放 WeakSet 条目表，返回释放字节数供泄漏统计；释放后置空保证对象侧
/// 幂等（收尾统一释放按表枚举不会再见）。
pub fn drop_weak_set_native(obj: &mut JsObject) -> u64 {
    let bytes = weak_set_native_size(obj);
    if bytes == 0 {
        return 0;
    }
    let inner = obj.native_data() as *mut WeakSetInner;
    // SAFETY: inner 非空（weak_set_native_size 已验证），Box::from_raw 恰好释放一次。
    unsafe {
        drop(Box::from_raw(inner));
    }
    obj.set_native_data(std::ptr::null_mut());
    bytes
}

/// 读条目数（测试探针）：非 WeakSet 或盒缺失返回 0。
pub fn weak_set_entry_count(obj: &JsObject) -> usize {
    if !obj.is_weak_set_obj() {
        return 0;
    }
    let inner = weak_set_inner_of(obj);
    if inner.is_null() {
        return 0;
    }
    unsafe { (*inner).len() }
}

/// 读给定弱键的成员性（测试探针）：非 WeakSet / 盒缺失 / 键缺失返回 false。
pub fn weak_set_probe_has(obj: &JsObject, key: JsValue) -> bool {
    if !obj.is_weak_set_obj() {
        return false;
    }
    let Some(key) = weak_key_of(key) else {
        return false;
    };
    let inner = weak_set_inner_of(obj);
    if inner.is_null() {
        return false;
    }
    unsafe { (*inner).contains(&key) }
}

/// 建空条目盒（测试探针）：供单测在构造体落地前先行制造带盒的 WeakSet 形对象。
pub fn weak_set_alloc_box() -> *mut u8 {
    Box::into_raw(Box::new(WeakSetInner::new())) as *mut u8
}

/// 向 WeakSet 形对象插一条（测试探针）：键不可弱持则静默忽略。
pub fn weak_set_insert(obj: &mut JsObject, key: JsValue) {
    if !obj.is_weak_set_obj() {
        return;
    }
    let Some(key) = weak_key_of(key) else {
        return;
    };
    let inner = obj.native_data() as *mut WeakSetInner;
    if inner.is_null() {
        return;
    }
    // SAFETY: 单测在盒写入前对象独占，指针指向有效盒。
    unsafe { (*inner).insert(key) }
}
