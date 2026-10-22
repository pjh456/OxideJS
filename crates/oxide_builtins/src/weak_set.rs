//! WeakSet 条目表：弱键集合。
//!
//! 成员为弱引用（GC mark 不产键边，死键由原地 sweep 的 mark 位判定后丢条目），
//! 无强值边（集合无值槽）。存储盒经 `Box::into_raw` 挂 `JsObject.native_data`，
//! GC 四站点（mark 边 / 原地 sweep 弱键定夺 / drop / 字节账目）经本模块四函数族
//! 接线，口径与 WeakMap 同形。
//! 弱键构建与 DDA 排除逻辑与 WeakMap 同形，直接复用 `weak_map::WeakKey` 与
//! `weak_map::weak_key_of`。构造器（iterable 协议）与 add/has/delete 三方法的
//! 品牌三分枝守卫（add 对不可弱持值抛 TypeError，has/delete 静默返 false）
//! 也在本模块，口径与 WeakMap 四方法同形。

use std::collections::HashMap;

use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_runtime_api::{NativeResult, VmHost};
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
        Self { members: HashMap::new() }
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

    /// 删除成员：命中返回 true，缺失静默（规范 delete 面返 false）。
    pub(crate) fn remove(&mut self, key: &WeakKey) -> bool {
        self.members.remove(key).is_some()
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
        (std::mem::size_of::<WeakSetInner>() + inner.members.capacity() * std::mem::size_of::<(WeakKey, ())>()) as u64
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

/// 读出 %WeakSet.prototype% 原型对象指针：经全局 `WeakSet` 构造器的
/// `prototype` 槽现值读取（弱族不占 BuiltinWorld 槽，重绑原位更新全局槽，
/// 经全局路径读恒为当前值）。
fn weak_set_proto_ptr<H: VmHost>(vm: &mut H) -> Result<*const JsObject, JsValue> {
    let global_ptr = vm.global_object().as_ptr();
    // SAFETY: 全局对象为 session 级根，本调用内有效。
    let global = unsafe { &*global_ptr };
    let global_val = JsValue::from_js_object(global_ptr as *mut JsObject);
    let si_weakset = vm.perm_intern("WeakSet");
    let ctor_val = vm
        .ordinary_get(global, si_weakset, global_val)
        .map_err(|e| crate::iterator::engine_error(vm, &e))?;
    let ctor_ptr = ctor_val.as_js_object_ptr();
    if ctor_ptr.is_null() {
        return Err(crate::error::create_type_error(vm, "WeakSet constructor unavailable"));
    }
    let si_prototype = vm.perm_intern("prototype");
    let proto_val = vm
        .ordinary_get(unsafe { &*ctor_ptr }, si_prototype, ctor_val)
        .map_err(|e| crate::iterator::engine_error(vm, &e))?;
    let proto_ptr = proto_val.as_js_object_ptr();
    if proto_ptr.is_null() {
        return Err(crate::error::create_type_error(vm, "WeakSet prototype unavailable"));
    }
    Ok(proto_ptr as *const JsObject)
}

/// NewTarget 判定：`this` 的原型链（深度上限 16）命中 %WeakSet.prototype%——
/// `new WeakSet()` 直接命中，子类 `super()` 经子类 prototype 链命中；普通
/// 调用（global/undefined）不命中。
fn is_new_target_this(this_val: JsValue, proto_ptr: *const JsObject) -> bool {
    if !this_val.is_object() {
        return false;
    }
    let this_ptr = this_val.as_js_object_ptr();
    if this_ptr.is_null() {
        return false;
    }
    // SAFETY: this 为执行核心产出的对象值，指针在本调用内有效。
    let mut proto = unsafe { &*this_ptr }.proto();
    for _ in 0..16 {
        if !proto.is_object() {
            return false;
        }
        let proto_obj_ptr = proto.as_js_object_ptr();
        if proto_obj_ptr.is_null() {
            return false;
        }
        if std::ptr::eq(proto_obj_ptr, proto_ptr) {
            return true;
        }
        // SAFETY: 原型链为执行核心产出的有效对象链。
        proto = unsafe { &*proto_obj_ptr }.proto();
    }
    false
}

/// `WeakSet` 构造器：NewTarget 校验（`this` 原型链命中 %WeakSet.prototype%）
/// 后建带空条目表的对象；提供可迭代实参时逐元素作成员值，经原型链读出的
/// `add` 方法逐项调用（add 抛面即品牌三分枝抛面）。
///
/// # 步骤
/// 1. 经全局构造器 `prototype` 槽读 %WeakSet.prototype%。
/// 2. 校验 NewTarget：`this` 原型链须命中该原型（普通调用 `WeakSet()` 抛
///    TypeError）。
/// 3. 创建空 WeakSet（proto = %WeakSet.prototype%，带空条目盒）。
/// 4. 取 adder = Get(set, "add")，要求可调用（否则 TypeError）；对可迭代实参
///    逐元素调用 adder。
///
/// # 边界与前提
/// - 无实参或实参为 null/undefined 时返回空 WeakSet，不触碰 adder。
/// - 空可迭代不调用 adder（原型 add 覆写探针口径）。
/// - 任一环节抛错先 IteratorClose 再透传原异常。
pub fn weak_set_constructor<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let proto_ptr = match weak_set_proto_ptr(vm) {
        Ok(ptr) => ptr,
        Err(exc) => return NativeResult::Err(exc),
    };

    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    if !is_new_target_this(this_val, proto_ptr) {
        return NativeResult::Err(crate::error::create_type_error(vm, "WeakSet constructor requires 'new'"));
    }

    let mut obj = JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(proto_ptr as *mut JsObject));
    obj.type_tag = JsObject::OBJ_TYPE_WEAK_SET;
    obj.set_native_data(Box::into_raw(Box::new(WeakSetInner::new())) as *mut u8);
    let set_obj = vm.alloc_object(obj);
    let set_val = JsValue::from_js_object(set_obj);

    if args.len() > 1 {
        let iterable = vm.reg(args[1]);
        if !iterable.is_undefined() && !iterable.is_null() {
            let set_ref = unsafe { &*set_obj };
            let add_si = vm.perm_intern("add");
            let adder = match vm.ordinary_get(set_ref, add_si, set_val) {
                Ok(v) => v,
                Err(err) => return NativeResult::Err(crate::iterator::engine_error(vm, &err)),
            };
            if !crate::iterator::is_callable(adder) {
                return NativeResult::Err(crate::error::create_type_error(vm, "WeakSet.add is not callable"));
            }
            if let Err(err) = crate::iterator::iterate_elements(vm, iterable, |vm, item| {
                match vm.call_function_sync(adder, set_val, &[item]) {
                    Ok(_) => Ok(()),
                    Err(err) => Err(crate::iterator::engine_error(vm, &err)),
                }
            }) {
                return NativeResult::Err(err);
            }
        }
    }

    NativeResult::Ok(set_val)
}

/// 可弱持弱键判定：`weak_key_of` 基础上再排除注册 symbol（`Symbol.for`
/// 产物，全局注册表按字符串键可寻址，非弱持有语义）。不可弱持返 `None`。
///
/// 注册表按局部下标（20 位）登记，`WeakKey::Symbol` 存的是含 realm 位的全局
/// 下标，须取局部下标查表。
fn held_weak_key<H: VmHost>(vm: &H, value: JsValue) -> Option<WeakKey> {
    let key = weak_key_of(value)?;
    if let WeakKey::Symbol(_) = key {
        // value 必为 symbol（weak_key_of 的 symbol 臂），取局部下标查注册表。
        if vm.symbol_key_for_id(value.as_symbol_local_index()).is_some() {
            return None;
        }
    }
    Some(key)
}

/// 品牌守卫只读核：receiver 为带条目盒的 WeakSet 时返回盒指针，其余形态
/// （非对象 / 无 [[WeakSetData]] 内部槽 / 盒缺失）返回 `None`，三方法一律
/// 按 `RequireInternalSlot` 抛 TypeError（仅值类型检查存在抛静差异）。
fn weak_set_brand_inner(this_val: JsValue) -> Option<*mut WeakSetInner> {
    if !this_val.is_object() {
        return None;
    }
    let ptr = this_val.as_js_object_ptr();
    if ptr.is_null() {
        return None;
    }
    // SAFETY: receiver 为调用方传入的值，native 执行期间有效。
    let obj = unsafe { &*ptr };
    if !obj.is_weak_set_obj() {
        return None;
    }
    let inner = obj.native_data() as *mut WeakSetInner;
    if inner.is_null() {
        return None;
    }
    Some(inner)
}

/// `WeakSet.prototype.add(value)`：值不可弱持（非对象非 symbol、HTML
/// DDA）抛 TypeError，receiver 非 WeakSet 抛 TypeError；成功后返回 this。
pub fn weak_set_add<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let Some(inner) = weak_set_brand_inner(this_val) else {
        return NativeResult::Err(crate::error::create_type_error(
            vm,
            "WeakSet.prototype.add called on non-WeakSet object",
        ));
    };
    let value = vm.reg(if args.len() > 1 { args[1] } else { 0 });
    let Some(key) = held_weak_key(vm, value) else {
        return NativeResult::Err(crate::error::create_type_error(vm, "WeakSet value must be an object"));
    };
    // SAFETY: 盒指针由构造路径写入，本调用内独占。
    unsafe { (*inner).insert(key) };
    NativeResult::Ok(this_val)
}

/// `WeakSet.prototype.has(value)`：receiver 非 WeakSet（非对象 / 无内部槽）抛
/// TypeError；值不可弱持静默返 false；命中返 true。
pub fn weak_set_has<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let Some(inner) = weak_set_brand_inner(this_val) else {
        return NativeResult::Err(crate::error::create_type_error(
            vm,
            "WeakSet.prototype.has called on non-WeakSet object",
        ));
    };
    let value = vm.reg(if args.len() > 1 { args[1] } else { 0 });
    let Some(key) = held_weak_key(vm, value) else {
        return NativeResult::Ok(JsValue::bool(false));
    };
    // SAFETY: 盒指针由构造路径写入，本调用内独占。
    unsafe { NativeResult::Ok(JsValue::bool((*inner).contains(&key))) }
}

/// `WeakSet.prototype.delete(value)`：receiver 非 WeakSet 抛 TypeError；值不
/// 可弱持静默返 false；命中删除返 true。
pub fn weak_set_delete<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let Some(inner) = weak_set_brand_inner(this_val) else {
        return NativeResult::Err(crate::error::create_type_error(
            vm,
            "WeakSet.prototype.delete called on non-WeakSet object",
        ));
    };
    let value = vm.reg(if args.len() > 1 { args[1] } else { 0 });
    let Some(key) = held_weak_key(vm, value) else {
        return NativeResult::Ok(JsValue::bool(false));
    };
    // SAFETY: 盒指针由构造路径写入，本调用内独占。
    unsafe { NativeResult::Ok(JsValue::bool((*inner).remove(&key))) }
}
