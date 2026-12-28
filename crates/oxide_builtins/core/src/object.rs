use oxide_kernel::shape_forge::{ShapeForge, EMPTY_SHAPE_ID};
use oxide_kernel::string_forge::PermInterner;
use oxide_types::arguments_map::ArgumentsMapState;
use oxide_types::object::{JsObject, PropAttributes, PropMetaEntry};
use oxide_types::private_key::{
    decode_symbol_key, encode_symbol_key, int_key_value, is_int_key, is_private_name_key, is_symbol_key, make_int_key,
    INT_KEY_COUNT,
};
use oxide_types::value::JsValue;

use oxide_runtime_api::{recv_reg, NativeResult, ProtoKind, VmHost};

use oxide_runtime_api::builtins_debug;
use oxide_runtime_api::error::BuiltinError;

/// 判断字符串是否为规范整数索引：非空、无前导零、全数字且值 <= 2^32-2
/// （array index 上限，2^32-1 落字符串键组）。
fn is_integer_index(key: &str) -> bool {
    if key.is_empty() || key.len() > 1 && key.as_bytes()[0] == b'0' {
        return false;
    }
    key.bytes().all(|b| b.is_ascii_digit()) && key.parse::<u64>().unwrap_or(u64::MAX) <= (1u64 << 32) - 2
}

/// 收集对象全部自身属性（数组元素区 + shape 链），按规范顺序排列：整数索引在前
/// 升序，其余保持插入序。si 指 interned 字符串键编号（PermInterner 分配的 u32 id）。
/// 返回 `(属性键 si, 绝对存储索引)`：数组对象元素区索引即绝对下标，命名属性 =
/// `array_prop_count + shape 槽位`；普通对象即 shape 槽位。TA 元素键（0..live
/// 长）以哨兵存储索引 `u32::MAX` 推入（无槽位），越界（含 detach）live 长 0 键集空。
pub fn walk_own_keys<H: VmHost>(vm: &H, obj: &JsObject) -> Vec<(u32, u32)> {
    let mut keys: Vec<(u32, u32)> = Vec::new();
    // TA 元素键：整数下标 0..live 长是可枚举自身属性（元素住 buffer，不在形状
    // 链）；越界（含 detach）live 长 0，键集自然空。哨兵存储下标 u32::MAX =
    // 无槽位（meta 读一律 None，取值消费方按键路由元素读）。
    if obj.is_typed_array_obj() {
        let len = (oxide_runtime_api::ta_view::ta_vtable().view_length)(vm as *const H as *mut (), obj) as u32;
        for i in 0..len.min(INT_KEY_COUNT) {
            keys.push((make_int_key(i), u32::MAX));
        }
    }
    // 数组元素区：整数下标是可枚举自身属性（hole 视为不存在），排在命名属性之前。
    if obj.is_array() {
        for i in 0..obj.array_prop_count {
            if obj.prop_meta_at(i).is_some_and(|m| m.is_hole()) {
                continue;
            }
            keys.push((make_int_key(i), i));
        }
    }
    let shape_id = obj.shape_id();
    let mut pos: u32 = 0;
    let mut shape_ids = Vec::new();
    let mut cursor = Some(shape_id);
    while let Some(id) = cursor {
        if id == EMPTY_SHAPE_ID {
            break;
        }
        if let Some(shape) = vm.get_shape(id) {
            cursor = shape.parent;
            // Symbol 键/私有名键非字符串属性名，排除在字符串枚举之外（但仍占 shape
            // 槽位，pos 计数须含它们才能与物理存储对齐）。
            if shape.property_name != u32::MAX {
                shape_ids.push(id);
            }
        } else {
            break;
        }
    }
    for id in shape_ids.iter().rev() {
        if let Some(shape) = vm.get_shape(*id) {
            if !is_symbol_key(shape.property_name) && !is_private_name_key(shape.property_name) {
                // 绝对存储索引：数组命名属性位于元素区之后。
                let store = if obj.is_array() { obj.array_prop_count + pos } else { pos };
                keys.push((shape.property_name, store));
            }
        }
        pos += 1;
    }
    // 类构造器属性序修正：shape 链构建序为 prototype→length→name（叶→根），
    // 规范要求的插入序为 length→name→prototype。按规范重排字符串键。
    if obj.is_class_constructor() {
        let canonical = ["length", "name", "prototype"];
        let mut canonical_map: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for (i, &name) in canonical.iter().enumerate() {
            canonical_map.insert(name, i);
        }
        // 按规范序重新排列字符串键，整数键保持原位。
        keys.sort_by(|(a_si, _), (b_si, _)| {
            let a_idx = int_or_string_index(vm, *a_si);
            let b_idx = int_or_string_index(vm, *b_si);
            match (a_idx, b_idx) {
                (Some(ai), Some(bi)) => ai.cmp(&bi),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => {
                    // 两者均为字符串键：查规范序。
                    let a_name = vm.perm_lookup(*a_si).unwrap_or("");
                    let b_name = vm.perm_lookup(*b_si).unwrap_or("");
                    let a_rank = canonical_map.get(a_name).copied().unwrap_or(usize::MAX);
                    let b_rank = canonical_map.get(b_name).copied().unwrap_or(usize::MAX);
                    // 规范键按序排，其余保持原序。
                    a_rank.cmp(&b_rank)
                }
            }
        });
    } else {
        keys.sort_by(|(a_si, _), (b_si, _)| {
            // 整数键（含 INT 区间键）以数值升序排在普通字符串键之前。
            let a_idx = int_or_string_index(vm, *a_si);
            let b_idx = int_or_string_index(vm, *b_si);
            match (a_idx, b_idx) {
                (Some(ai), Some(bi)) => ai.cmp(&bi),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
        });
    }
    keys
}

/// 取键 si（interned 字符串键编号）对应的数组下标值：整数键直接反解，字符串键查
/// interner 后判是否规范数字串。
fn int_or_string_index<H: VmHost>(vm: &H, si: u32) -> Option<u32> {
    if is_int_key(si) {
        return Some(int_key_value(si));
    }
    let key = vm.perm_lookup(si)?;
    is_integer_index(key).then(|| key.parse::<u32>().ok()).flatten()
}

/// 键 si 构造为 JS 可见字符串值（Object.keys / ownKeys / entries 族）：
/// 整数键反解数字串，字符串键经 `decode_key` 还原单元序列（孤立 surrogate
/// 构造为 FlatU16；良形键的输出为良形 UTF-8 字符串，与直接 `to_string` 结果一致）。
pub fn key_si_to_js_value<H: VmHost>(vm: &mut H, si: u32) -> JsValue {
    if is_int_key(si) {
        return vm.new_string(&int_key_value(si).to_string());
    }
    let units = vm
        .perm_lookup(si)
        .map(oxide_kernel::string_forge::decode_key)
        .unwrap_or_default();
    vm.new_string_units_owned(units)
}

/// 键 si 构造为 JS 可见属性键值（Proxy trap 的 P 实参）：Symbol 键还原为符号
/// 值（键自含 realm 编号与局部下标），整数键反解数字串，字符串键还原单元序列。
pub fn key_si_to_js_key<H: VmHost>(vm: &mut H, si: u32) -> JsValue {
    if is_symbol_key(si) {
        return symbol_key_to_value(si);
    }
    key_si_to_js_value(vm, si)
}

/// 读取对象自身属性描述符对象（`[[GetOwnProperty]]` 的 JS 可见形态）：缺失返
/// `Ok(None)`；deferred namespace 求值触发失败以异常值 `Err` 上抛（uncaught
/// 侧通道已还原为原错误值）。Proxy 的 `[[GetOwnProperty]]` trap 缺失落穿时
/// 经本函数取 target 的普通自身描述符。
pub fn own_descriptor_value<H: VmHost>(vm: &mut H, obj: &JsObject, key_si: u32) -> Result<Option<JsValue>, JsValue> {
    own_descriptor_of(vm, obj, key_si)
}

/// 收集对象自身全部 Symbol 键（shape 链），按键序排列（根→叶，即插入序）。
/// 与 [`walk_own_keys`] 互补：只返回 Symbol 键。返回 `(属性键 si, 绝对存储索引)`：
/// 槽位计数须含全部非空节点（含字符串键）并对数组加元素区偏移，与物理存储及
/// [`walk_own_keys`] 的口径一致，消费方（delete 重建）才能按槽位取回正确值。
pub fn walk_own_symbol_keys<H: VmHost>(vm: &H, obj: &JsObject) -> Vec<(u32, u32)> {
    let mut keys: Vec<(u32, u32)> = Vec::new();
    let shape_id = obj.shape_id();
    let mut shape_ids = Vec::new();
    let mut cursor = Some(shape_id);
    while let Some(id) = cursor {
        if id == EMPTY_SHAPE_ID {
            break;
        }
        if let Some(shape) = vm.get_shape(id) {
            cursor = shape.parent;
            if shape.property_name != u32::MAX {
                shape_ids.push(id);
            }
        } else {
            break;
        }
    }
    for (pos, id) in (0_u32..).zip(shape_ids.iter().rev()) {
        if let Some(shape) = vm.get_shape(*id) {
            // Symbol 键节点按绝对槽位回传（数组命名属性位于元素区之后）。
            let store = if obj.is_array() { obj.array_prop_count + pos } else { pos };
            if is_symbol_key(shape.property_name) {
                keys.push((shape.property_name, store));
            }
        }
    }
    keys
}

/// 把 Symbol 键反解为对应的 Symbol 值：键自含 realm 编号与局部下标，
/// 直接还原为 realm 感知符号值，无需外部上下文。
fn symbol_key_to_value(key: u32) -> JsValue {
    let (realm_id, local_index) = decode_symbol_key(key);
    JsValue::symbol_realm(realm_id, local_index)
}

/// 代理感知的自身键收集（规范 [[OwnPropertyKeys]] 完整形态）：普通对象经
/// walk_own_keys 加 walk_own_symbol_keys（整数键升序、字符串键插入序、Symbol
/// 键插入序）；代理经 ownKeys trap——缺失落穿 target 的自身键，存在时以 trap
/// 结果为准（ToList 去重，重复抛 TypeError，非字符串/符号元素抛 TypeError），
/// target 不可配置键须全部在 trap 结果中，target 不可扩展时 trap 结果须与
/// target 键集完全一致；target 上不有的键以哨兵存储下标返回（无槽位，描述符
/// 按缺失处理）。
///
/// # 步骤
/// 1. 非代理：walk_own_keys 加 walk_own_symbol_keys，存储对象即自身。
/// 2. 代理：先递归落穿 target（target 自身为代理时再路由）取 target 键。
/// 3. ownKeys trap 存在时 ToList 其结果（数组直读元素区、非数组按 length
///    读整数索引区），逐元素先 ToPropertyKey 再校验字符串/符号类型（规范
///    步 7），重复键抛 TypeError（规范步 8）。
/// 4. 不变量检查：target 不可配置键须在 trap 结果中；target 不可扩展时
///    键集完全一致（缺失键与多余键均抛 TypeError）。
/// 5. 返 trap 结果列表（trap 序），target 上有的键定位存储下标。
///
/// # 边界与前提
/// - `obj` 须为存活对象；代理的 target 由构造器校验为非空对象指针。
///
/// # 副作用
/// - trap 调用执行用户代码（含分配与 GC）；revoked 抛 TypeError。
///
/// # 返回
/// (键列表, 存储对象)：消费方读 meta/值一律经存储对象，不读代理本体。
///
/// # 错误语义
/// - `Err` 携异常值：trap 抛错经 uncaught 侧通道还原原值重抛保身份；
///   不变量与元素类型失败为 TypeError 值。
pub type OwnKeys<'a> = (Vec<(u32, u32)>, &'a JsObject);

/// ownKeys 代理路径统一错误出口：优先从 uncaught 侧通道还原原始异常值
/// （保 trap 抛出原值的身份），侧通道为空时按格式化文本构造异常。
fn own_keys_trap_exc<H: VmHost>(vm: &mut H, msg: oxide_types::error::VmError) -> JsValue {
    vm.take_uncaught_value()
        .unwrap_or_else(|| oxide_runtime_api::error::create_from_text(vm, &msg.to_string()))
}

pub fn own_keys_proxy_aware<'a, H: VmHost>(vm: &mut H, obj: &'a JsObject) -> Result<OwnKeys<'a>, JsValue> {
    if !obj.is_proxy_obj() {
        let mut keys = walk_own_keys(vm, obj);
        keys.extend(walk_own_symbol_keys(vm, obj));
        return Ok((keys, obj));
    }
    let target = crate::proxy::proxy_state_ref(obj).expect("状态盒").target;
    // SAFETY: target 由构造器校验为非空对象指针。
    let target_obj = unsafe { &*target.as_js_object_ptr() };
    // 落穿：target 自身为代理时递归再路由，普通对象取其自身键。
    let (target_keys, storage) = own_keys_proxy_aware(vm, target_obj)?;
    let trap_result = match vm.proxy_call_trap(obj, vm.perm_intern("ownKeys"), &[target]) {
        Ok(r) => r,
        Err(msg) => return Err(own_keys_trap_exc(vm, msg)),
    };
    let Some(result) = trap_result else {
        return Ok((target_keys, storage));
    };
    if !result.is_object() {
        return Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Proxy ownKeys trap returned a non-object",
        ));
    }
    // SAFETY: result 是非空对象指针。
    let result_obj = unsafe { &*result.as_js_object_ptr() };
    // ToList：数组直读元素区（hole 视为不存在）；非数组按 length 属性读整数
    // 索引区；逐元素先 ToPropertyKey 再校验元素须为字符串或符号（规范步 7），
    // 重复键抛 TypeError（规范步 8）。
    let mut trap_keys: Vec<u32> = Vec::new();
    if result_obj.is_array() {
        for i in 0..result_obj.array_prop_count {
            if result_obj.prop_meta_at(i).is_some_and(|m| m.is_hole()) {
                continue;
            }
            let raw = result_obj.get_prop_at(i);
            let si = vm.to_property_key_si(raw).map_err(|msg| own_keys_trap_exc(vm, msg))?;
            if !raw.is_string() && !raw.is_symbol() {
                return Err(oxide_runtime_api::error::create_type_error(
                    vm,
                    "Proxy ownKeys trap returned a key that is not a string or symbol",
                ));
            }
            if trap_keys.contains(&si) {
                return Err(oxide_runtime_api::error::create_type_error(
                    vm,
                    "Proxy ownKeys trap returned duplicate entries",
                ));
            }
            trap_keys.push(si);
        }
    } else {
        let length_val = vm
            .ordinary_get(result_obj, vm.perm_intern("length"), result)
            .map_err(|msg| own_keys_trap_exc(vm, msg))?;
        let len = oxide_runtime_api::to_length(length_val);
        for i in 0..len {
            // 大索引（2^30 以上）走字符串键形态（规范数字串）。
            let key_si = if i < INT_KEY_COUNT as u64 {
                make_int_key(i as u32)
            } else {
                vm.perm_intern(&i.to_string())
            };
            let val = vm
                .ordinary_get(result_obj, key_si, result)
                .map_err(|msg| own_keys_trap_exc(vm, msg))?;
            let si = vm.to_property_key_si(val).map_err(|msg| own_keys_trap_exc(vm, msg))?;
            if !val.is_string() && !val.is_symbol() {
                return Err(oxide_runtime_api::error::create_type_error(
                    vm,
                    "Proxy ownKeys trap returned a key that is not a string or symbol",
                ));
            }
            if trap_keys.contains(&si) {
                return Err(oxide_runtime_api::error::create_type_error(
                    vm,
                    "Proxy ownKeys trap returned duplicate entries",
                ));
            }
            trap_keys.push(si);
        }
    }
    // 规范步 11-22：target 自身键按可配置性分两档——不可配置键无论 target
    // 是否可扩展都须在 trap 结果中（缺失抛 TypeError）；target 可扩展时余键
    // 不受限，不可扩展时 target 全部键须齐全且 trap 结果不得含 target 之外
    // 的键（两侧缺失均抛 TypeError）。
    let mut non_configurable: Vec<u32> = Vec::new();
    let mut configurable: Vec<u32> = Vec::new();
    for (si, store) in &target_keys {
        let non_cfg = storage
            .prop_meta_at(*store)
            .map(|m| !m.attributes.configurable())
            .unwrap_or(false);
        if non_cfg {
            non_configurable.push(*si);
        } else {
            configurable.push(*si);
        }
    }
    for si in &non_configurable {
        if !trap_keys.contains(si) {
            return Err(oxide_runtime_api::error::create_type_error(
                vm,
                "Proxy ownKeys trap omitted a non-configurable target key",
            ));
        }
    }
    if !proxy_is_extensible(vm, target_obj)
        .map_err(|e| own_keys_trap_exc(vm, oxide_types::error::VmError::Flattened(e.to_string())))?
    {
        for si in &configurable {
            if !trap_keys.contains(si) {
                return Err(oxide_runtime_api::error::create_type_error(
                    vm,
                    "Proxy ownKeys trap omitted a key of a non-extensible target",
                ));
            }
        }
        for si in &trap_keys {
            if !target_keys.iter().any(|(k, _)| k == si) {
                return Err(oxide_runtime_api::error::create_type_error(
                    vm,
                    "Proxy ownKeys trap returned a key not present on a non-extensible target",
                ));
            }
        }
    }
    // 返 trap 结果列表（trap 序）：target 上有的键定位存储下标，target 上不
    // 有的键用哨兵下标（无槽位，meta 读恒 None，消费方按键路由描述符读）。
    let mut keys: Vec<(u32, u32)> = Vec::with_capacity(trap_keys.len());
    for si in &trap_keys {
        let store = target_keys.iter().find(|(k, _)| k == si).map(|(_, s)| *s).unwrap_or(u32::MAX);
        keys.push((*si, store));
    }
    Ok((keys, storage))
}

/// 收集对象自身全部 Symbol 键并按插入序物化为 Symbol 值。
///
/// 供 `Object.getOwnPropertySymbols` 与 `Reflect.ownKeys` 的 Symbol 段共用；
/// 与 [`walk_own_keys`] 互补，后者只返回字符串键与整数键。
///
/// # 边界与前提
/// - 无自身 Symbol 键时返回空向量；数组元素区不含 Symbol 键。
///
/// # 注意事项
/// - 只读 shape 链，不分配对象；well-known symbol 物化为符号原语。
pub fn own_symbol_key_values<H: VmHost>(vm: &H, obj: &JsObject) -> Vec<JsValue> {
    walk_own_symbol_keys(vm, obj)
        .iter()
        .map(|(key, _)| symbol_key_to_value(*key))
        .collect()
}

/// 按规范 [[OwnPropertyKeys]] 重排命名空间导出：字符串键按 UTF-16 单元序升序，
/// Symbol 键（`@@toStringTag`）保持在其后。
///
/// 命名空间导出在模块 body 执行期按语句序写入，而规范要求导出键有序。重建 shape
/// 链使插入序即枚举序，字符串枚举消费端（getOwnPropertyNames / Reflect.ownKeys /
/// for-in / Object.keys / JSON）无需各自特判。
///
/// # 边界与前提
/// - 仅对模块命名空间对象调用；无自身字符串键时只保留 Symbol 键。
///
/// # 副作用
/// - 重写 obj 的 shape 链与属性表并 bump generation；对象 identity、属性值与
///   描述符均不变。
pub fn sort_namespace_exports<H: VmHost>(vm: &mut H, obj: &mut JsObject) {
    // 收集字符串导出与其值/描述符；Symbol 键不参与字符串排序，收集后原序追加。
    let mut entries: Vec<(u32, JsValue, Option<PropMetaEntry>)> = walk_own_keys(vm, obj)
        .into_iter()
        .map(|(si, pos)| (si, obj.get_prop_at(pos), obj.prop_meta_at(pos)))
        .collect();
    let symbols: Vec<(u32, JsValue, Option<PropMetaEntry>)> = walk_own_symbol_keys(vm, obj)
        .into_iter()
        .map(|(si, pos)| (si, obj.get_prop_at(pos), obj.prop_meta_at(pos)))
        .collect();

    // 排序口径 = UTF-16 单元序（BMP 外字符的单元序与码点序不同）。
    entries.sort_by_cached_key(|(si, _, _)| namespace_key_units(vm, *si));

    // 重建 shape 链与属性表：插入序 = 枚举序。
    obj.set_shape_id(EMPTY_SHAPE_ID);
    obj.clear_props();
    for (si, value, meta) in entries.into_iter().chain(symbols) {
        let shape = vm.make_shape(obj.shape_id(), si);
        obj.set_shape_id(shape);
        let pos = obj.push_prop(value);
        if let Some(meta) = meta {
            if meta.is_accessor {
                obj.set_accessor_meta(pos, meta.get, meta.set, meta.attributes);
            } else {
                obj.set_data_meta(pos, meta.attributes);
            }
        }
    }
    obj.bump_generation();
}

/// 命名空间导出键的排序单元序列：字符串键取 UTF-16 单元，整数键取十进制文本。
fn namespace_key_units<H: VmHost>(vm: &H, si: u32) -> Vec<u16> {
    if is_int_key(si) {
        return int_key_value(si).to_string().encode_utf16().collect();
    }
    vm.perm_lookup(si).map(|key| key.encode_utf16().collect()).unwrap_or_default()
}

/// `Object.getOwnPropertySymbols(obj)`：返回全部自身 Symbol 键数组。
pub fn object_get_own_property_symbols<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let obj_ptr = match require_obj_arg(vm, args, "getOwnPropertySymbols") {
        Ok(ptr) => ptr,
        Err(err) => return NativeResult::Err(err),
    };

    // [[OwnPropertyKeys]] 触发（deferred namespace 先求值，cyclic 抛错）。
    let obj = unsafe { &*obj_ptr };
    if let Err(exc) = ensure_deferred_own_keys(vm, obj) {
        return NativeResult::Err(exc);
    }

    // 代理经 ownKeys trap 路由（缺失落穿 target）；本入口只取 Symbol 键。
    let (keys, _storage) = match own_keys_proxy_aware(vm, obj) {
        Ok(k) => k,
        Err(exc) => return NativeResult::Err(exc),
    };
    let symbols: Vec<JsValue> = keys
        .into_iter()
        .filter(|(si, _)| is_symbol_key(*si))
        .map(|(si, _)| symbol_key_to_value(si))
        .collect();

    let n = symbols.len();
    let array_proto = vm.builtin_proto(ProtoKind::ArrayProto);
    let arr = vm.alloc_object(JsObject::new_array(EMPTY_SHAPE_ID, JsValue::from_js_object(array_proto), n));
    for (i, v) in symbols.iter().enumerate() {
        unsafe {
            (*arr).set_prop_at(i, *v);
        }
    }
    unsafe {
        (*arr).set_prop_count(n);
    }
    NativeResult::Ok(JsValue::from_js_object(arr))
}

/// 字符串键是否为数组下标（"0"~"4294967294"，无前导零）。
fn array_index_of<H: VmHost>(vm: &H, key_si: u32) -> Option<u32> {
    if is_int_key(key_si) {
        return Some(int_key_value(key_si));
    }
    let key = vm.perm_lookup(key_si)?;
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    key.parse::<u32>().ok()
}

/// 自身属性删除结果三态：区分「属性缺失 / 已删除 / 不可配置」，让共享实现同时
/// 服务 delete 运算符（不可配置在严格模式须抛 TypeError）与
/// `Reflect.deleteProperty`（恒投影为布尔、不抛错）两个消费者。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeleteOutcome {
    /// 属性不在对象自身（含原型链属性）：删除按规范成功。
    Missing,
    /// 属性存在且已删除。
    Deleted,
    /// 属性存在但不可配置：删除失败。
    NonConfigurable,
}

/// 删除对象自身属性并返回三态结果（字节码 delete 与 Reflect.deleteProperty 共用）。
///
/// 数组下标键在元素区内时标记为 hole（值 undefined + hole meta），length 不变；
/// 越出元素区的大索引是命名属性（shape 链），落穿 shape 链查删。数组 length
/// 虚拟属性与命名属性经 shape 链处理。仅对象自身属性参与删除判定，原型链属性
/// 不影响结果。
///
/// # 步骤
/// 1. TA 数值键：界内索引返回 `NonConfigurable`（元素零修改）；数字无效键
///    返回 `Missing`；非数字串 / symbol 键落下方普通路径
/// 2. 数组 length 虚拟属性：不可配置，返回 `NonConfigurable`
/// 3. 数组下标元素：检查 configurable，`mark_hole_at` 标记为 hole；大索引
///    越出元素区落穿命名属性路径
/// 4. 命名属性：walk_own_keys 定位槽位，不可配置返回 `NonConfigurable`
/// 5. 数组先保存元素区（值 + meta），重建命名属性后恢复元素区
///
/// # 边界与前提
/// - 键不在对象自身（含原型链属性）返回 `Missing`
/// - 非 configurable 属性返回 `NonConfigurable`
/// - TA 键 live 长 0（detach / 收缩越界）时全数值键归数字无效，删除成功
/// - `key_si` 须已 intern
///
/// # 副作用
/// - 修改 obj 的 shape_id、属性表与 generation；数组元素区内容不变
/// - TA 数字无效臂同步全局内置镜像槽为 undefined（非全局内置 TA 上为 no-op）
///
/// # 注意事项
/// - 数组元素存在性以 `prop_meta_at` 的 hole 标记判定，删除后重新写入元素
///   会自动清除 hole 标记恢复存在
pub fn delete_own_property_outcome<H: VmHost>(
    vm: &mut H, obj: &mut JsObject, key_si: u32,
) -> Result<DeleteOutcome, JsValue> {
    // Proxy [[Delete]]：deleteProperty trap 以（target、P）调用；trap 缺失落穿
    // target 的普通删除路径（target 自身为代理时经递归再路由）；trap 报 false
    // 删除失败；trap 报 true 时 target 自身属性不可配置或 target 不可扩展抛
    // TypeError。
    if obj.is_proxy_obj() {
        let target = crate::proxy::proxy_state_ref(obj).expect("状态盒").target;
        let key = key_si_to_js_key(vm, key_si);
        let trap_result = match vm.proxy_call_trap(obj, vm.perm_intern("deleteProperty"), &[target, key]) {
            Ok(r) => r,
            Err(msg) => {
                let exc = vm
                    .take_uncaught_value()
                    .unwrap_or_else(|| oxide_runtime_api::error::create_from_text(vm, &msg.to_string()));
                return Err(exc);
            }
        };
        if let Some(r) = trap_result {
            let ok = vm
                .proxy_trap_bool_result(r, "deleteProperty")
                .map_err(|e| oxide_runtime_api::error::create_from_text(vm, &e.to_string()))?;
            if !ok {
                return Ok(DeleteOutcome::NonConfigurable);
            }
            // SAFETY: target 由构造器校验为非空对象指针。
            let target_obj = unsafe { &*target.as_js_object_ptr() };
            // targetDesc 缺失（步 8）直接返 true，不做不可配置 / 不可扩展检查；
            // 存在时先查不可配置（步 9）再查不可扩展（步 11）。
            if let Some(pos) = vm.get_own_property_slot(target_obj, key_si) {
                let meta = target_obj.prop_meta_at(pos);
                if meta.is_some_and(|m| !m.attributes.configurable()) {
                    return Err(oxide_runtime_api::error::create_type_error(
                        vm,
                        "Proxy deleteProperty trap reported true for a non-configurable target property",
                    ));
                }
                if !target_obj.is_extensible() {
                    return Err(oxide_runtime_api::error::create_type_error(
                        vm,
                        "Proxy deleteProperty trap reported true for a non-extensible target",
                    ));
                }
            }
            return Ok(DeleteOutcome::Deleted);
        }
        // SAFETY: target 由构造器校验为非空对象指针。
        return delete_own_property_outcome(vm, unsafe { &mut *target.as_js_object_ptr() }, key_si);
    }
    // deferred namespace 求值触发（[[Delete]]，symbol-like 键内部 no-op）：
    // 触发失败（cyclic / 失败缓存重抛）以异常值上抛，由调用边界恢复。
    // uncaught 侧通道已还原为原错误值，原值重抛保身份。
    if let Err(msg) = vm.ensure_deferred_ns_evaluation(obj, Some(key_si)) {
        let exc = vm
            .take_uncaught_value()
            .unwrap_or_else(|| oxide_runtime_api::error::create_from_text(vm, &msg.to_string()));
        return Err(exc);
    }
    // TA 数值键：界内索引不可配置（删除失败，元素零修改、镜像槽不同步）；
    // 数字无效键视为缺失（删除成功，镜像槽同步 undefined，对非全局内置 TA
    // 为 no-op）；非数字串 / symbol 键落下方普通属性路径。live 长 0
    // （detach / 收缩越界）时全数值键自然归数字无效，与读 / 写 / 定义面同口径。
    if obj.is_typed_array_obj() {
        match (oxide_runtime_api::ta_view::ta_vtable().index_gate)(vm as *mut H as *mut (), obj, key_si) {
            oxide_runtime_api::ta_view::TaIndexGate::NumericValid(_) => return Ok(DeleteOutcome::NonConfigurable),
            oxide_runtime_api::ta_view::TaIndexGate::NumericInvalid => {
                vm.sync_global_builtin_mirror(obj, key_si, JsValue::undefined());
                return Ok(DeleteOutcome::Missing);
            }
            oxide_runtime_api::ta_view::TaIndexGate::Ordinary => {}
        }
    }

    // mapped arguments exotic [[Delete]]：整数索引且映射存活时，属性不可配置返回
    // NonConfigurable（严格抛 TypeError、sloppy 返回 false）；可配置时移除映射并
    // 落穿普通删除路径。accessor 属性不移除映射（无参数寄存器同步）。
    if obj.is_arguments_obj() {
        let state_ptr = obj.native_data() as *mut ArgumentsMapState;
        if !state_ptr.is_null() {
            // SAFETY: native_data 由创建期 Box::into_raw 分配，生命周期与对象一致。
            let state = unsafe { &mut *state_ptr };
            if vm.arguments_mapping_alive(state) {
                if let Some(index) = array_index_of(vm, key_si) {
                    if (index as u16) < state.param_count && state.is_mapped(index as u16) {
                        let pos = vm.get_own_property_slot(obj, key_si);
                        let meta = pos.and_then(|p| obj.prop_meta_at(p));
                        let is_accessor = meta.is_some_and(|m| m.is_accessor);
                        let configurable = meta.map(|m| m.attributes.configurable()).unwrap_or(true);
                        if !configurable {
                            return Ok(DeleteOutcome::NonConfigurable);
                        }
                        if !is_accessor {
                            state.unmap(index as u16);
                        }
                    }
                }
            }
        }
    }

    // 数组下标元素在元素区，不参与 shape 链，单独删除（保持 length 不变）。
    if obj.is_array() {
        if let Some(index) = array_index_of(vm, key_si) {
            if index < obj.array_prop_count {
                let meta = obj.prop_meta_at(index);
                // 已是 hole 视为不存在；非 configurable 不可删。
                if meta.is_some_and(|m| m.is_hole()) {
                    return Ok(DeleteOutcome::Missing);
                }
                if meta.is_some_and(|m| !m.attributes.configurable()) {
                    return Ok(DeleteOutcome::NonConfigurable);
                }
                obj.mark_hole_at(index);
                obj.bump_generation();
                return Ok(DeleteOutcome::Deleted);
            }
            // 大索引越出元素区时是命名属性（shape 链），落穿下方查删路径。
        }
        // 非下标键：length 是虚拟属性（无 shape 槽、不在元素区），但描述符声明
        // configurable:false，删除恒失败。
        if key_si == vm.perm_intern("length") {
            return Ok(DeleteOutcome::NonConfigurable);
        }
    }

    // walk_own_keys 只返回字符串键；Symbol 键（well-known/用户）需另行定位。
    let keys = walk_own_keys(vm, obj);
    let mut all_keys = keys;
    if is_symbol_key(key_si) {
        all_keys.extend(walk_own_symbol_keys(vm, obj));
    }
    let Some(delete_pos) = all_keys.iter().find(|(si, _)| *si == key_si).map(|(_, pos)| *pos) else {
        // 属性缺失：delete 按规范返 true，镜像槽同步 undefined 保持
        // "槽 = A 侧原始存储"不变式（与入口预载缺位语义幂等）。
        vm.sync_global_builtin_mirror(obj, key_si, JsValue::undefined());
        return Ok(DeleteOutcome::Missing);
    };
    // walk_own_keys 已返回绝对存储索引（数组含元素区偏移），直接使用。
    if obj
        .prop_meta_at(delete_pos)
        .map(|meta| !meta.attributes.configurable())
        .unwrap_or(false)
    {
        return Ok(DeleteOutcome::NonConfigurable);
    }

    // 数组重建前保存元素区（值 + meta），重建后恢复到命名属性之前。
    let saved_elements: Vec<JsValue> = if obj.is_array() {
        (0..obj.array_prop_count).map(|i| obj.get_prop_at(i)).collect()
    } else {
        Vec::new()
    };
    let saved_element_meta: Option<Vec<Option<PropMetaEntry>>> = if obj.is_array() {
        Some((0..obj.array_prop_count).map(|i| obj.prop_meta_at(i)).collect())
    } else {
        None
    };

    let retained: Vec<(u32, JsValue, Option<PropMetaEntry>)> = all_keys
        .into_iter()
        // 数组元素区由下方独立保存/恢复，此处只重建命名属性（元素键绝对下标 <
        // 元素数）；TA 元素键（0..live 长）元素住 buffer 不占形状链，同样排除出
        // 重建，防经空 meta 取值 undefined 物化成 shape 链真 own 属性。
        .filter(|(si, pos)| {
            *pos != delete_pos
                && !(obj.is_array() && *pos < obj.array_prop_count)
                && !(obj.is_typed_array_obj() && is_int_key(*si))
        })
        .map(|(si, pos)| (si, obj.get_prop_at(pos), obj.prop_meta_at(pos)))
        .collect();

    // 重建 shape 链与属性表（数组先清空，含元素区，随后恢复）。
    obj.set_shape_id(EMPTY_SHAPE_ID);
    obj.clear_props();
    for (si, value, meta) in retained {
        let shape = vm.make_shape(obj.shape_id(), si);
        obj.set_shape_id(shape);
        let pos = obj.push_prop(value);
        if let Some(meta) = meta {
            if meta.is_accessor {
                obj.set_accessor_meta(pos, meta.get, meta.set, meta.attributes);
            } else {
                obj.set_data_meta(pos, meta.attributes);
            }
        }
    }
    if obj.is_array() {
        let n = saved_elements.len();
        obj.set_prop_count(n);
        for (i, val) in saved_elements.into_iter().enumerate() {
            obj.set_prop_at(i, val);
        }
        if let Some(saved_meta) = saved_element_meta {
            let meta = obj.ensure_array_elements_meta();
            for (i, entry) in saved_meta.into_iter().enumerate() {
                if let Some(entry) = entry {
                    while meta.len() <= i {
                        meta.push(None);
                    }
                    meta[i] = Some(entry);
                }
            }
        }
    }
    obj.bump_generation();
    // 删除成功：镜像槽同步 undefined（成员形删除 / Reflect.deleteProperty /
    // 0x9C 清槽同源收口，后两者对此幂等）。
    vm.sync_global_builtin_mirror(obj, key_si, JsValue::undefined());
    Ok(DeleteOutcome::Deleted)
}

/// 删除对象自身属性并投影为布尔（`Reflect.deleteProperty` 语义）：成功返回 true，
/// 属性不可配置返回 false；deferred namespace 求值触发失败以异常值上抛。
pub fn delete_own_property<H: VmHost>(vm: &mut H, obj: &mut JsObject, key_si: u32) -> Result<bool, JsValue> {
    Ok(delete_own_property_outcome(vm, obj, key_si)? != DeleteOutcome::NonConfigurable)
}

/// JS `Object()` 构造逻辑：创建空对象（prototype 为 null，由 VM 补装内置原型）。
pub fn object_constructor<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let val = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let object_proto = vm.builtin_proto(ProtoKind::ObjectProto);
    // 对象参数原样返回；原始值参数创建对应 boxed 对象（规范 ToObject）。
    if val.is_object() {
        return NativeResult::Ok(val);
    }
    if val.is_null() || val.is_undefined() {
        let obj = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(object_proto)));
        return NativeResult::Ok(JsValue::from_js_object(obj));
    }
    if val.is_int() || val.is_double() {
        let proto = vm.builtin_proto(ProtoKind::NumberProto);
        let obj = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(proto)));
        let obj_ref = unsafe { &mut *obj };
        obj_ref.type_tag = JsObject::OBJ_TYPE_NUMBER_OBJ;
        obj_ref.set_boxed_value(val);
        return NativeResult::Ok(JsValue::from_js_object(obj));
    }
    if val.is_string() {
        let proto = vm.builtin_proto(ProtoKind::StringProto);
        let obj = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(proto)));
        let obj_ref = unsafe { &mut *obj };
        obj_ref.type_tag = JsObject::OBJ_TYPE_STRING_OBJ;
        // 构造期物化：boxed_value 载荷与字符索引/length 固有属性同批落地。
        oxide_runtime_api::materialize_string_box(vm, obj_ref, val);
        return NativeResult::Ok(JsValue::from_js_object(obj));
    }
    if val.is_bool() {
        let proto = vm.builtin_proto(ProtoKind::BooleanProto);
        let obj = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(proto)));
        let obj_ref = unsafe { &mut *obj };
        obj_ref.type_tag = JsObject::OBJ_TYPE_BOOLEAN_OBJ;
        obj_ref.set_boxed_value(val);
        return NativeResult::Ok(JsValue::from_js_object(obj));
    }
    if val.is_symbol() {
        let proto = vm.builtin_proto(ProtoKind::SymbolProto);
        let obj = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(proto)));
        let obj_ref = unsafe { &mut *obj };
        obj_ref.type_tag = JsObject::OBJ_TYPE_SYMBOL_OBJ;
        obj_ref.set_boxed_value(val);
        return NativeResult::Ok(JsValue::from_js_object(obj));
    }
    if val.is_bigint() {
        let proto = vm.builtin_proto(ProtoKind::BigIntProto);
        let obj = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(proto)));
        let obj_ref = unsafe { &mut *obj };
        obj_ref.set_boxed_value(val);
        return NativeResult::Ok(JsValue::from_js_object(obj));
    }
    let obj = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(object_proto)));
    NativeResult::Ok(JsValue::from_js_object(obj))
}

/// 模块命名空间字符串导出按 exotic `[[GetOwnProperty]]` 读取活值状态：
/// - `Ok(Some(v))`：该键是已初始化导出，`v` 为条目活值；
/// - `Ok(None)`：非 module namespace / 非导出名 / symbol 键，调用方落普通属性路径；
/// - `Err(msg)`：导出名已预注册但未初始化，调用方抛 `msg` 对应的 ReferenceError。
///
/// # 注意事项
/// - 只查条目表、不读真实属性槽：条目表是 live 命名空间的权威状态，真实槽可能
///   只是初始化前的 `undefined` 占位。
fn namespace_export_get(obj: &JsObject, key_si: u32) -> Result<Option<JsValue>, &'static str> {
    if is_symbol_key(key_si) {
        return Ok(None);
    }
    // deferred namespace 求值后活值在真实 ns 条目表，读路径按权威对象查询。
    let target = oxide_runtime_api::module_ns::deferred_ns_read_target(obj);
    match oxide_runtime_api::module_ns::module_ns_export(target, key_si) {
        None => Ok(None),
        Some(oxide_runtime_api::module_ns::ModuleNsQuery::Initialized(v)) => Ok(Some(v)),
        Some(oxide_runtime_api::module_ns::ModuleNsQuery::Uninitialized) => {
            Err(oxide_runtime_api::module_ns::NS_UNINITIALIZED_MESSAGE)
        }
    }
}

/// values/entries 族单自身属性值读（EnumerableOwnProperties 的 Get）：模块命名空间
/// 导出走活值查询（未初始化抛 ReferenceError）；访问器属性触发 getter（this = 对象
/// 自身），异常传播原始抛出值；数据属性直读存储槽。TA 元素键无存储槽：live 界判
/// （含 detach/收缩）直读元素值，访问器语义不适用。
fn own_property_value<H: VmHost>(
    vm: &mut H, obj: &JsObject, obj_val: JsValue, si: u32, offset: u32,
) -> Result<JsValue, JsValue> {
    // TA 元素键无存储槽（元素住 buffer）：live 界判含 detach/收缩，直读元素值。
    if obj.is_typed_array_obj() && is_int_key(si) {
        return Ok((oxide_runtime_api::ta_view::ta_vtable().element_get)(
            vm as *mut H as *mut (),
            obj,
            int_key_value(si),
        )
        .unwrap_or(JsValue::undefined()));
    }
    match namespace_export_get(obj, si) {
        Ok(Some(value)) => return Ok(value),
        Ok(None) => {}
        Err(msg) => return Err(oxide_runtime_api::error::create_reference_error(vm, msg)),
    }
    if obj.is_accessor_meta(offset) {
        match vm.ordinary_get(obj, si, obj_val) {
            Ok(value) => return Ok(value),
            Err(msg) => {
                let exc = vm
                    .take_uncaught_value()
                    .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &msg.to_string()));
                return Err(exc);
            }
        }
    }
    Ok(obj.get_prop_at(offset))
}

/// `Object.keys(obj)`：返回可枚举自身属性的字符串名数组。
pub fn object_keys<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let obj_ptr = match require_obj_arg(vm, args, "keys") {
        Ok(ptr) => ptr,
        Err(err) => return NativeResult::Err(err),
    };

    let obj = unsafe { &*obj_ptr };
    // [[OwnPropertyKeys]] 触发（deferred namespace 先求值，cyclic 抛错）。
    if let Err(exc) = ensure_deferred_own_keys(vm, obj) {
        return NativeResult::Err(exc);
    }
    // 代理经 ownKeys trap 路由（缺失落穿 target）；meta 读经存储对象。
    // Object.keys 只取字符串键（规范 EnumerableOwnPropertyNames 的 key 形态），
    // Symbol 键在收集器内与字符串键同序，须在此过滤。
    let (keys, storage) = match own_keys_proxy_aware(vm, obj) {
        Ok(k) => k,
        Err(exc) => return NativeResult::Err(exc),
    };
    let owned_keys: Vec<(u32, u32)> = keys
        .into_iter()
        .filter(|(si, _)| !is_symbol_key(*si))
        .filter(|(_si, offset)| {
            storage
                .prop_meta_at(*offset)
                .map(|m| m.attributes.enumerable())
                .unwrap_or(PropAttributes::DEFAULT_DATA.enumerable())
        })
        .collect();
    // EnumerableOwnProperties 对每个字符串键走 `? [[GetOwnProperty]]`：未初始化导出抛错。
    for (si, _offset) in &owned_keys {
        if let Err(msg) = namespace_export_get(obj, *si) {
            return NativeResult::Err(oxide_runtime_api::error::create_reference_error(vm, msg));
        }
    }
    let n = owned_keys.len();
    let array_proto = vm.builtin_proto(ProtoKind::ArrayProto);
    let arr = vm.alloc_object(JsObject::new_array(EMPTY_SHAPE_ID, JsValue::from_js_object(array_proto), n));
    for (i, (si, _offset)) in owned_keys.iter().enumerate() {
        let key_val = key_si_to_js_value(vm, *si);
        unsafe {
            (*arr).set_prop_at(i, key_val);
        }
    }
    unsafe {
        (*arr).set_prop_count(n);
    }
    NativeResult::Ok(JsValue::from_js_object(arr))
}

/// `Object.create(proto, properties)`：以指定 prototype 创建新对象，可选地按
/// 属性描述符集合定义自身属性。
pub fn object_create<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.create: at least 1 argument required",
        ));
    }
    let proto_val = vm.reg(args[1]);
    if proto_val.is_null() {
        let obj = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::null()));
        if args.len() >= 3 && !vm.reg(args[2]).is_undefined() {
            match define_all_from_properties(vm, obj, vm.reg(args[2])) {
                Ok(()) => {}
                // 描述符字段读取期用户异常原值重抛。
                Err(DefineDescFailure::User(exc)) => return NativeResult::Err(exc),
                Err(DefineDescFailure::Engine(msg)) => {
                    // 强转期用户异常原值重抛；define 失败文本按 kind 前缀恢复原类型。
                    if let Some(exc) = vm.take_pending_length_exception() {
                        return NativeResult::Err(exc);
                    }
                    return NativeResult::Err(oxide_runtime_api::error::create_define_failure(vm, &msg));
                }
            }
        }
        return NativeResult::Ok(JsValue::from_js_object(obj));
    }
    if !proto_val.is_object() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.create: prototype must be an object or null",
        ));
    }
    let obj = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, proto_val));
    if args.len() >= 3 && !vm.reg(args[2]).is_undefined() {
        match define_all_from_properties(vm, obj, vm.reg(args[2])) {
            Ok(()) => {}
            // 描述符字段读取期用户异常原值重抛。
            Err(DefineDescFailure::User(exc)) => return NativeResult::Err(exc),
            Err(DefineDescFailure::Engine(msg)) => {
                // 强转期用户异常原值重抛；define 失败文本按 kind 前缀恢复原类型。
                if let Some(exc) = vm.take_pending_length_exception() {
                    return NativeResult::Err(exc);
                }
                return NativeResult::Err(oxide_runtime_api::error::create_define_failure(vm, &msg));
            }
        }
    }
    NativeResult::Ok(JsValue::from_js_object(obj))
}

/// `Object.assign(target, ...sources)`：拷贝各源对象的可枚举自身属性到目标，返回目标。
pub fn object_assign<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "Object.assign requires a target"));
    }
    let target_val = vm.reg(args[1]);
    let target_val = match oxide_runtime_api::to_object(target_val, vm) {
        Ok(val) => val,
        Err(msg) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &msg.to_string())),
    };
    let target_ptr = target_val.as_js_object_ptr();
    if target_ptr.is_null() {
        return NativeResult::Ok(target_val);
    }

    let mut all_assignments: Vec<(u32, JsValue)> = Vec::new();
    for &arg_reg in args.iter().skip(2) {
        // null/undefined 源静默跳过（语料口径，非规范 ToObject 抛错）；其余
        // 基元经 ToObject 装箱后走同一 walk（string 源自此获字符属性拷贝）。
        let source_val = match oxide_runtime_api::to_object(vm.reg(arg_reg), vm) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let source_ptr = source_val.as_js_object_ptr();
        if source_ptr.is_null() {
            continue;
        }
        // [[OwnPropertyKeys]] 触发（源对象，deferred namespace 先求值，cyclic 抛错）。
        if let Err(exc) = ensure_deferred_own_keys(vm, unsafe { &*source_ptr }) {
            return NativeResult::Err(exc);
        }
        let source = unsafe { &*source_ptr };
        // 源为代理时经 ownKeys trap 路由（缺失落穿 target）；trap 结果可含
        // target 上不有的键（哨兵下标，无槽位），须按键路由描述符读。
        let (source_keys, _storage) = match own_keys_proxy_aware(vm, source) {
            Ok(k) => k,
            Err(exc) => return NativeResult::Err(exc),
        };
        let enum_si = vm.perm_intern("enumerable");
        for (si, _offset) in source_keys {
            // CopyDataProperties：desc = ? from.[[GetOwnProperty]](nextKey)，
            // desc 缺失（代理 target 上不有的键）或不可枚举均跳过，不拷贝。
            let desc = match own_descriptor_of(vm, source, si) {
                Ok(d) => d,
                Err(exc) => return NativeResult::Err(exc),
            };
            let Some(desc_val) = desc else { continue };
            let enumerable = match desc_field_bool(vm, desc_val, enum_si) {
                Ok(e) => e,
                Err(exc) => return NativeResult::Err(exc),
            };
            if !enumerable {
                continue;
            }
            // ordinary_get 取值（receiver = 源对象）：数据属性等价直读，访问器属性
            // 触发 getter；getter 抛错按规范中断整个 assign。
            let val = match vm.ordinary_get(source, si, source_val) {
                Ok(v) => v,
                // getter 抛出的原始值在侧通道里：先取原值，ReferenceError 等引擎文本
                // 仍经 create_from_text 恢复类型，不得降级为 TypeError。
                Err(err) => return NativeResult::Err(oxide_runtime_api::from_engine_error(vm, &err.to_string())),
            };
            all_assignments.push((si, val));
        }
    }

    let target = unsafe { &mut *target_ptr };
    for (si, val) in all_assignments {
        // Set(to, key, value, true)：receiver 为目标对象（目标同名 setter 的 this 指向 target）。
        if let Err(err) = vm.ordinary_set(target, si, val, target_val, true) {
            // 目标 setter 抛出的原始值在侧通道里，先取原值；写入失败（不可写/不可扩展）
            // 是引擎判定，无原值时按规范造 TypeError。
            let thrown = vm.take_uncaught_value();
            return NativeResult::Err(
                thrown.unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &err.to_string())),
            );
        }
    }
    NativeResult::Ok(target_val)
}

/// `Object.is(a, b)`：按 SameValue 语义比较（NaN 相等、+0/-0 不等）。
pub fn object_is<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 3 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.is called with insufficient arguments",
        ));
    }
    let lhs = vm.reg(args[1]);
    let rhs = vm.reg(args[2]);
    NativeResult::Ok(JsValue::bool(oxide_runtime_api::same_value(lhs, rhs)))
}

/// 描述符定义通道的失败原因：`Engine` 为 DefineOwnProperty 失败文本
/// （kind 前缀约定不变，调用方按既有口径恢复）；`User` 为描述符字段读取期
/// 用户代码抛出的原始异常值，原值重抛。
pub(crate) enum DefineDescFailure {
    Engine(String),
    User(JsValue),
}

impl From<JsValue> for DefineDescFailure {
    fn from(exc: JsValue) -> Self {
        DefineDescFailure::User(exc)
    }
}

/// 按 ToPropertyDescriptor 语义把描述符定义/修改到对象的自身属性上。
///
/// 处理数据（value/writable）与访问器（get/set）两类描述符；描述符字段沿原型
/// 链解析（ordinary_get，触发 accessor getter）；字段缺失时按已有属性回填，
/// 新属性缺省字段为 false。
///
/// # 步骤
/// 1. 解析 value/get/set/writable/enumerable/configurable 字段
/// 2. 校验 data 与 accessor 字段互斥、getter/setter 可调用
/// 3. 按访问器/数据/无字段三种形态调用对应 define 操作
///
/// # 边界与前提
/// - `desc_val` 必须是对象；`key_si` 须已 intern
/// - 修改已有属性时缺省字段回填现有值；新属性缺省为 false
///
/// # 副作用
/// - 修改 obj 的 shape 链、属性表与 generation
///
/// # 注意事项
/// - 描述符字段读取期用户代码（accessor getter）抛出的异常经
///   `DefineDescFailure::User` 原值传播，调用方原值重抛。
pub(crate) fn define_from_descriptor<H: VmHost>(
    vm: &mut H, obj_ptr: *mut JsObject, key_si: u32, desc_val: JsValue,
) -> Result<(), DefineDescFailure> {
    // [[DefineOwnProperty]] 触发（deferred namespace 先求值，不经 GOP 传导；
    // symbol-like 键内部 no-op）。触发失败时 uncaught 侧通道已还原为原错误值，
    // 原值重抛保身份（cyclic 无原值时按文本重建）。
    if let Err(msg) = vm.ensure_deferred_ns_evaluation(unsafe { &*obj_ptr }, Some(key_si)) {
        let exc = vm
            .take_uncaught_value()
            .unwrap_or_else(|| oxide_runtime_api::error::create_from_text(vm, &msg.to_string()));
        return Err(DefineDescFailure::User(exc));
    }
    if !desc_val.is_object() {
        return Err(DefineDescFailure::Engine("Property description must be an object".to_string()));
    }

    let value_si = vm.perm_intern("value");
    let get_si = vm.perm_intern("get");
    let set_si = vm.perm_intern("set");
    let writable_si = vm.perm_intern("writable");
    let enumerable_si = vm.perm_intern("enumerable");
    let configurable_si = vm.perm_intern("configurable");

    // 六字段按规范序逐个 GetV，读取期异常原值传播（ReturnIfAbrupt）。
    let value_field = own_field(vm, desc_val, value_si)?;
    let get_field = own_field(vm, desc_val, get_si)?;
    let set_field = own_field(vm, desc_val, set_si)?;
    let writable_field = own_field(vm, desc_val, writable_si)?;
    let enumerable_field = own_field(vm, desc_val, enumerable_si)?;
    let configurable_field = own_field(vm, desc_val, configurable_si)?;

    // 数组 length 是无 shape 槽的虚拟数据属性：需与普通已有属性一样参与描述符
    // 缺省回填（writable 保持当前值、value 保持当前长度），其当前描述符由元素
    // 计数与独立可写位虚拟构造；enumerable/configurable 恒为 false。
    let length_si = vm.perm_intern("length");
    let is_array_length = unsafe { &*obj_ptr }.is_array() && key_si == length_si;

    // Proxy [[DefineOwnProperty]]：代理自身形状恒空，缺省回填读终极 target 的
    // 自身描述符（gOPD trap 由描述符读入口路由，本处读 target 普通存储）。
    let storage_obj = unsafe { &*obj_ptr };
    let storage_obj = if storage_obj.is_proxy_obj() {
        ultimate_target(storage_obj)
    } else {
        storage_obj
    };
    let existing_pos = if is_array_length {
        None
    } else {
        vm.get_own_property_slot(storage_obj, key_si)
    };
    let existing_meta = if is_array_length {
        let writable = unsafe { &*obj_ptr }.is_length_writable();
        Some(oxide_types::object::PropMetaEntry::data(PropAttributes::new(writable, false, false)))
    } else {
        existing_pos.map(|pos| {
            // 已有属性无显式 meta（普通数据属性/数组元素）时按默认属性回填：
            // 描述符缺省字段保持现有值（writable/enumerable/configurable 均 true），
            // 而非按新属性处理为 false（Object.defineProperty 省略字段不改已有属性）。
            storage_obj
                .prop_meta_at(pos)
                .unwrap_or_else(|| oxide_types::object::PropMetaEntry::data(PropAttributes::DEFAULT_DATA))
        })
    };
    let has_existing = existing_pos.is_some() || is_array_length;

    // 模块命名空间 exotic [[DefineOwnProperty]]（规范 10.4.6.5）：Symbol 键委托
    // 普通语义；导出键仅接受无变更、值不变或 writable:true，值变与 writable:false
    // 拒绝；非导出键由对象不可扩展在后续 define 处拒绝。enumerable/configurable
    // 与 accessor 的收窄由 define_* 的不可配置守卫承担。
    if unsafe { &*obj_ptr }.is_module_namespace() && !is_symbol_key(key_si) {
        let Some(pos) = existing_pos else {
            return Err(DefineDescFailure::Engine(
                "Cannot define property on module namespace: not an export".to_string(),
            ));
        };
        if writable_field.is_some_and(|w| !oxide_runtime_api::to_boolean(w)) {
            return Err(DefineDescFailure::Engine("Cannot redefine module namespace export".to_string()));
        }
        if let Some(v) = value_field {
            let obj = unsafe { &*obj_ptr };
            if !oxide_runtime_api::same_value(v, obj.get_prop_at(pos)) {
                return Err(DefineDescFailure::Engine("Cannot redefine module namespace export".to_string()));
            }
        }
    }

    // 修改已有属性时缺省字段回填现有值，仅定义新属性时缺省才为 false。
    let enumerable = enumerable_field
        .map(oxide_runtime_api::to_boolean)
        .unwrap_or_else(|| existing_meta.map(|m| m.attributes.enumerable()).unwrap_or(false));
    let configurable = configurable_field
        .map(oxide_runtime_api::to_boolean)
        .unwrap_or_else(|| existing_meta.map(|m| m.attributes.configurable()).unwrap_or(false));

    let has_data = value_field.is_some() || writable_field.is_some();
    let has_accessor = get_field.is_some() || set_field.is_some();
    if has_data && has_accessor {
        return Err(DefineDescFailure::Engine(
            "Invalid property descriptor: cannot mix data and accessor fields".to_string(),
        ));
    }

    let existing_value = if is_array_length {
        unsafe { &*obj_ptr }.logical_len_value()
    } else {
        existing_pos.map_or(JsValue::undefined(), |pos| storage_obj.get_prop_at(pos))
    };

    // 访问器描述符：解析 get/set（缺失字段回填现有属性）并做可调用性校验——
    // 规范步序先于索引/约束检查。
    let (get, set) = if has_accessor {
        let get = get_field.unwrap_or_else(|| {
            existing_meta
                .filter(|m| m.is_accessor)
                .map(|m| m.get)
                .unwrap_or(JsValue::undefined())
        });
        let set = set_field.unwrap_or_else(|| {
            existing_meta
                .filter(|m| m.is_accessor)
                .map(|m| m.set)
                .unwrap_or(JsValue::undefined())
        });
        if (!get.is_undefined() && !is_callable(get)) || (!set.is_undefined() && !is_callable(set)) {
            return Err(DefineDescFailure::Engine(
                "accessor descriptor get/set must be callable or undefined".to_string(),
            ));
        }
        (get, set)
    } else {
        (JsValue::undefined(), JsValue::undefined())
    };

    // TA 数值索引臂：置于混入/可调用检查之后、define 路由之前。字段在场四检查
    // 取原始描述符字段（非缺省回填后的属性位）；有效索引值臂缺省读当前元素
    // （通用描述符）；数字无效索引零副作用直接失败；非规范数字串 / symbol 键
    // 落真实自有属性路径。
    if unsafe { &*obj_ptr }.is_typed_array_obj() {
        match (oxide_runtime_api::ta_view::ta_vtable().index_gate)(
            vm as *mut H as *mut (),
            unsafe { &*obj_ptr },
            key_si,
        ) {
            oxide_runtime_api::ta_view::TaIndexGate::NumericValid(index) => {
                if has_accessor
                    || writable_field.is_some_and(|w| !oxide_runtime_api::to_boolean(w))
                    || enumerable_field.is_some_and(|e| !oxide_runtime_api::to_boolean(e))
                    || configurable_field.is_some_and(|c| !oxide_runtime_api::to_boolean(c))
                {
                    return Err(DefineDescFailure::Engine(
                        "cannot define property: TypedArray index only accepts a writable, enumerable, configurable data descriptor"
                            .to_string(),
                    ));
                }
                let value = value_field.unwrap_or_else(|| {
                    (oxide_runtime_api::ta_view::ta_vtable().element_get)(
                        vm as *mut H as *mut (),
                        unsafe { &*obj_ptr },
                        index,
                    )
                    .unwrap_or(JsValue::undefined())
                });
                return (oxide_runtime_api::ta_view::ta_vtable().element_define)(
                    vm as *mut H as *mut (),
                    unsafe { &mut *obj_ptr },
                    index,
                    value,
                )
                .map_err(|e| DefineDescFailure::Engine(e.to_string()));
            }
            oxide_runtime_api::ta_view::TaIndexGate::NumericInvalid => {
                return Err(DefineDescFailure::Engine(
                    "cannot define property: TypedArray index out of range".to_string(),
                ));
            }
            oxide_runtime_api::ta_view::TaIndexGate::Ordinary => {}
        }
    }

    // mapped arguments exotic [[DefineOwnProperty]]：整数索引且映射存活时，旧描述符
    // 可写且新描述符不可写则移除映射，新描述符含 value 且创建帧为顶帧时写参数
    // 寄存器；随后落穿普通 define 路径（描述符收窄校验由 define_data_property
    // 承担）。
    if unsafe { &*obj_ptr }.is_arguments_obj() {
        let state_ptr = unsafe { &*obj_ptr }.native_data() as *mut ArgumentsMapState;
        if !state_ptr.is_null() {
            // SAFETY: native_data 由创建期 Box::into_raw 分配，生命周期与对象一致。
            let state = unsafe { &mut *state_ptr };
            if vm.arguments_mapping_alive(state) {
                if let Some(index) = array_index_of(vm, key_si) {
                    if (index as u16) < state.param_count && state.is_mapped(index as u16) {
                        let old_writable = existing_meta.map(|m| m.attributes.writable()).unwrap_or(true);
                        let new_writable = if has_existing {
                            writable_field
                                .map(oxide_runtime_api::to_boolean)
                                .unwrap_or_else(|| existing_meta.map(|m| m.attributes.writable()).unwrap_or(false))
                        } else {
                            writable_field.map(oxide_runtime_api::to_boolean).unwrap_or(false)
                        };
                        if old_writable && !new_writable {
                            state.unmap(index as u16);
                        }
                        if let Some(v) = value_field {
                            // 参数寄存器仅创建帧为顶帧时写——嵌套调用期寄存器被被调方
                            // 占用，写之串值，参数值在 save_stack，存储值仍为权威
                            // 读源（与 [[Set]] 臂同口径）。
                            if vm.is_top_frame(state.frame_depth) {
                                let reg = (state.param_base as u16 + index as u16) as u8;
                                vm.set_reg(reg, v);
                            }
                        }
                    }
                }
            }
        }
    }

    let obj = unsafe { &mut *obj_ptr };
    if has_accessor {
        vm.define_accessor_property(obj, key_si, get, set, PropAttributes::new(false, enumerable, configurable))
            .map_err(|e| DefineDescFailure::Engine(e.to_string()))?;
    } else if has_data {
        let value = if has_existing {
            value_field.unwrap_or(existing_value)
        } else {
            value_field.unwrap_or(JsValue::undefined())
        };
        let writable = if has_existing {
            writable_field
                .map(oxide_runtime_api::to_boolean)
                .unwrap_or_else(|| existing_meta.map(|m| m.attributes.writable()).unwrap_or(false))
        } else {
            writable_field.map(oxide_runtime_api::to_boolean).unwrap_or(false)
        };
        vm.define_data_property(obj, key_si, value, PropAttributes::new(writable, enumerable, configurable))
            .map_err(|e| DefineDescFailure::Engine(e.to_string()))?;
    } else {
        if !has_existing {
            vm.define_data_property(
                obj,
                key_si,
                JsValue::undefined(),
                PropAttributes::new(false, enumerable, configurable),
            )
            .map_err(|e| DefineDescFailure::Engine(e.to_string()))?;
            return Ok(());
        }
        let is_accessor = existing_meta.map(|m| m.is_accessor).unwrap_or(false);
        let writable = existing_meta.map(|m| m.attributes.writable()).unwrap_or(true);
        let attrs = PropAttributes::new(writable, enumerable, configurable);
        if is_accessor {
            let get = existing_meta.map(|m| m.get).unwrap_or(JsValue::undefined());
            let set = existing_meta.map(|m| m.set).unwrap_or(JsValue::undefined());
            vm.define_accessor_property(obj, key_si, get, set, attrs)
                .map_err(|e| DefineDescFailure::Engine(e.to_string()))?;
        } else {
            vm.define_data_property(obj, key_si, existing_value, attrs)
                .map_err(|e| DefineDescFailure::Engine(e.to_string()))?;
        }
    }
    Ok(())
}

/// 把 properties 实参按 ToObject 装箱后遍历其可枚举自身属性，把每个值当作
/// 描述符定义到目标对象上。`Object.defineProperties` 与
/// `Object.create(proto, properties)` 共用。
///
/// # 步骤
/// 1. ToObject 装箱 properties（null/undefined 抛 TypeError，包装盒无键则零定义）
/// 2. 先对全部可枚举键完成描述符值收集（触发全部 getter），再逐键定义——
///    先取后写，避免前键定义影响后键读取
///
/// # 边界与前提
/// - 仅处理可枚举自身属性；描述符值经 ordinary_get 读取（触发访问器 getter）
/// - 描述符值的非对象校验由 define_from_descriptor 承担（ToPropertyDescriptor）
/// - String 盒装箱后自身键为物化的字符下标（值为对应字符），走同一
///   walk 路径；字符值非对象，ToPropertyDescriptor 按规范抛 TypeError
///
/// # 副作用
/// - 修改 target 的 shape 链、属性表与 generation
///
/// # 注意事项
/// - 描述符值读取期（getter）与字段读取期用户代码抛出的异常经
///   `DefineDescFailure::User` 原值传播，调用方原值重抛。
fn define_all_from_properties<H: VmHost>(
    vm: &mut H, target_ptr: *mut JsObject, props_val: JsValue,
) -> Result<(), DefineDescFailure> {
    // ToObject：原始值装箱；null/undefined 的 TypeError 文本经调用方 kind
    // 前缀恢复后原类型抛出。
    let props_obj =
        oxide_runtime_api::to_object(props_val, vm).map_err(|e| DefineDescFailure::Engine(e.to_string()))?;
    let props_ptr = props_obj.as_js_object_ptr();
    let descriptors: Vec<(u32, JsValue)> = {
        let props = unsafe { &*props_ptr };
        // 描述符对象为代理时经 ownKeys trap 路由（缺失落穿 target）；meta 读经
        // 存储对象。
        let (keys, storage) = own_keys_proxy_aware(vm, props)?;
        // 先物化可枚举自身键（meta 读经存储对象），再逐键经 ordinary_get 取
        // 描述符值（触发访问器 getter，异常原值传播）。
        let enumerable: Vec<u32> = keys
            .into_iter()
            .filter(|(_si, offset)| {
                !storage
                    .prop_meta_at(*offset)
                    .map(|m| !m.attributes.enumerable())
                    .unwrap_or(false)
            })
            .map(|(si, _)| si)
            .collect();
        let mut out = Vec::with_capacity(enumerable.len());
        for key_si in enumerable {
            let props = unsafe { &*props_ptr };
            let desc_val = vm
                .ordinary_get(props, key_si, props_obj)
                .map_err(|msg| DefineDescFailure::User(oxide_runtime_api::from_engine_error(vm, &msg.to_string())))?;
            out.push((key_si, desc_val));
        }
        out
    };
    for (key_si, desc_val) in descriptors {
        define_from_descriptor(vm, target_ptr, key_si, desc_val)?;
    }
    Ok(())
}

/// `Object.defineProperty(obj, key, descriptor)`：按 descriptor 定义/修改属性，
/// 支持数据与访问器描述符，兼容已有属性的默认回填。
pub fn object_define_property<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 4 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.defineProperty: expected at least 3 arguments",
        ));
    }
    // target 非对象直接抛 TypeError（不做 ToObject 装箱）。
    let obj_val = vm.reg(args[1]);
    if !obj_val.is_object() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.defineProperty called on non-object",
        ));
    }
    let obj_ptr = obj_val.as_js_object_ptr();
    // well-known symbol 等特殊键统一走 to_property_key_si（映射到各自的 Symbol 键），
    // 保证与计算属性访问、Reflect.defineProperty 等读键路径一致；键对象
    // ToPrimitive 失败（toString/valueOf 均返非原始值）按规范抛 TypeError。
    let si = match vm.to_property_key_si(vm.reg(args[2])) {
        Ok(si) => si,
        Err(e) => {
            // 强转期用户代码（valueOf / Symbol.toPrimitive）抛出的异常原值重抛。
            let exc = vm
                .take_uncaught_value()
                .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
            return NativeResult::Err(exc);
        }
    };

    match define_from_descriptor(vm, obj_ptr, si, vm.reg(args[3])) {
        Ok(()) => {}
        // 描述符字段读取期用户代码（accessor getter）抛出的异常原值重抛。
        Err(DefineDescFailure::User(exc)) => return NativeResult::Err(exc),
        Err(DefineDescFailure::Engine(msg)) => {
            // 强转期用户代码（valueOf / Symbol.toPrimitive）抛出的异常值转存专用槽，
            // 须原值重抛而非改写成引擎 TypeError。
            if let Some(exc) = vm.take_pending_length_exception() {
                return NativeResult::Err(exc);
            }
            // 定义期用户代码（Proxy trap）抛出的原始异常值原值重抛。
            if let Some(exc) = vm.take_uncaught_value() {
                return NativeResult::Err(exc);
            }
            return NativeResult::Err(oxide_runtime_api::error::create_define_failure(vm, &msg));
        }
    }
    NativeResult::Ok(obj_val)
}

/// 取单个自身属性的描述符对象（gOPD / gOPDs 共享核）：按 ToPropertyDescriptor
/// 形态构造描述符对象，proto = %Object.prototype%。
///
/// # 边界与前提
/// - 键不在对象自身返回 `Ok(None)`
/// - 模块命名空间未初始化导出返回 `Err`（ReferenceError，原值传播）
/// - TypedArray 界内整数键返回常量四字段描述符（writable/enumerable/
///   configurable 恒真，不读 buffer 状态）；数字无效与非数字串键落槽位路径
///
/// # 副作用
/// - 在 epoch 分配一个描述符对象
pub fn own_descriptor_of<H: VmHost>(vm: &mut H, obj: &JsObject, key_si: u32) -> Result<Option<JsValue>, JsValue> {
    // Proxy [[GetOwnProperty]]：getOwnPropertyDescriptor trap 以（target、P）
    // 调用；trap 缺失落穿 target 的自身描述符（target 自身为代理时经递归再
    // 路由）；trap 返 undefined 表示无属性（target 自身属性不可配置或 target
    // 不可扩展时抛 TypeError）；trap 返非对象按规范抛 TypeError；trap 返对象
    // 时与 target 自身描述符做不变量交叉检查（targetDesc 缺失仅在 target
    // 不可扩展时抛；targetDesc 不可配置时全量交叉检查与可扩展性无关）。
    if obj.is_proxy_obj() {
        let target = crate::proxy::proxy_state_ref(obj).expect("状态盒").target;
        // SAFETY: target 由构造器校验为非空对象指针。
        let target_obj = unsafe { &*target.as_js_object_ptr() };
        let key = key_si_to_js_key(vm, key_si);
        let trap_result = match vm.proxy_call_trap(obj, vm.perm_intern("getOwnPropertyDescriptor"), &[target, key]) {
            Ok(r) => r,
            Err(msg) => {
                let exc = vm
                    .take_uncaught_value()
                    .unwrap_or_else(|| oxide_runtime_api::error::create_from_text(vm, &msg.to_string()));
                return Err(exc);
            }
        };
        if let Some(r) = trap_result {
            if r.is_undefined() {
                // 规范步 10：targetDesc 缺失直接返 undefined；targetDesc 不可
                // 配置或 target 不可扩展均抛 TypeError。
                let target_desc = own_descriptor_of(vm, target_obj, key_si)?;
                if let Some(td) = target_desc {
                    if !desc_field_bool(vm, td, vm.perm_intern("configurable"))? {
                        return Err(oxide_runtime_api::error::create_type_error(
                            vm,
                            "getOwnPropertyDescriptor trap returned undefined for a non-configurable target property",
                        ));
                    }
                }
                if !proxy_is_extensible(vm, target_obj)
                    .map_err(|e| oxide_runtime_api::error::create_from_text(vm, &e.to_string()))?
                {
                    return Err(oxide_runtime_api::error::create_type_error(
                        vm,
                        "getOwnPropertyDescriptor trap returned undefined for a non-extensible target",
                    ));
                }
                return Ok(None);
            }
            if !r.is_object() {
                return Err(oxide_runtime_api::error::create_type_error(
                    vm,
                    "getOwnPropertyDescriptor trap returned a non-object",
                ));
            }
            proxy_gopd_invariant_check(vm, target_obj, key_si, r)?;
            return Ok(Some(r));
        }
        // SAFETY: target 由构造器校验为非空对象指针。
        return own_descriptor_of(vm, target_obj, key_si);
    }
    // deferred namespace 求值触发（[[GetOwnProperty]]，symbol-like 键内部 no-op）。
    // 触发失败时 uncaught 侧通道已还原为原错误值，原值重抛保身份。
    if let Err(msg) = vm.ensure_deferred_ns_evaluation(obj, Some(key_si)) {
        let exc = vm
            .take_uncaught_value()
            .unwrap_or_else(|| oxide_runtime_api::error::create_from_text(vm, &msg.to_string()));
        return Err(exc);
    }
    // 求值后描述符读真实 ns（deferred 对象自身槽位是预注册占位，活值在真实 ns）。
    let obj = oxide_runtime_api::module_ns::deferred_ns_read_target(obj);
    // TA 数值键：界内索引返回元素值 + 常量四字段描述符（writable/enumerable/
    // configurable 恒真）；数字无效与非数字串键落下方槽位路径（真实 own 属性
    // 原样返回，无属性则 None）。
    if obj.is_typed_array_obj() {
        if let oxide_runtime_api::ta_view::TaIndexGate::NumericValid(index) =
            (oxide_runtime_api::ta_view::ta_vtable().index_gate)(vm as *mut H as *mut (), obj, key_si)
        {
            let value = (oxide_runtime_api::ta_view::ta_vtable().element_get)(vm as *mut H as *mut (), obj, index)
                .unwrap_or(JsValue::undefined());
            let desc = alloc_desc_object(vm);
            let sh_ptr = vm.shape_forge_ptr() as *const ShapeForge;
            let sf_ptr = vm.perm_interner_ptr() as *const PermInterner;
            // SAFETY: desc 为本函数刚分配的 epoch 对象；sh/sf 为 kernel 永久引用。
            let d: &mut JsObject = unsafe { &mut *desc };
            let sh = unsafe { &*sh_ptr };
            let sf = unsafe { &*sf_ptr };
            push_desc_prop(d, sh, sf.intern("value").0, value);
            push_desc_prop(d, sh, sf.intern("writable").0, JsValue::bool(true));
            push_desc_prop(d, sh, sf.intern("enumerable").0, JsValue::bool(true));
            push_desc_prop(d, sh, sf.intern("configurable").0, JsValue::bool(true));
            return Ok(Some(JsValue::from_js_object(desc)));
        }
    }

    // 数组 length 是虚拟属性（无 shape 槽，ordinary_get 直接返回逻辑长度）：
    // 描述符 {value: len, writable: !frozen && 非显式收窄, enumerable: false,
    // configurable: false}。冻结数组与经 defineProperty 收窄的数组 writable=false。
    let length_si = vm.perm_intern("length");
    if obj.is_array() && key_si == length_si {
        let desc = alloc_desc_object(vm);
        let sh_ptr = vm.shape_forge_ptr() as *const ShapeForge;
        let sf_ptr = vm.perm_interner_ptr() as *const PermInterner;
        let d: &mut JsObject = unsafe { &mut *desc };
        let sh = unsafe { &*sh_ptr };
        let sf = unsafe { &*sf_ptr };
        push_desc_prop(d, sh, sf.intern("value").0, obj.logical_len_value());
        push_desc_prop(d, sh, sf.intern("writable").0, JsValue::bool(obj.is_length_writable()));
        push_desc_prop(d, sh, sf.intern("enumerable").0, JsValue::bool(false));
        push_desc_prop(d, sh, sf.intern("configurable").0, JsValue::bool(false));
        return Ok(Some(JsValue::from_js_object(desc)));
    }

    let Some(offset) = vm.get_own_property_slot(obj, key_si) else {
        return Ok(None);
    };
    // 模块命名空间字符串导出：`? [[Get]]` 读条目活值，未初始化抛 ReferenceError。
    let found_value = match namespace_export_get(obj, key_si) {
        Ok(Some(value)) => value,
        Ok(None) => obj.get_prop_at(offset),
        Err(msg) => return Err(oxide_runtime_api::error::create_reference_error(vm, msg)),
    };
    let found_meta = obj.prop_meta_at(offset);

    let desc = alloc_desc_object(vm);
    let sh_ptr = vm.shape_forge_ptr() as *const ShapeForge;
    let sf_ptr = vm.perm_interner_ptr() as *const PermInterner;
    let d: &mut JsObject = unsafe { &mut *desc };
    let sh = unsafe { &*sh_ptr };
    let sf = unsafe { &*sf_ptr };
    let meta = found_meta.unwrap_or_else(|| oxide_types::object::PropMetaEntry::data(PropAttributes::DEFAULT_DATA));
    if meta.is_accessor {
        push_desc_prop(d, sh, sf.intern("get").0, meta.get);
        push_desc_prop(d, sh, sf.intern("set").0, meta.set);
        push_desc_prop(d, sh, sf.intern("enumerable").0, JsValue::bool(meta.attributes.enumerable()));
        push_desc_prop(d, sh, sf.intern("configurable").0, JsValue::bool(meta.attributes.configurable()));
    } else {
        push_desc_prop(d, sh, sf.intern("value").0, found_value);
        push_desc_prop(d, sh, sf.intern("writable").0, JsValue::bool(meta.attributes.writable()));
        push_desc_prop(d, sh, sf.intern("enumerable").0, JsValue::bool(meta.attributes.enumerable()));
        push_desc_prop(d, sh, sf.intern("configurable").0, JsValue::bool(meta.attributes.configurable()));
    }
    Ok(Some(JsValue::from_js_object(desc)))
}

/// ToPropertyDescriptor 布尔字段读：字段缺失按 false（规范默认值），存在时
/// 经 ToBoolean 投影。
fn desc_field_bool<H: VmHost>(vm: &mut H, desc: JsValue, prop_si: u32) -> Result<bool, JsValue> {
    match own_field(vm, desc, prop_si)? {
        Some(v) => Ok(oxide_runtime_api::to_boolean(v)),
        None => Ok(false),
    }
}

/// [[IsExtensible]]（代理感知）：代理经 isExtensible trap 路由（实参 target，
/// 结果经 ToBoolean 投影，trap 报告须与 target 实际可扩展状态一致，不一致抛
/// TypeError），trap 缺失落穿 target；普通对象读自身标志。
pub fn proxy_is_extensible<H: VmHost>(vm: &mut H, obj: &JsObject) -> Result<bool, BuiltinError> {
    if !obj.is_proxy_obj() {
        return Ok(obj.is_extensible());
    }
    let target = crate::proxy::proxy_state_ref(obj).expect("状态盒").target;
    // SAFETY: target 由构造器校验为非空对象指针。
    let target_obj = unsafe { &*target.as_js_object_ptr() };
    let trap_result = vm.proxy_call_trap(obj, vm.perm_intern("isExtensible"), &[target])?;
    let Some(r) = trap_result else {
        return proxy_is_extensible(vm, target_obj);
    };
    let result = oxide_runtime_api::to_boolean(r);
    if result != proxy_is_extensible(vm, target_obj)? {
        return Err(BuiltinError::Type(
            "Proxy isExtensible trap result is inconsistent with target".to_string(),
        ));
    }
    Ok(result)
}

/// Proxy [[GetOwnProperty]] trap 返回值的不变量检查（规范 [[GetOwnProperty]]
/// 步 14-16 形态）：`IsCompatiblePropertyDescriptor`（三参形态）在 targetDesc
/// 缺失且 target 不可扩展时抛 TypeError；targetDesc 不可配置时执行全量交叉检查
/// （与可扩展性无关）：result 可配置抛、enumerable 须一致、数据与访问器形态须
/// 一致、访问器 get/set 须一致、target 不可写时 result 不得放宽为可写且值须
/// SameValue；targetDesc 可配置时无约束。结果描述符不可配置时 targetDesc 必须
/// 存在且不可配置，且 result 不可写时 target 不得可写（无条件抛，无值相等豁免）。
/// 违反抛 TypeError。
fn proxy_gopd_invariant_check<H: VmHost>(
    vm: &mut H, target: &JsObject, key_si: u32, result_desc: JsValue,
) -> Result<(), JsValue> {
    let cfg_si = vm.perm_intern("configurable");
    let enum_si = vm.perm_intern("enumerable");
    let get_si = vm.perm_intern("get");
    let set_si = vm.perm_intern("set");
    let writable_si = vm.perm_intern("writable");
    let value_si = vm.perm_intern("value");
    let extensible =
        proxy_is_extensible(vm, target).map_err(|e| oxide_runtime_api::error::create_from_text(vm, &e.to_string()))?;
    let target_desc = own_descriptor_of(vm, target, key_si)?;
    // IsCompatiblePropertyDescriptor（三参形态）：targetDesc 缺失仅在 target
    // 不可扩展时抛；targetDesc 不可配置时执行全量交叉检查（与可扩展性无关）；
    // targetDesc 可配置时无约束。
    match target_desc {
        None => {
            if !extensible {
                return Err(oxide_runtime_api::error::create_type_error(
                    vm,
                    "getOwnPropertyDescriptor trap reported a property that does not exist on a non-extensible target",
                ));
            }
        }
        Some(td) => {
            if !desc_field_bool(vm, td, cfg_si)? {
                // targetDesc 不可配置：result 可配置抛。
                if let Some(cfg) = own_field(vm, result_desc, cfg_si)? {
                    if oxide_runtime_api::to_boolean(cfg) {
                        return Err(oxide_runtime_api::error::create_type_error(
                            vm,
                            "getOwnPropertyDescriptor trap reported a configurable descriptor for a non-configurable target property",
                        ));
                    }
                }
                // targetDesc 不可配置：enumerable 须一致（字段缺失不检查）。
                if let Some(en) = own_field(vm, result_desc, enum_si)? {
                    if oxide_runtime_api::to_boolean(en) != desc_field_bool(vm, td, enum_si)? {
                        return Err(oxide_runtime_api::error::create_type_error(
                            vm,
                            "getOwnPropertyDescriptor trap reported a different enumerable flag for a non-configurable target property",
                        ));
                    }
                }
                let result_get = own_field(vm, result_desc, get_si)?;
                let target_get = own_field(vm, td, get_si)?;
                if target_get.is_some() {
                    if result_get.is_none() || result_get != target_get {
                        return Err(oxide_runtime_api::error::create_type_error(
                            vm,
                            "getOwnPropertyDescriptor trap reported a different getter for a non-configurable target accessor",
                        ));
                    }
                    let target_set = own_field(vm, td, set_si)?;
                    let result_set = own_field(vm, result_desc, set_si)?;
                    if target_set.is_some() {
                        if result_set.is_none() || result_set != target_set {
                            return Err(oxide_runtime_api::error::create_type_error(
                                vm,
                                "getOwnPropertyDescriptor trap reported a different setter for a non-configurable target accessor",
                            ));
                        }
                    } else if result_set.is_some() {
                        return Err(oxide_runtime_api::error::create_type_error(
                            vm,
                            "getOwnPropertyDescriptor trap reported a setter for a target accessor without setter",
                        ));
                    }
                } else {
                    if result_get.is_some() {
                        return Err(oxide_runtime_api::error::create_type_error(
                            vm,
                            "getOwnPropertyDescriptor trap reported a getter for a non-configurable target data property",
                        ));
                    }
                    if own_field(vm, result_desc, set_si)?.is_some() {
                        return Err(oxide_runtime_api::error::create_type_error(
                            vm,
                            "getOwnPropertyDescriptor trap reported a setter for a non-configurable target data property",
                        ));
                    }
                    // target 不可写：result 不得放宽为可写，result 有值字段时
                    // 值须 SameValue。
                    if !desc_field_bool(vm, td, writable_si)? {
                        if let Some(w) = own_field(vm, result_desc, writable_si)? {
                            if oxide_runtime_api::to_boolean(w) {
                                return Err(oxide_runtime_api::error::create_type_error(
                                    vm,
                                    "getOwnPropertyDescriptor trap reported a writable descriptor for a non-writable target property",
                                ));
                            }
                        }
                        if let Some(v) = own_field(vm, result_desc, value_si)? {
                            let target_value = own_field(vm, td, value_si)?.unwrap_or(JsValue::undefined());
                            if !oxide_runtime_api::same_value(v, target_value) {
                                return Err(oxide_runtime_api::error::create_type_error(
                                    vm,
                                    "getOwnPropertyDescriptor trap reported a different value for a non-writable target property",
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    // 结果描述符不可配置：target 自身属性必须存在且不可配置；result 不可写且
    // target 可写无条件抛（无值相等豁免）。
    if !desc_field_bool(vm, result_desc, cfg_si)? {
        match target_desc {
            None => {
                return Err(oxide_runtime_api::error::create_type_error(
                    vm,
                    "getOwnPropertyDescriptor trap reported a non-configurable descriptor for a property that does not exist on the target",
                ));
            }
            Some(td) => {
                if desc_field_bool(vm, td, cfg_si)? {
                    return Err(oxide_runtime_api::error::create_type_error(
                        vm,
                        "getOwnPropertyDescriptor trap reported a non-configurable descriptor for a configurable target property",
                    ));
                }
                if let Some(w) = own_field(vm, result_desc, writable_si)? {
                    if !oxide_runtime_api::to_boolean(w) && desc_field_bool(vm, td, writable_si)? {
                        return Err(oxide_runtime_api::error::create_type_error(
                            vm,
                            "getOwnPropertyDescriptor trap reported a non-writable descriptor for a writable target property",
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// 分配空描述符对象（proto = %Object.prototype%）。
fn alloc_desc_object<H: VmHost>(vm: &mut H) -> *mut JsObject {
    let desc_proto = vm.builtin_proto(ProtoKind::ObjectProto);
    vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(desc_proto)))
}

/// `Object.getOwnPropertyDescriptor(obj, key)`：返回自身属性的描述符对象；
/// 不存在返回 undefined。
pub fn object_get_own_property_descriptor<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 3 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.getOwnPropertyDescriptor called on non-object",
        ));
    }
    let obj_val = match oxide_runtime_api::to_object(vm.reg(args[1]), vm) {
        Ok(v) => v,
        Err(msg) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &msg.to_string())),
    };
    let obj_ptr = obj_val.as_js_object_ptr();
    // 键转换异常原值传播（ToPropertyKey 步先于 GetOwnProperty）：Reflect 委托面
    // 与 Object 同核，须按规范传播。
    let key = match vm.to_property_key_si(vm.reg(args[2])) {
        Ok(si) => si,
        Err(e) => {
            let exc = vm
                .take_uncaught_value()
                .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
            return NativeResult::Err(exc);
        }
    };
    let obj = unsafe { &*obj_ptr };
    match own_descriptor_of(vm, obj, key) {
        Ok(Some(desc)) => NativeResult::Ok(desc),
        Ok(None) => NativeResult::Ok(JsValue::undefined()),
        Err(exc) => NativeResult::Err(exc),
    }
}

/// `Object.getOwnPropertyDescriptors(obj)`：返回全部自身属性描述符集合对象
/// （键 = 自身属性名，值 = 对应描述符对象）。
///
/// # 步骤
/// 1. ToObject 装箱接收者（null/undefined 抛 TypeError）
/// 2. 按规范三段序枚举自身键（walk_own_keys + walk_own_symbol_keys）；
///    String 盒装箱后自身键为物化的字符下标 + length，走同一路径
/// 3. 逐键取描述符（缺失键跳过），以数据属性定义到结果对象
///
/// # 边界与前提
/// - 结果对象 proto = %Object.prototype%，各键属性恒 writable/enumerable/
///   configurable 全真（fresh 普通对象的 CreateDataPropertyOrThrow 形态）
/// - 描述符取值与 gOPD 同核；模块命名空间未初始化导出抛 ReferenceError 原值
///
/// # 副作用
/// - 分配结果对象与每个描述符对象
pub fn object_get_own_property_descriptors<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let obj_ptr = match require_obj_arg(vm, args, "getOwnPropertyDescriptors") {
        Ok(ptr) => ptr,
        Err(err) => return NativeResult::Err(err),
    };

    let obj = unsafe { &*obj_ptr };
    // [[OwnPropertyKeys]] 触发（deferred namespace 先求值，cyclic 抛错）。
    if let Err(exc) = ensure_deferred_own_keys(vm, obj) {
        return NativeResult::Err(exc);
    }

    // 三段自身键序：字符串/整数键（整键升序在前）后接 Symbol 键插入序；
    // 代理经 ownKeys trap 路由（缺失落穿 target）。
    let (keys, _storage) = match own_keys_proxy_aware(vm, obj) {
        Ok(k) => k,
        Err(exc) => return NativeResult::Err(exc),
    };

    // 结果对象：proto = %Object.prototype%。
    let desc_proto = vm.builtin_proto(ProtoKind::ObjectProto);
    let result = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(desc_proto)));
    let result_val = JsValue::from_js_object(result);

    for (si, _pos) in keys {
        // 描述符核：缺失键跳过；未初始化导出原值传播。
        let desc = match own_descriptor_of(vm, obj, si) {
            Ok(Some(desc)) => desc,
            Ok(None) => continue,
            Err(exc) => return NativeResult::Err(exc),
        };
        // CreateDataPropertyOrThrow：结果对象为 fresh 普通对象，属性恒全真。
        if let Err(err) = vm.define_data_property(unsafe { &mut *result }, si, desc, PropAttributes::DEFAULT_DATA) {
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &err.to_string()));
        }
    }
    NativeResult::Ok(result_val)
}

/// 代理链的终极 target（沿 ProxyState 递归，非代理对象原样返回）。
pub(crate) fn ultimate_target(obj: &JsObject) -> &JsObject {
    let mut cur = obj;
    while cur.is_proxy_obj() {
        let target = crate::proxy::proxy_state_ref(cur).expect("状态盒").target;
        // SAFETY: target 由构造器校验为非空对象指针。
        cur = unsafe { &*target.as_js_object_ptr() };
    }
    cur
}

/// 按 ToPropertyDescriptor 语义取描述符字段：沿原型链判存在性，存在时经
/// ordinary_get 取值（触发 accessor getter，receiver 为描述符对象本身）。
/// 用户代码（accessor getter）抛出的异常原值传播。
fn own_field<H: VmHost>(vm: &mut H, desc: JsValue, prop_si: u32) -> Result<Option<JsValue>, JsValue> {
    // ordinary_get 对缺失属性返回 undefined，无法区分"不存在"与"值为
    // undefined"，故先用 resolve_property 沿原型链判 HasProperty。
    let obj = unsafe { &*desc.as_js_object_ptr() };
    let Some(_) = vm.resolve_property(obj, prop_si) else {
        return Ok(None);
    };
    match vm.ordinary_get(obj, prop_si, desc) {
        Ok(v) => Ok(Some(v)),
        Err(msg) => Err(oxide_runtime_api::from_engine_error(vm, &msg.to_string())),
    }
}

fn is_callable(value: JsValue) -> bool {
    value.is_object() && unsafe { &*value.as_js_object_ptr() }.is_function()
}

fn push_desc_prop(obj: &mut JsObject, shape_forge: &ShapeForge, prop_si: u32, val: JsValue) {
    let shape_id = shape_forge.make_shape(obj.shape_id(), prop_si);
    obj.set_shape_id(shape_id);
    obj.push_prop(val);
}

/// deferred namespace [[OwnPropertyKeys]] 触发（无键）：失败时 uncaught 侧通道
/// 已还原为原错误值，原值重抛保身份（cyclic 无原值时按文本重建）。
fn ensure_deferred_own_keys<H: VmHost>(vm: &mut H, obj: &JsObject) -> Result<(), JsValue> {
    match vm.ensure_deferred_ns_evaluation(obj, None) {
        Ok(()) => Ok(()),
        Err(msg) => {
            let exc = vm
                .take_uncaught_value()
                .unwrap_or_else(|| oxide_runtime_api::error::create_from_text(vm, &msg.to_string()));
            Err(exc)
        }
    }
}

/// 校验并取出 Object 类方法的目标对象：`args[0]` 为接收者，`args[1]` 为待转换值，
/// 缺参或值经 ToObject 失败（null/undefined）时抛 TypeError。
fn require_obj_arg<H: VmHost>(vm: &mut H, args: &[u8], fn_name: &str) -> Result<*mut JsObject, JsValue> {
    if args.len() < 2 {
        return Err(oxide_runtime_api::error::create_type_error(
            vm,
            &format!("Object.{fn_name} called on non-object"),
        ));
    }
    let val = vm.reg(args[1]);
    // ToObject：原始值装箱后返回其对象指针；null/undefined 抛 TypeError。
    let obj_val = match oxide_runtime_api::to_object(val, vm) {
        Ok(v) => v,
        Err(msg) => return Err(oxide_runtime_api::error::create_type_error(vm, &msg.to_string())),
    };
    Ok(obj_val.as_js_object_ptr())
}

use oxide_runtime_api::native_try;

/// 把指定存储下标的 own 属性 meta 改写为冻结形态：数据属性 writable=false +
/// configurable=false，访问器属性 configurable=false（writable 不适用），
/// enumerable 保留原值。
fn freeze_own_prop_meta(obj: &mut JsObject, store: u32) {
    let meta = obj
        .prop_meta_at(store)
        .unwrap_or_else(|| PropMetaEntry::data(PropAttributes::DEFAULT_DATA));
    let attrs = PropAttributes::new(false, meta.attributes.enumerable(), false);
    if meta.is_accessor {
        obj.set_accessor_meta(store, meta.get, meta.set, attrs);
    } else {
        obj.set_data_meta(store, attrs);
    }
}

/// 把指定存储下标的 own 属性 meta 改写为密封形态：configurable=false，
/// writable/enumerable 与访问器形态保留原值。
fn seal_own_prop_meta(obj: &mut JsObject, store: u32) {
    let meta = obj
        .prop_meta_at(store)
        .unwrap_or_else(|| PropMetaEntry::data(PropAttributes::DEFAULT_DATA));
    let attrs = PropAttributes::new(meta.attributes.writable(), meta.attributes.enumerable(), false);
    if meta.is_accessor {
        obj.set_accessor_meta(store, meta.get, meta.set, attrs);
    } else {
        obj.set_data_meta(store, attrs);
    }
}

/// 代理 [[PreventExtensions]]（规范 ProxyPreventExtensions）：preventExtensions
/// trap 以（target）调用，结果经 ToBoolean 投影；trap 报 true 而 target 可扩展
/// 时抛 TypeError（报 false 无论 target 状态均原样返回）；trap 缺失落穿
/// target 的 [[PreventExtensions]]（target 自身为代理时递归再路由，普通对象
/// 置不可扩展标志）。
pub fn proxy_prevent_extensions<H: VmHost>(vm: &mut H, obj: &JsObject) -> Result<bool, JsValue> {
    let target = crate::proxy::proxy_state_ref(obj).expect("状态盒").target;
    // SAFETY: target 由构造器校验为非空对象指针。
    let target_obj = unsafe { &*target.as_js_object_ptr() };
    let trap_result = match vm.proxy_call_trap(obj, vm.perm_intern("preventExtensions"), &[target]) {
        Ok(r) => r,
        Err(msg) => return Err(own_keys_trap_exc(vm, msg)),
    };
    let Some(r) = trap_result else {
        // 落穿 target 的 [[PreventExtensions]]：target 自身为代理时递归再路由
        // （其 trap 与落穿语义对 target 生效）；普通对象置不可扩展标志。
        if target_obj.is_proxy_obj() {
            return proxy_prevent_extensions(vm, target_obj);
        }
        // SAFETY: target 由构造器校验为非空对象指针。
        unsafe { &mut *target.as_js_object_ptr() }.set_extensible(false);
        return Ok(true);
    };
    let result = oxide_runtime_api::to_boolean(r);
    if result {
        let target_extensible = proxy_is_extensible(vm, target_obj)
            .map_err(|e| oxide_runtime_api::error::create_from_text(vm, &e.to_string()))?;
        if target_extensible {
            return Err(oxide_runtime_api::error::create_type_error(
                vm,
                "Proxy preventExtensions trap returned true for an extensible target",
            ));
        }
    }
    Ok(result)
}

/// 代理完整性级别（规范 SetIntegrityLevel）：[[PreventExtensions]]（代理感知，
/// 报 false 时按规范抛 TypeError）后 [[OwnPropertyKeys]]（代理感知），逐键
/// DefinePropertyOrThrow（经 defineProperty trap 路由，trap 缺失落穿 target）。
/// seal 仅置 configurable: false；freeze 对数据属性额外置 writable: false
/// （规范步 7b 先读 currentDesc 区分数据/访问器，访问器不写 writable 字段）。
fn proxy_set_integrity_level<H: VmHost>(vm: &mut H, obj_ptr: *mut JsObject, frozen: bool) -> Result<(), JsValue> {
    // SAFETY: obj_ptr 为存活对象指针。
    let obj = unsafe { &*obj_ptr };
    // SetIntegrityLevel 步 3：[[PreventExtensions]] 报 false 时完整性级别
    // 返回 false，Object.freeze/seal 按规范抛 TypeError。
    if !proxy_prevent_extensions(vm, obj)? {
        return Err(oxide_runtime_api::error::create_type_error(
            vm,
            "SetIntegrityLevel: [[PreventExtensions]] returned false",
        ));
    }
    let (keys, _storage) = own_keys_proxy_aware(vm, obj)?;
    let cfg_si = vm.perm_intern("configurable");
    let writable_si = vm.perm_intern("writable");
    let get_si = vm.perm_intern("get");
    let set_si = vm.perm_intern("set");
    for (si, _pos) in keys {
        // freeze 先读 currentDesc 区分数据与访问器（规范步 7b）；seal 的 desc
        // 恒为 {Configurable: false}，无需读描述符。
        let is_accessor = if frozen {
            match own_descriptor_of(vm, obj, si)? {
                Some(desc) => own_field(vm, desc, get_si)?.is_some() || own_field(vm, desc, set_si)?.is_some(),
                None => false,
            }
        } else {
            false
        };
        let desc = alloc_desc_object(vm);
        let sh_ptr = vm.shape_forge_ptr() as *const ShapeForge;
        // SAFETY: desc 为本函数刚分配的 epoch 对象；sh 为 kernel 永久引用。
        let d: &mut JsObject = unsafe { &mut *desc };
        let sh = unsafe { &*sh_ptr };
        push_desc_prop(d, sh, cfg_si, JsValue::bool(false));
        if frozen && !is_accessor {
            push_desc_prop(d, sh, writable_si, JsValue::bool(false));
        }
        match define_from_descriptor(vm, obj_ptr, si, JsValue::from_js_object(desc)) {
            Ok(()) => {}
            Err(DefineDescFailure::User(exc)) => return Err(exc),
            Err(DefineDescFailure::Engine(msg)) => {
                // 定义期用户代码（Proxy trap）抛出的原始异常值原值重抛。
                if let Some(exc) = vm.take_uncaught_value() {
                    return Err(exc);
                }
                return Err(oxide_runtime_api::error::create_define_failure(vm, &msg));
            }
        }
    }
    Ok(())
}

/// `Object.freeze(obj)`：冻结对象（不可扩展 + 全部属性不可配置/不可写），返回原对象。
///
/// 代理按规范 SetIntegrityLevel 走通用完整性路径（preventExtensions + ownKeys +
///   defineProperty 均代理感知），不经 freeze trap（freeze trap 仅 Reflect 通道使用）。
///
/// # 副作用
/// - 逐属性写 meta 使 `has_prop_meta()` 恒 true，IC 直写路径自动失效，后续
///   写/define 一律回落 ordinary_set / define 检查（writable/configurable 判定）
/// - TA 元素键无 meta 槽，循环跳键（元素零修改）
pub fn object_freeze<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.freeze called on non-object",
        ));
    }
    let val = vm.reg(args[1]);
    if !val.is_object() || val.as_js_object_ptr().is_null() {
        return NativeResult::Ok(val);
    }
    let obj_ptr = val.as_js_object_ptr();
    if unsafe { &*obj_ptr }.is_proxy_obj() {
        return match proxy_set_integrity_level(vm, obj_ptr, true) {
            Ok(()) => NativeResult::Ok(val),
            Err(exc) => NativeResult::Err(exc),
        };
    }
    // [[OwnPropertyKeys]] 触发（deferred namespace 先求值，cyclic 抛错）。
    if let Err(exc) = ensure_deferred_own_keys(vm, unsafe { &*obj_ptr }) {
        return NativeResult::Err(exc);
    }
    {
        let obj = unsafe { &*obj_ptr };
        // 模块命名空间导出保持 writable:true，冻结须失败（规范 SetIntegrityLevel）。
        // 无字符串导出的空命名空间没有可写属性，允许冻结成功。
        if obj.is_module_namespace() && !walk_own_keys(vm, obj).is_empty() {
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(
                vm,
                "Cannot freeze module namespace",
            ));
        }
    }
    {
        let obj = unsafe { &mut *obj_ptr };
        // 可缩放缓冲的 TypedArray 冻结抛 TypeError（判据：缓冲 max_byte_length）。
        if obj.is_typed_array_obj()
            && (oxide_runtime_api::ta_view::ta_vtable().buffer_is_resizable)(vm as *mut H as *mut (), obj)
        {
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(
                vm,
                "Cannot freeze typed array backed by resizable buffer",
            ));
        }
        // 命名属性：walk_own_keys 返回绝对存储索引（数组含元素区偏移）；Symbol 键
        // 不在字符串枚举内，须另行补入（规范 [[OwnPropertyKeys]] 含 Symbol 键）。
        let mut keys = walk_own_keys(vm, obj);
        keys.extend(walk_own_symbol_keys(vm, obj));
        for (si, pos) in keys {
            // TA 元素键无 meta 槽（元素住 buffer）：完整性处理不触元素，跳键免
            // set_meta_at 越界扩属性表。
            if obj.is_typed_array_obj() && is_int_key(si) {
                continue;
            }
            freeze_own_prop_meta(obj, pos);
        }
        // 数组元素区独立于 shape 链（hole 非 own 属性，跳过）。
        if obj.is_array() {
            for i in 0..obj.array_prop_count {
                if obj.prop_meta_at(i).is_some_and(|m| m.is_hole()) {
                    continue;
                }
                freeze_own_prop_meta(obj, i);
            }
        }
        obj.set_frozen(true);
        obj.set_extensible(false);
        // 冻结只改属性 meta 与可扩展/冻结位，不推进世代；借池脏检查按世代判污染，
        // 不 bump 则冻结状态跨测试残留（保留原型/内建 wrapper 永久冻结）。
        obj.bump_generation();
    }
    NativeResult::Ok(val)
}

/// `Object.seal(obj)`：密封对象（不可扩展 + 全部属性不可配置），返回原对象。
///
/// 代理按规范 SetIntegrityLevel 走通用完整性路径（preventExtensions + ownKeys +
///   defineProperty 均代理感知），不经 seal trap（seal trap 仅 Reflect 通道使用）。
///
/// # 副作用
/// - 逐属性写 meta 使 `has_prop_meta()` 恒 true，IC 直写路径自动失效，后续
///   define 回落 non-configurable 检查（已有属性写仍可正常进行）
/// - TA 元素键无 meta 槽，循环跳键（元素零修改）
pub fn object_seal<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "Object.seal called on non-object"));
    }
    let val = vm.reg(args[1]);
    if !val.is_object() || val.as_js_object_ptr().is_null() {
        return NativeResult::Ok(val);
    }
    let obj_ptr = val.as_js_object_ptr();
    if unsafe { &*obj_ptr }.is_proxy_obj() {
        return match proxy_set_integrity_level(vm, obj_ptr, false) {
            Ok(()) => NativeResult::Ok(val),
            Err(exc) => NativeResult::Err(exc),
        };
    }
    // [[OwnPropertyKeys]] 触发（deferred namespace 先求值，cyclic 抛错）。
    if let Err(exc) = ensure_deferred_own_keys(vm, unsafe { &*obj_ptr }) {
        return NativeResult::Err(exc);
    }
    {
        let obj = unsafe { &mut *obj_ptr };
        // Symbol 键补入（与 freeze 同口径，规范 [[OwnPropertyKeys]] 含 Symbol 键）。
        let mut keys = walk_own_keys(vm, obj);
        keys.extend(walk_own_symbol_keys(vm, obj));
        for (si, pos) in keys {
            // TA 元素键无 meta 槽（元素住 buffer）：完整性处理不触元素，跳键免
            // set_meta_at 越界扩属性表。
            if obj.is_typed_array_obj() && is_int_key(si) {
                continue;
            }
            seal_own_prop_meta(obj, pos);
        }
        if obj.is_array() {
            for i in 0..obj.array_prop_count {
                if obj.prop_meta_at(i).is_some_and(|m| m.is_hole()) {
                    continue;
                }
                seal_own_prop_meta(obj, i);
            }
        }
        obj.set_sealed(true);
        obj.set_extensible(false);
        // 密封同冻结：只改属性 meta 与可扩展位，不 bump 世代则借池脏检查漏判。
        obj.bump_generation();
    }
    NativeResult::Ok(val)
}

/// `Object.preventExtensions(obj)`：禁止添加新属性，返回原对象。
///
/// # 边界与前提
/// - 代理经 preventExtensions trap 路由（缺失落穿 target）；`[[PreventExtensions]]`
///   报 false 时按规范抛 TypeError。
pub fn object_prevent_extensions<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.preventExtensions called on non-object",
        ));
    }
    let val = vm.reg(args[1]);
    if !val.is_object() || val.as_js_object_ptr().is_null() {
        return NativeResult::Ok(val);
    }
    let obj_ptr = val.as_js_object_ptr();
    match vm.prevent_extensions(unsafe { &mut *obj_ptr }) {
        Ok(true) => NativeResult::Ok(val),
        // [[PreventExtensions]] 报 false：规范 20.1.2.20 步 3 抛 TypeError。
        Ok(false) => NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.preventExtensions: [[PreventExtensions]] returned false",
        )),
        // 代理 trap 异常原值传播（ReturnIfAbrupt）。
        Err(err) => NativeResult::Err(oxide_runtime_api::from_engine_error(vm, &err.to_string())),
    }
}

/// `Object.isFrozen(obj)`：对象是否冻结（检查 extensible 及全部属性 writable/configurable）。
pub fn object_is_frozen<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.isFrozen called on non-object",
        ));
    }
    let val = vm.reg(args[1]);
    if !val.is_object() {
        return NativeResult::Ok(JsValue::bool(true));
    }
    let obj_ptr = val.as_js_object_ptr();
    if obj_ptr.is_null() {
        return NativeResult::Ok(JsValue::bool(true));
    }
    let obj = unsafe { &*obj_ptr };
    // [[OwnPropertyKeys]] 触发（deferred namespace 先求值，cyclic 抛错）。
    if let Err(exc) = ensure_deferred_own_keys(vm, obj) {
        return NativeResult::Err(exc);
    }
    if obj.is_frozen() {
        return NativeResult::Ok(JsValue::bool(true));
    }
    if obj.is_extensible() {
        return NativeResult::Ok(JsValue::bool(false));
    }
    let keys = walk_own_keys(vm, obj);
    for (_si, offset) in keys {
        if let Some(meta) = obj.prop_meta_at(offset) {
            if meta.attributes.configurable() {
                return NativeResult::Ok(JsValue::bool(false));
            }
            if !meta.is_accessor && meta.attributes.writable() {
                return NativeResult::Ok(JsValue::bool(false));
            }
        } else {
            return NativeResult::Ok(JsValue::bool(false));
        }
    }
    NativeResult::Ok(JsValue::bool(true))
}

/// `Object.isSealed(obj)`：对象是否密封（检查 extensible 及全部属性 configurable）。
pub fn object_is_sealed<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.isSealed called on non-object",
        ));
    }
    let val = vm.reg(args[1]);
    if !val.is_object() {
        return NativeResult::Ok(JsValue::bool(true));
    }
    let obj_ptr = val.as_js_object_ptr();
    if obj_ptr.is_null() {
        return NativeResult::Ok(JsValue::bool(true));
    }
    let obj = unsafe { &*obj_ptr };
    // [[OwnPropertyKeys]] 触发（deferred namespace 先求值，cyclic 抛错）。
    if let Err(exc) = ensure_deferred_own_keys(vm, obj) {
        return NativeResult::Err(exc);
    }
    if obj.is_sealed() {
        return NativeResult::Ok(JsValue::bool(true));
    }
    if obj.is_extensible() {
        return NativeResult::Ok(JsValue::bool(false));
    }
    let keys = walk_own_keys(vm, obj);
    for (si, offset) in keys {
        // 同款跳键：元素键描述符 configurable:true，PE/sealed 的 TA 判 sealed
        // （V8 同口径）。
        if obj.is_typed_array_obj() && is_int_key(si) {
            continue;
        }
        if let Some(meta) = obj.prop_meta_at(offset) {
            if meta.attributes.configurable() {
                return NativeResult::Ok(JsValue::bool(false));
            }
        } else {
            return NativeResult::Ok(JsValue::bool(false));
        }
    }
    NativeResult::Ok(JsValue::bool(true))
}

/// `Object.isExtensible(obj)`：对象是否可扩展。
///
/// # 边界与前提
/// - 代理经 isExtensible trap 路由（缺失落穿 target，报告与 target 状态
///   不一致抛 TypeError）；普通对象读自身标志。
pub fn object_is_extensible<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.isExtensible called on non-object",
        ));
    }
    let val = vm.reg(args[1]);
    if !val.is_object() {
        return NativeResult::Ok(JsValue::bool(false));
    }
    let obj_ptr = val.as_js_object_ptr();
    if obj_ptr.is_null() {
        return NativeResult::Ok(JsValue::bool(false));
    }
    match vm.is_extensible(unsafe { &*obj_ptr }) {
        Ok(extensible) => NativeResult::Ok(JsValue::bool(extensible)),
        // 代理 trap 异常原值传播（ReturnIfAbrupt）。
        Err(err) => NativeResult::Err(oxide_runtime_api::from_engine_error(vm, &err.to_string())),
    }
}

/// `Object.getOwnPropertyNames(obj)`：返回全部自身属性名（含不可枚举）。
pub fn object_get_own_property_names<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let obj_ptr = native_try!(require_obj_arg(vm, args, "getOwnPropertyNames"));

    let obj = unsafe { &*obj_ptr };
    // [[OwnPropertyKeys]] 触发（deferred namespace 先求值，cyclic 抛错）。
    if let Err(exc) = ensure_deferred_own_keys(vm, obj) {
        return NativeResult::Err(exc);
    }
    // 代理经 ownKeys trap 路由（缺失落穿 target）；本入口只读键名，不读存储。
    // getOwnPropertyNames 只取字符串键（规范过滤 Symbol 键），Symbol 键归
    // getOwnPropertySymbols，须在此过滤。
    let (keys, _storage) = match own_keys_proxy_aware(vm, obj) {
        Ok(k) => k,
        Err(exc) => return NativeResult::Err(exc),
    };
    let keys = keys.into_iter().filter(|(si, _)| !is_symbol_key(*si)).collect::<Vec<_>>();
    let n = keys.len();
    let array_proto = vm.builtin_proto(ProtoKind::ArrayProto);
    let arr = vm.alloc_object(JsObject::new_array(EMPTY_SHAPE_ID, JsValue::from_js_object(array_proto), n));
    for (i, (si, _)) in keys.iter().enumerate() {
        let key_val = key_si_to_js_value(vm, *si);
        unsafe {
            (*arr).set_prop_at(i, key_val);
        }
    }
    unsafe {
        (*arr).set_prop_count(n);
    }
    NativeResult::Ok(JsValue::from_js_object(arr))
}

/// `Object.defineProperties(obj, descriptors)`：批量按描述符定义属性，返回目标对象。
pub fn object_define_properties<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 3 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.defineProperties: expected at least 2 arguments",
        ));
    }
    // target 非对象直接抛 TypeError（不做 ToObject 装箱）。
    let target_val = vm.reg(args[1]);
    if !target_val.is_object() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.defineProperties called on non-object",
        ));
    }
    let target_ptr = target_val.as_js_object_ptr();
    match define_all_from_properties(vm, target_ptr, vm.reg(args[2])) {
        Ok(()) => {}
        // 与单属性入口一致：描述符字段读取期用户异常原值重抛。
        Err(DefineDescFailure::User(exc)) => return NativeResult::Err(exc),
        Err(DefineDescFailure::Engine(msg)) => {
            // 强转期用户异常原值重抛，非法 length 以 RangeError kind 穿透，
            // 其余 define 失败投影为 TypeError。
            if let Some(exc) = vm.take_pending_length_exception() {
                return NativeResult::Err(exc);
            }
            // 定义期用户代码（Proxy trap）抛出的原始异常值原值重抛。
            if let Some(exc) = vm.take_uncaught_value() {
                return NativeResult::Err(exc);
            }
            return NativeResult::Err(oxide_runtime_api::error::create_define_failure(vm, &msg));
        }
    }
    NativeResult::Ok(target_val)
}

/// IteratorClose（fromEntries 专用）：迭代异常退出时调用迭代器的 `return()`
/// （存在且可调用才调），其自身错误忽略，保留在途异常。
fn from_entries_close_iterator<H: VmHost>(vm: &mut H, iterator: JsValue) {
    if !iterator.is_object() {
        return;
    }
    let iter_obj = unsafe { &*iterator.as_js_object_ptr() };
    let return_si = vm.perm_intern("return");
    if let Ok(ret) = vm.ordinary_get(iter_obj, return_si, iterator) {
        if ret.is_object() && unsafe { &*ret.as_js_object_ptr() }.is_function() {
            // return() 的抛错被忽略，其值不得外泄进槽覆盖在途异常。
            let saved_uncaught = vm.take_uncaught_value();
            let _ = vm.call_function_sync(ret, iterator, &[]);
            vm.restore_uncaught_value(saved_uncaught);
        }
    }
}

/// `Object.fromEntries(entries)`：按迭代器协议（AddEntriesFromIterable）由
/// `[key, value]` 对构建对象。数组同走迭代器；next 调用与结果校验路径的错误
/// 直接传播不关迭代器，entry 非对象与取键值/写属性路径的错误先 IteratorClose
/// 再重抛原值。
pub fn object_from_entries<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.fromEntries: expected 1 argument",
        ));
    }
    let entries = vm.reg(args[1]);
    // RequireObjectCoercible：null/undefined 抛 TypeError。
    if entries.is_null() || entries.is_undefined() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.fromEntries requires an object argument",
        ));
    }
    let entries_obj = match oxide_runtime_api::to_object(entries, vm) {
        Ok(v) => v,
        Err(msg) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &msg.to_string())),
    };
    let entries_ptr = entries_obj.as_js_object_ptr();
    if entries_ptr.is_null() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.fromEntries: argument must be iterable",
        ));
    }
    // 取 @@iterator 方法（同步）并调用，结果须为对象。
    let sym_iter_si = encode_symbol_key(vm.realm_id(), 0);
    let iter_method = match unsafe { vm.ordinary_get(&*entries_ptr, sym_iter_si, entries_obj) } {
        Ok(m) => m,
        Err(e) => return NativeResult::Err(oxide_runtime_api::engine_error(vm, &e.to_string())),
    };
    if !is_callable(iter_method) {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.fromEntries: argument is not iterable",
        ));
    }
    let iterator = match vm.call_function_sync(iter_method, entries_obj, &[]) {
        Ok(v) => v,
        Err(e) => {
            let exc = vm
                .take_uncaught_value()
                .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
            return NativeResult::Err(exc);
        }
    };
    if !iterator.is_object() || iterator.as_js_object_ptr().is_null() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.fromEntries: iterator is not an object",
        ));
    }
    let proto_ptr = vm.builtin_proto(ProtoKind::ObjectProto);
    let obj = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(proto_ptr)));
    let target_val = JsValue::from_js_object(obj);
    let next_si = vm.perm_intern("next");
    let done_si = vm.perm_intern("done");
    let value_si = vm.perm_intern("value");
    // entry 的 "0"/"1" 用整数键读：数组元素区、字符串盒物化字符索引与用户
    // 数字下标属性统一按整数键定位（字符串 interner 的 "0" 键定位不到）。
    let zero_si = make_int_key(0);
    let one_si = make_int_key(1);
    loop {
        // IteratorStepValue：读 next、调用、结果对象校验、读 done；这些路径的
        // 错误直接传播，不关迭代器。
        let iter_obj = unsafe { &*iterator.as_js_object_ptr() };
        let next_fn = match vm.ordinary_get(iter_obj, next_si, iterator) {
            Ok(f) => f,
            Err(e) => return NativeResult::Err(oxide_runtime_api::engine_error(vm, &e.to_string())),
        };
        let next_result = match vm.call_function_sync(next_fn, iterator, &[]) {
            Ok(v) => v,
            Err(e) => {
                let exc = vm
                    .take_uncaught_value()
                    .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
                return NativeResult::Err(exc);
            }
        };
        if !next_result.is_object() || next_result.as_js_object_ptr().is_null() {
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(
                vm,
                "Object.fromEntries: iterator next() returned non-object",
            ));
        }
        let nr = unsafe { &*next_result.as_js_object_ptr() };
        let done = match vm.ordinary_get(nr, done_si, next_result) {
            Ok(v) => oxide_runtime_api::to_boolean(v),
            Err(e) => return NativeResult::Err(oxide_runtime_api::engine_error(vm, &e.to_string())),
        };
        if done {
            break;
        }
        let entry = match vm.ordinary_get(nr, value_si, next_result) {
            Ok(v) => v,
            Err(e) => return NativeResult::Err(oxide_runtime_api::engine_error(vm, &e.to_string())),
        };
        // entry 非对象：先关迭代器再抛 TypeError。
        if !entry.is_object() || entry.as_js_object_ptr().is_null() {
            from_entries_close_iterator(vm, iterator);
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(
                vm,
                "Object.fromEntries: entry is not an object",
            ));
        }
        let entry_obj = unsafe { &*entry.as_js_object_ptr() };
        // 取 "0"/"1"、ToPropertyKey、写属性：这些路径的错误先关迭代器再重抛原值。
        let key_val = match vm.ordinary_get(entry_obj, zero_si, entry) {
            Ok(v) => v,
            Err(e) => {
                let exc = vm
                    .take_uncaught_value()
                    .unwrap_or_else(|| oxide_runtime_api::engine_error(vm, &e.to_string()));
                from_entries_close_iterator(vm, iterator);
                return NativeResult::Err(exc);
            }
        };
        let value_val = match vm.ordinary_get(entry_obj, one_si, entry) {
            Ok(v) => v,
            Err(e) => {
                let exc = vm
                    .take_uncaught_value()
                    .unwrap_or_else(|| oxide_runtime_api::engine_error(vm, &e.to_string()));
                from_entries_close_iterator(vm, iterator);
                return NativeResult::Err(exc);
            }
        };
        // ToPropertyKey 语义建键：int/规范数字串/symbol 统一映射，避免数字键分裂。
        let si = match vm.to_property_key_si(key_val) {
            Ok(si) => si,
            Err(e) => {
                let exc = vm
                    .take_uncaught_value()
                    .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
                from_entries_close_iterator(vm, iterator);
                return NativeResult::Err(exc);
            }
        };
        // 写入失败按 builtin 边界传播（目标为 fresh 对象实际不可达，不得静默吞）。
        if let Err(err) = vm.ordinary_set(unsafe { &mut *obj }, si, value_val, target_val, true) {
            let exc = oxide_runtime_api::from_engine_error(vm, &err.to_string());
            from_entries_close_iterator(vm, iterator);
            return NativeResult::Err(exc);
        }
    }
    NativeResult::Ok(target_val)
}

/// `Object.getPrototypeOf(obj)`：返回对象的 prototype。
pub fn object_get_prototype_of<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let obj_ptr = native_try!(require_obj_arg(vm, args, "getPrototypeOf"));
    match vm.get_prototype_of(unsafe { &*obj_ptr }) {
        Ok(proto) => NativeResult::Ok(proto),
        // 代理 trap 异常原值传播（ReturnIfAbrupt）。
        Err(err) => NativeResult::Err(oxide_runtime_api::from_engine_error(vm, &err.to_string())),
    }
}

/// `Object.setPrototypeOf(obj, proto)`：设置对象的 prototype，返回原值。
///
/// # 边界与前提
/// - `obj` 为 null/undefined 抛 TypeError（RequireObjectCoercible）；原始值原样返回，
///   不装箱。
/// - `proto` 既非对象也非 null 时抛 TypeError。
/// - 目标不可设置（原型环，或不可扩展且新旧原型不同）时抛 TypeError；与 Reflect
///   版按布尔返回的语义不同。
///
/// # 副作用
/// - 目标为对象且设置成功时改写其 proto 槽并递增 generation；新旧原型相同
///   （SameValue）时按规范直接成功。
pub fn object_set_prototype_of<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let target_val = args.get(1).map(|reg| vm.reg(*reg)).unwrap_or_else(JsValue::undefined);
    if target_val.is_null() || target_val.is_undefined() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.setPrototypeOf called on null or undefined",
        ));
    }
    let proto = args.get(2).map(|reg| vm.reg(*reg)).unwrap_or_else(JsValue::undefined);
    if !proto.is_object() && !proto.is_null() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.setPrototypeOf: prototype must be an object or null",
        ));
    }
    if !target_val.is_object() {
        return NativeResult::Ok(target_val);
    }
    let target_ptr = target_val.as_js_object_ptr();
    // OrdinarySetPrototypeOf 步 2-4 语义在 trait 方法内承载：新旧 SameValue
    // 直接成功，不可扩展且新旧不同或成环返回 false（此处按规范抛 TypeError）。
    match vm.set_prototype_of(unsafe { &mut *target_ptr }, proto) {
        Ok(true) => NativeResult::Ok(target_val),
        Ok(false) => NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.setPrototypeOf: cannot set prototype of non-extensible object",
        )),
        // 代理 trap 异常原值传播（ReturnIfAbrupt）。
        Err(err) => NativeResult::Err(oxide_runtime_api::from_engine_error(vm, &err.to_string())),
    }
}

/// `Object.prototype.__proto__` getter：返回接收者经 ToObject 后的原型。
///
/// # 边界与前提
/// - 接收者 null/undefined 抛 TypeError（ToObject）。
/// - 代理接收者走 getPrototypeOf trap，trap 异常原值传播。
pub fn object_proto_dunder_proto_get<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = args.first().map(|reg| vm.reg(*reg)).unwrap_or_else(JsValue::undefined);
    let obj_val = match oxide_runtime_api::to_object(this_val, vm) {
        Ok(v) => v,
        Err(err) => {
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &err.to_string()));
        }
    };
    let obj_ptr = obj_val.as_js_object_ptr();
    match vm.get_prototype_of(unsafe { &*obj_ptr }) {
        Ok(proto) => NativeResult::Ok(proto),
        // 代理 trap 异常原值传播（ReturnIfAbrupt）。
        Err(err) => NativeResult::Err(oxide_runtime_api::from_engine_error(vm, &err.to_string())),
    }
}

/// `Object.prototype.__proto__` setter：设置接收者原型，恒返回 undefined。
///
/// # 边界与前提
/// - 接收者 null/undefined 抛 TypeError（ToObject）。
/// - 值既非对象也非 null 时静默忽略（不改原型）。
/// - 不可扩展且新旧不同、或成环时抛 TypeError；代理走 setPrototypeOf trap。
pub fn object_proto_dunder_proto_set<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = args.first().map(|reg| vm.reg(*reg)).unwrap_or_else(JsValue::undefined);
    let obj_val = match oxide_runtime_api::to_object(this_val, vm) {
        Ok(v) => v,
        Err(err) => {
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &err.to_string()));
        }
    };
    let proto = args.get(1).map(|reg| vm.reg(*reg)).unwrap_or_else(JsValue::undefined);
    if !proto.is_object() && !proto.is_null() {
        return NativeResult::Ok(JsValue::undefined());
    }
    let obj_ptr = obj_val.as_js_object_ptr();
    match vm.set_prototype_of(unsafe { &mut *obj_ptr }, proto) {
        Ok(true) => NativeResult::Ok(JsValue::undefined()),
        Ok(false) => NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.prototype.__proto__ setter: cannot set prototype of non-extensible object",
        )),
        // 代理 trap 异常原值传播（ReturnIfAbrupt）。
        Err(err) => NativeResult::Err(oxide_runtime_api::from_engine_error(vm, &err.to_string())),
    }
}

/// `Object.hasOwn(obj, key)`：对象是否有指定自身属性。
///
/// # 边界与前提
/// - TypedArray 界内整数键经统一数值键门预支恒 true，不查形状槽。
pub fn object_has_own<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 3 {
        return NativeResult::Ok(JsValue::bool(false));
    }
    let obj_ptr = native_try!(require_obj_arg(vm, args, "hasOwn"));
    let key_si = vm.property_key_si(vm.reg(args[2]));
    let obj = unsafe { &*obj_ptr };
    // 统一数值键门（exotic [[HasOwnProperty]]）：界内整数键恒存在；数字无效
    // 与非数字串键落下方槽位判定。
    if obj.is_typed_array_obj()
        && matches!(
            (oxide_runtime_api::ta_view::ta_vtable().index_gate)(vm as *mut H as *mut (), obj, key_si),
            oxide_runtime_api::ta_view::TaIndexGate::NumericValid(_)
        )
    {
        return NativeResult::Ok(JsValue::bool(true));
    }
    NativeResult::Ok(JsValue::bool(vm.get_own_property_slot(obj, key_si).is_some()))
}

/// `Object.prototype.valueOf`：返回 this 的对象形式（配合 OrdinaryToPrimitive 的兜底）。
///
/// # 步骤
/// 1. ToObject 装箱 this（null/undefined 抛 TypeError）。
///
/// # 副作用
/// 无；返回装箱后的对象值，OrdinaryToPrimitive 因结果非原始值而继续走 toString。
pub fn object_proto_value_of<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.is_empty() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.prototype.valueOf called on non-object",
        ));
    }
    let this_val = vm.reg(args[0]);
    let obj_val = match oxide_runtime_api::to_object(this_val, vm) {
        Ok(v) => v,
        Err(msg) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &msg.to_string())),
    };
    NativeResult::Ok(obj_val)
}

/// `Object.prototype.isPrototypeOf(arg)`：this 是否在 arg 的原型链上。
///
/// # 步骤
/// 1. arg 非对象 → false（this 的转换不做，与 V8 行为一致）。
/// 2. ToObject 装箱 this（null/undefined 抛 TypeError）。
/// 3. 沿 arg 原型链逐节点比较指针恒等，命中 true，链尽 false。
pub fn object_proto_is_prototype_of<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.is_empty() {
        return NativeResult::Ok(JsValue::bool(false));
    }
    let this_val = vm.reg(args[0]);
    let arg = vm.reg(if args.len() < 2 { 0 } else { args[1] });
    if !arg.is_object() {
        return NativeResult::Ok(JsValue::bool(false));
    }
    let obj_val = match oxide_runtime_api::to_object(this_val, vm) {
        Ok(v) => v,
        Err(msg) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &msg.to_string())),
    };
    let target = obj_val.as_js_object_ptr();
    let mut cur = arg.as_js_object_ptr();
    while !cur.is_null() {
        if cur == target {
            return NativeResult::Ok(JsValue::bool(true));
        }
        // SAFETY: cur 沿原型链遍历，链上每个节点都是合法 JsObject（proto 非对象时为空指针终止）。
        let o = unsafe { &*cur };
        cur = o.proto().as_js_object_ptr();
    }
    NativeResult::Ok(JsValue::bool(false))
}

/// `Object.prototype.toLocaleString`：调用 this 的 `toString` 并以字符串返回。
///
/// # 步骤
/// 1. ToObject 装箱 this（null/undefined 抛 TypeError）。
/// 2. 以原始 this 值作接收者读 `toString`：accessor getter 的 this 保持原始值
///    （装箱副本不外泄），getter 抛错透传原异常。
/// 3. `toString` 非 callable → TypeError；调用结果经 ToString 返回。
pub fn object_proto_to_locale_string<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.is_empty() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.prototype.toLocaleString called on non-object",
        ));
    }
    let this_val = vm.reg(args[0]);
    let obj_val = match oxide_runtime_api::to_object(this_val, vm) {
        Ok(v) => v,
        Err(msg) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &msg.to_string())),
    };
    let obj = unsafe { &*obj_val.as_js_object_ptr() };
    let si_to_string = vm.perm_intern("toString");
    let to_str = match vm.ordinary_get(obj, si_to_string, this_val) {
        Ok(v) => v,
        Err(e) => return NativeResult::Err(oxide_runtime_api::engine_error(vm, &e.to_string())),
    };
    if !is_callable(to_str) {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.prototype.toLocaleString: toString is not callable",
        ));
    }
    let result = match vm.call_function_sync(to_str, this_val, &[]) {
        Ok(v) => v,
        Err(e) => {
            let exc = vm
                .take_uncaught_value()
                .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
            return NativeResult::Err(exc);
        }
    };
    match oxide_runtime_api::to_string_value_full(result, vm) {
        Ok(s) => NativeResult::Ok(s),
        Err(e) => {
            let exc = vm
                .take_uncaught_value()
                .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
            NativeResult::Err(exc)
        }
    }
}

/// `Object.prototype.__defineSetter__(key, setter)`：把 key 定义为访问器属性，
/// setter 作 `[[Set]]`，描述符 `{ enumerable: true, configurable: true }`。
///
/// # 步骤
/// 1. ToObject 装箱 this（null/undefined 抛 TypeError）
/// 2. setter 非 callable → TypeError
/// 3. ToPropertyKey 求键（转换异常原样传播）
/// 4. DefinePropertyOrThrow（复用 `define_accessor_property` 的拒绝语义：
///    不可扩展对象 / 不可配置属性覆盖均抛 TypeError）
///
/// # 副作用
/// - 修改 this 的 shape 链与属性表；返回 undefined
pub fn object_proto_define_setter<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 3 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.prototype.__defineSetter__ requires 2 arguments",
        ));
    }
    let this_val = vm.reg(args[0]);
    let obj_val = match oxide_runtime_api::to_object(this_val, vm) {
        Ok(v) => v,
        Err(msg) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &msg.to_string())),
    };
    let setter = vm.reg(args[2]);
    if !is_callable(setter) {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.prototype.__defineSetter__: setter must be callable",
        ));
    }
    let key_si = match vm.to_property_key_si(vm.reg(args[1])) {
        Ok(si) => si,
        Err(e) => {
            let exc = vm
                .take_uncaught_value()
                .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
            return NativeResult::Err(exc);
        }
    };
    let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
    let attrs = PropAttributes::new(false, true, true);
    // DefinePropertyOrThrow 的 desc 无 [[Get]] 键：覆盖既有访问器时保留其 getter
    // （define_accessor_property 是全量替换，get 缺省须显式传现有值）。
    let existing_get = vm
        .get_own_property_slot(obj, key_si)
        .and_then(|pos| obj.prop_meta_at(pos))
        .filter(|m| m.is_accessor)
        .map(|m| m.get)
        .unwrap_or(JsValue::undefined());
    if let Err(e) = vm.define_accessor_property(obj, key_si, existing_get, setter, attrs) {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
    }
    NativeResult::Ok(JsValue::undefined())
}

/// 沿 own+proto 链查找指定键的访问器字段（getter 或 setter）：数据属性与
/// 缺侧（get/set 为 undefined）继续上爬，链尽返回 undefined。
///
/// # 步骤
/// 1. ToObject 装箱 this（null/undefined 抛 TypeError）
/// 2. ToPropertyKey 求键（转换异常原样传播）
/// 3. 逐节点 GetOwnProperty：命名空间未初始化导出抛 ReferenceError；
///    accessor 命中且目标侧非 undefined 即返回
fn lookup_accessor_field<H: VmHost>(vm: &mut H, args: &[u8], want_getter: bool) -> NativeResult {
    if args.len() < 2 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            if want_getter {
                "Object.prototype.__lookupGetter__ requires 1 argument"
            } else {
                "Object.prototype.__lookupSetter__ requires 1 argument"
            },
        ));
    }
    let this_val = vm.reg(args[0]);
    let obj_val = match oxide_runtime_api::to_object(this_val, vm) {
        Ok(v) => v,
        Err(msg) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &msg.to_string())),
    };
    let key_si = match vm.to_property_key_si(vm.reg(args[1])) {
        Ok(si) => si,
        Err(e) => {
            let exc = vm
                .take_uncaught_value()
                .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
            return NativeResult::Err(exc);
        }
    };
    let mut cur = obj_val.as_js_object_ptr();
    while !cur.is_null() {
        // SAFETY: cur 沿原型链遍历，链上每个节点都是合法 JsObject。
        let o = unsafe { &*cur };
        if let Some(pos) = vm.get_own_property_slot(o, key_si) {
            if let Err(msg) = namespace_export_get(o, key_si) {
                return NativeResult::Err(oxide_runtime_api::error::create_reference_error(vm, msg));
            }
            if let Some(meta) = o.prop_meta_at(pos) {
                if meta.is_accessor {
                    let field = if want_getter { meta.get } else { meta.set };
                    if !field.is_undefined() {
                        return NativeResult::Ok(field);
                    }
                }
            }
        }
        cur = o.proto().as_js_object_ptr();
    }
    NativeResult::Ok(JsValue::undefined())
}

/// `Object.prototype.__lookupGetter__(key)`：沿原型链取 key 的 `[[Get]]`。
pub fn object_proto_lookup_getter<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    lookup_accessor_field(vm, args, true)
}

/// `Object.prototype.__lookupSetter__(key)`：沿原型链取 key 的 `[[Set]]`。
pub fn object_proto_lookup_setter<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    lookup_accessor_field(vm, args, false)
}

/// 判断是否为 Error 家族对象：只看对象自身的 `OBJ_TYPE_ERROR` 标签（等价
/// [[ErrorData]] 内部槽语义）。原型本体与 `Object.create(Error.prototype)`
/// 伪错误无标签，均按普通对象品牌。
fn is_error_family(ptr: *mut JsObject) -> bool {
    // SAFETY: 调用方保证 ptr 为本 session 存活对象。
    let o = unsafe { &*ptr };
    o.is_error_obj()
}

/// `Object.prototype.toString`：返回 `[object Tag]`。
///
/// # 步骤
/// 1. undefined/null 走快路径（`[object Undefined]` / `[object Null]`）。
/// 2. ToObject 装箱 this（原始值装箱后按对象品牌判定）。
/// 3. 品牌表定内置名（String/Number/Boolean/Symbol/Array/ArrayBuffer/DataView/
///    Function/RegExp/Date/TypedArray/Arguments/Error 族），其余一律 "Object"
///    （Math/JSON/Promise 等靠自身 `@@toStringTag` 覆盖）。
/// 4. 读 `Symbol.toStringTag`：字符串覆盖品牌名，非字符串/缺失回退品牌名，
///    getter 抛错透传原异常。
pub fn object_proto_to_string<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = recv_reg(vm, args);
    if this_val.is_undefined() {
        return NativeResult::Ok(vm.new_string("[object Undefined]"));
    }
    if this_val.is_null() {
        return NativeResult::Ok(vm.new_string("[object Null]"));
    }
    let obj_val = match oxide_runtime_api::to_object(this_val, vm) {
        Ok(v) => v,
        Err(msg) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &msg.to_string())),
    };
    let obj = unsafe { &*obj_val.as_js_object_ptr() };
    // 装箱 Symbol 无内置品牌（原型链 tag 缺失时回退 "Object"，与 V8 一致），
    // 故品牌表不含 symbol。
    let builtin = if obj.is_string_obj() {
        "String"
    } else if obj.is_number_obj() {
        "Number"
    } else if obj.is_boolean_obj() {
        "Boolean"
    } else if obj.is_array() {
        "Array"
    } else if obj.is_array_buffer_obj() {
        "ArrayBuffer"
    } else if obj.is_data_view_obj() {
        "DataView"
    } else if obj.is_function() {
        "Function"
    } else if obj.is_regexp_obj() {
        "RegExp"
    } else if obj.is_date_obj() {
        "Date"
    } else if obj.is_typed_array_obj() {
        "TypedArray"
    } else if obj.is_arguments_obj() {
        "Arguments"
    } else if is_error_family(obj_val.as_js_object_ptr()) {
        "Error"
    } else {
        "Object"
    };
    // @@toStringTag 为字符串时覆盖品牌名；非字符串（含缺失）回退品牌名，
    // getter 抛错透传原异常。
    let tag_key = encode_symbol_key(vm.realm_id(), 9);
    match vm.ordinary_get(obj, tag_key, obj_val) {
        Ok(v) => {
            // 先把 tag 字符串取出（结束对 vm 的不可变借用），再拼结果串。
            let tag = vm.lookup_str(v);
            let name = tag.as_deref().unwrap_or(builtin);
            let text = format!("[object {name}]");
            NativeResult::Ok(vm.new_string(&text))
        }
        Err(err) => NativeResult::Err(oxide_runtime_api::engine_error(vm, &err.to_string())),
    }
}

/// `Object.prototype.hasOwnProperty(key)`：this 是否有指定自身属性。
///
/// # 步骤
/// 1. 先 ToPropertyKey 求键（spec 顺序：键先于 ToObject）。
/// 2. ToObject 装箱 this（null/undefined 抛 TypeError，原始值装箱后查 own 槽）。
/// 3. 经 `? [[GetOwnProperty]]` 判定（代理感知：trap 路由与落穿、TA 数值键门、
///    未初始化命名空间导出抛 ReferenceError）。
pub fn object_proto_has_own_property<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return NativeResult::Ok(JsValue::bool(false));
    }
    let key_si = match vm.to_property_key_si(vm.reg(args[1])) {
        Ok(si) => si,
        Err(e) => {
            let exc = vm
                .take_uncaught_value()
                .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
            return NativeResult::Err(exc);
        }
    };
    let this_val = vm.reg(args[0]);
    let obj_val = match oxide_runtime_api::to_object(this_val, vm) {
        Ok(v) => v,
        Err(msg) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &msg.to_string())),
    };
    let obj = unsafe { &*obj_val.as_js_object_ptr() };
    // HasOwnProperty 经 `? [[GetOwnProperty]]`（代理感知：trap 路由与落穿、
    // TA 数值键门、未初始化命名空间导出抛 ReferenceError）。
    match own_descriptor_of(vm, obj, key_si) {
        Ok(Some(_)) => NativeResult::Ok(JsValue::bool(true)),
        Ok(None) => NativeResult::Ok(JsValue::bool(false)),
        Err(exc) => NativeResult::Err(exc),
    }
}

/// `Object.prototype.propertyIsEnumerable(key)`：指定自身属性是否可枚举。
///
/// # 步骤
/// 1. 先 ToPropertyKey 求键。
/// 2. ToObject 装箱 this（null/undefined 抛 TypeError）。
/// 3. 先经 `? [[GetOwnProperty]]`（代理感知）取描述符，缺失返 false，
///    存在时读 enumerable 位（TA 界内整数键经数值键门恒 true）。
pub fn object_proto_property_is_enumerable<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 2 {
        return NativeResult::Ok(JsValue::bool(false));
    }
    let key_si = match vm.to_property_key_si(vm.reg(args[1])) {
        Ok(si) => si,
        Err(e) => {
            let exc = vm
                .take_uncaught_value()
                .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
            return NativeResult::Err(exc);
        }
    };
    let this_val = vm.reg(args[0]);
    let obj_val = match oxide_runtime_api::to_object(this_val, vm) {
        Ok(v) => v,
        Err(msg) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &msg.to_string())),
    };
    let obj = unsafe { &*obj_val.as_js_object_ptr() };
    // PropertyIsEnumerable 先经 `? [[GetOwnProperty]]`（代理感知）再取
    // enumerable 位。
    match own_descriptor_of(vm, obj, key_si) {
        Ok(Some(desc)) => {
            let enumerable = match desc_field_bool(vm, desc, vm.perm_intern("enumerable")) {
                Ok(b) => b,
                Err(exc) => return NativeResult::Err(exc),
            };
            NativeResult::Ok(JsValue::bool(enumerable))
        }
        Ok(None) => NativeResult::Ok(JsValue::bool(false)),
        Err(exc) => NativeResult::Err(exc),
    }
}

/// `Object.prototype.__defineGetter__(key, getter)`：把 key 定义为访问器属性，
/// getter 作 `[[Get]]`，描述符 `{ enumerable: true, configurable: true }`。
///
/// # 步骤
/// 1. ToObject 装箱 this（null/undefined 抛 TypeError）
/// 2. getter 非 callable → TypeError
/// 3. ToPropertyKey 求键
/// 4. DefinePropertyOrThrow（复用 `define_accessor_property` 的拒绝语义：
///    不可扩展对象 / 不可配置属性覆盖均抛 TypeError）
///
/// # 副作用
/// - 修改 this 的 shape 链与属性表；返回 undefined
pub fn object_proto_define_getter<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    if args.len() < 3 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.prototype.__defineGetter__ requires 2 arguments",
        ));
    }
    let this_val = vm.reg(args[0]);
    let obj_val = match oxide_runtime_api::to_object(this_val, vm) {
        Ok(v) => v,
        Err(msg) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &msg.to_string())),
    };
    let getter = vm.reg(args[2]);
    if !is_callable(getter) {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.prototype.__defineGetter__: getter must be callable",
        ));
    }
    let key_si = match vm.to_property_key_si(vm.reg(args[1])) {
        Ok(si) => si,
        Err(e) => {
            let exc = vm
                .take_uncaught_value()
                .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
            return NativeResult::Err(exc);
        }
    };
    let obj = unsafe { &mut *obj_val.as_js_object_ptr() };
    let attrs = PropAttributes::new(false, true, true);
    // DefinePropertyOrThrow 的 desc 无 [[Set]] 键：覆盖既有访问器时保留其 setter
    // （define_accessor_property 是全量替换，set 缺省须显式传现有值）。
    let existing_set = vm
        .get_own_property_slot(obj, key_si)
        .and_then(|pos| obj.prop_meta_at(pos))
        .filter(|m| m.is_accessor)
        .map(|m| m.set)
        .unwrap_or(JsValue::undefined());
    if let Err(e) = vm.define_accessor_property(obj, key_si, getter, existing_set, attrs) {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
    }
    NativeResult::Ok(JsValue::undefined())
}

/// `Object.entries(obj)`：返回可枚举自身属性的 `[key, value]` 对数组。
pub fn object_entries<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let obj_ptr = native_try!(require_obj_arg(vm, args, "entries"));
    let obj = unsafe { &*obj_ptr };
    // [[OwnPropertyKeys]] 触发（deferred namespace 先求值，cyclic 抛错）。
    if let Err(exc) = ensure_deferred_own_keys(vm, obj) {
        return NativeResult::Err(exc);
    }
    // 代理经 ownKeys trap 路由（缺失落穿 target）；meta 与值读均经存储对象
    // （accessor 的 this 指向存储对象）。
    let (keys, storage) = match own_keys_proxy_aware(vm, obj) {
        Ok(k) => k,
        Err(exc) => return NativeResult::Err(exc),
    };
    let owned_keys: Vec<(u32, u32)> = keys
        .into_iter()
        .filter(|(_si, offset)| {
            storage
                .prop_meta_at(*offset)
                .map(|m| m.attributes.enumerable())
                .unwrap_or(PropAttributes::DEFAULT_DATA.enumerable())
        })
        .collect();
    let n = owned_keys.len();
    let array_proto = vm.builtin_proto(ProtoKind::ArrayProto);
    let arr = vm.alloc_object(JsObject::new_array(EMPTY_SHAPE_ID, JsValue::from_js_object(array_proto), n));
    let storage_val = if obj.is_proxy_obj() {
        crate::proxy::proxy_state_ref(obj).expect("状态盒").target
    } else {
        JsValue::from_js_object(obj_ptr)
    };
    for (i, (si, offset)) in owned_keys.iter().enumerate() {
        // Symbol 键还原为符号值（entries 的 key 为符号本身，非空串）。
        let key_val = key_si_to_js_key(vm, *si);
        // EnumerableOwnProperties 的 "key+value"：accessor 触发 getter，异常传播原值。
        let val = match own_property_value(vm, storage, storage_val, *si, *offset) {
            Ok(value) => value,
            Err(exc) => return NativeResult::Err(exc),
        };
        let pair = vm.alloc_object(JsObject::new_array(EMPTY_SHAPE_ID, JsValue::from_js_object(array_proto), 2));
        unsafe {
            (*pair).set_prop_at(0, key_val);
            (*pair).set_prop_at(1, val);
            (*pair).set_prop_count(2);
            (*arr).set_prop_at(i, JsValue::from_js_object(pair));
        }
    }
    unsafe {
        (*arr).set_prop_count(n);
    }
    NativeResult::Ok(JsValue::from_js_object(arr))
}

/// `Object.groupBy(items, callbackFn)`：按回调返回的键分组迭代元素到新对象。
/// 回调以 `(element, key)` 调用（对数组 items，key 为下标），返回值经
/// ToPropertyKey 转换后作为分组键；结果对象原型为 null。
pub fn object_group_by<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    builtins_debug!("Object.groupBy called with {} args", args.len());
    if args.len() < 3 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.groupBy requires 2 arguments",
        ));
    }
    let callback_val = vm.reg(args[2]);
    if !is_callable(callback_val) {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.groupBy: callbackFn is not callable",
        ));
    }
    let items_val = vm.reg(args[1]);
    // 取 @@iterator 方法（同步）。
    let items_obj = match oxide_runtime_api::to_object(items_val, vm) {
        Ok(v) => v,
        Err(msg) => return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &msg.to_string())),
    };
    let items_ptr = items_obj.as_js_object_ptr();
    let sym_iter_si = encode_symbol_key(vm.realm_id(), 0);
    let iter_method = match unsafe { vm.ordinary_get(&*items_ptr, sym_iter_si, items_val) } {
        Ok(m) => m,
        Err(e) => return NativeResult::Err(oxide_runtime_api::engine_error(vm, &e.to_string())),
    };
    if !is_callable(iter_method) {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.groupBy: items[Symbol.iterator] is not callable",
        ));
    }
    let iter_val = match vm.call_function_sync(iter_method, items_val, &[]) {
        Ok(v) => v,
        Err(e) => {
            let exc = vm
                .take_uncaught_value()
                .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
            return NativeResult::Err(exc);
        }
    };
    if !iter_val.is_object() || iter_val.as_js_object_ptr().is_null() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "Object.groupBy: iterator is not an object",
        ));
    }
    let iter_obj = unsafe { &*iter_val.as_js_object_ptr() };
    let next_si = vm.perm_intern("next");
    let next_fn = match vm.ordinary_get(iter_obj, next_si, iter_val) {
        Ok(f) => f,
        Err(e) => return NativeResult::Err(oxide_runtime_api::engine_error(vm, &e.to_string())),
    };
    // 创建结果对象（OrdinaryObjectCreate(null)，与 Object.create(null) 同款）。
    let result = vm.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::null()));
    let result_val = JsValue::from_js_object(result);
    let mut counter: i32 = 0;
    loop {
        let next_result = match vm.call_function_sync(next_fn, iter_val, &[]) {
            Ok(v) => v,
            Err(e) => {
                let exc = vm
                    .take_uncaught_value()
                    .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
                return NativeResult::Err(exc);
            }
        };
        if !next_result.is_object() || next_result.as_js_object_ptr().is_null() {
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(
                vm,
                "Object.groupBy: iterator next() returned non-object",
            ));
        }
        let nr = unsafe { &*next_result.as_js_object_ptr() };
        let done_si = vm.perm_intern("done");
        let done = match vm.ordinary_get(nr, done_si, next_result) {
            Ok(v) => oxide_runtime_api::to_boolean(v),
            Err(e) => return NativeResult::Err(oxide_runtime_api::engine_error(vm, &e.to_string())),
        };
        if done {
            break;
        }
        let value_si = vm.perm_intern("value");
        let element = match vm.ordinary_get(nr, value_si, next_result) {
            Ok(v) => v,
            Err(e) => return NativeResult::Err(oxide_runtime_api::engine_error(vm, &e.to_string())),
        };
        // 调用 callbackFn(element, counter)：counter 对数组 items 即元素下标 k。
        let key = match vm.call_function_sync(callback_val, JsValue::undefined(), &[element, JsValue::int(counter)]) {
            Ok(v) => v,
            Err(e) => {
                let exc = vm
                    .take_uncaught_value()
                    .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
                return NativeResult::Err(exc);
            }
        };
        // ToPropertyKey：undefined 归 "undefined" 分组，不跳过；对象转换异常原样传播。
        let key_si = match vm.to_property_key_si(key) {
            Ok(si) => si,
            Err(e) => {
                let exc = vm
                    .take_uncaught_value()
                    .unwrap_or_else(|| oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
                return NativeResult::Err(exc);
            }
        };
        // 检查 result 上是否已有该键的数组分组。
        let result_ref = unsafe { &*result };
        let existing = match vm.ordinary_get(result_ref, key_si, result_val) {
            Ok(v) if v.is_object() && !v.as_js_object_ptr().is_null() => {
                let arr = unsafe { &*v.as_js_object_ptr() };
                if arr.is_array() {
                    Some(v)
                } else {
                    None
                }
            }
            _ => None,
        };
        let arr_val = if let Some(existing) = existing {
            existing
        } else {
            let arr_proto = vm.builtin_proto(ProtoKind::ArrayProto);
            let arr = vm.alloc_object(JsObject::new_array(EMPTY_SHAPE_ID, JsValue::from_js_object(arr_proto), 0));
            let new_arr_val = JsValue::from_js_object(arr);
            let result_ref_mut = unsafe { &mut *result };
            // 写入失败按 builtin 边界传播（result 为 fresh 对象实际不可达，不得静默吞）。
            if let Err(err) = vm.ordinary_set(result_ref_mut, key_si, new_arr_val, result_val, true) {
                return NativeResult::Err(oxide_runtime_api::from_engine_error(vm, &err.to_string()));
            }
            new_arr_val
        };
        // push element 到分组数组（与 Array.prototype.push 同款）。
        let arr_obj = unsafe { &mut *arr_val.as_js_object_ptr() };
        let idx = arr_obj.prop_count();
        arr_obj.set_prop_at(idx, element);
        counter += 1;
    }
    NativeResult::Ok(result_val)
}

/// `Object.values(obj)`：返回可枚举自身属性的值数组。
pub fn object_values<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let obj_ptr = native_try!(require_obj_arg(vm, args, "values"));
    let obj = unsafe { &*obj_ptr };
    // [[OwnPropertyKeys]] 触发（deferred namespace 先求值，cyclic 抛错）。
    if let Err(exc) = ensure_deferred_own_keys(vm, obj) {
        return NativeResult::Err(exc);
    }
    // 代理经 ownKeys trap 路由（缺失落穿 target）；meta 与值读均经存储对象
    // （accessor 的 this 指向存储对象）。
    let (keys, storage) = match own_keys_proxy_aware(vm, obj) {
        Ok(k) => k,
        Err(exc) => return NativeResult::Err(exc),
    };
    let owned_keys: Vec<(u32, u32)> = keys
        .into_iter()
        .filter(|(_si, offset)| {
            storage
                .prop_meta_at(*offset)
                .map(|m| m.attributes.enumerable())
                .unwrap_or(PropAttributes::DEFAULT_DATA.enumerable())
        })
        .collect();
    let n = owned_keys.len();
    let array_proto = vm.builtin_proto(ProtoKind::ArrayProto);
    let arr = vm.alloc_object(JsObject::new_array(EMPTY_SHAPE_ID, JsValue::from_js_object(array_proto), n));
    let storage_val = if obj.is_proxy_obj() {
        crate::proxy::proxy_state_ref(obj).expect("状态盒").target
    } else {
        JsValue::from_js_object(obj_ptr)
    };
    for (i, (si, offset)) in owned_keys.iter().enumerate() {
        // EnumerableOwnProperties 的 "value"：accessor 触发 getter，异常传播原值。
        let val = match own_property_value(vm, storage, storage_val, *si, *offset) {
            Ok(value) => value,
            Err(exc) => return NativeResult::Err(exc),
        };
        unsafe {
            (*arr).set_prop_at(i, val);
        }
    }
    unsafe {
        (*arr).set_prop_count(n);
    }
    NativeResult::Ok(JsValue::from_js_object(arr))
}
