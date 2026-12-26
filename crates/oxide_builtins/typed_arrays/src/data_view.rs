use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_types::object::{JsObject, NativeFnPtr};
use oxide_types::value::JsValue;

use num_bigint::BigInt;
use num_traits::ToPrimitive;

use oxide_builtins_typed_arrays::array_buffer::{
    buffer_store, buffer_store_mut_ptr, buffer_store_ptr, BufferStore, BufferStoreMut,
};

use oxide_runtime_api::{NativeResult, ProtoKind, VmHost};

pub use oxide_runtime_api::ta_view::DataViewData;

macro_rules! native_try {
    ($expr:expr) => {
        match $expr {
            Ok(value) => value,
            Err(err) => return NativeResult::Err(err),
        }
    };
}

/// IEEE 754 binary16（float16）舍入：f64 → binary16（round-to-nearest-even）→ 还原为 f64。
///
/// # 步骤
/// 1. 拆 f64 位（符号 / 指数 / 尾数），特殊值（±0 / 无穷 / NaN）直接保位
/// 2. 正规 f16 路径：53 位有效位收缩到 11 位（丢 42 位）做 RNE，进位溢出则指数 +1
/// 3. 次正规 f16 路径：指数 < -14 时右移舍入到 10 位尾数（步长 2⁻²⁴），
///    溢出进位到最小正规 2⁻¹⁴；指数 < -25 时塌缩到 ±0
///
/// # 边界与前提
/// - RNE 半位判定：丢弃部分 > 半位进位；== 半位且保留位末位为 1 进位（round-half-even）
/// - 尾数进位溢出到指数后若超出 f16 指数上限 15 → ±Infinity（与规范溢出点一致）
/// - 输出直接以 f16 的 u16 位模式给出，供 Math.f16round 还原为 f64
///   或 DataView setFloat16 写缓冲复用
pub fn f64_to_f16_bits(x: f64) -> u16 {
    let bits = x.to_bits();
    let sign = ((bits >> 63) & 1) as u16;
    let exp = ((bits >> 52) & 0x7FF) as i32;
    let mant = bits & 0xF_FFFF_FFFF_FFFF;

    // 零与次正规 f64（exp==0）：粒度不足 binary16，直接塌缩到 ±0。
    if exp == 0 {
        return sign << 15;
    }
    // 无穷 / NaN：exp 字段全 1，NaN 尾数置非零位（保持 NaN 语义）。
    if exp == 0x7FF {
        let mant16 = if mant == 0 { 0 } else { 0x200 };
        return (sign << 15) | 0x7C00 | mant16;
    }

    let e = exp - 1023; // 真实二进制指数（含隐含位）。
    let significand = (1u64 << 52) | mant; // 53 位有效位。

    if e > 15 {
        // 值 ≥ 2¹⁶：必大于溢出舍入阈值（65520 起进 Inf），直接返回 ±Infinity。
        return (sign << 15) | 0x7C00;
    }
    if e >= -14 {
        // 正规 f16：11 位有效位，收缩 42 位做 RNE。
        let shift = 42;
        let dropped = significand & ((1u64 << shift) - 1);
        let half = 1u64 << (shift - 1);
        let mut q = significand >> shift;
        if dropped > half || (dropped == half && (q & 1) == 1) {
            q += 1;
        }
        if q == (1u64 << 11) {
            // 11 位有效位溢出进位到指数；指数再溢出 → Infinity。
            let e16 = e + 1;
            if e16 > 15 {
                return (sign << 15) | 0x7C00;
            }
            return (sign << 15) | (((e16 + 15) as u16) << 10);
        }
        return (sign << 15) | (((e + 15) as u16) << 10) | ((q & 0x3FF) as u16);
    }
    if e < -25 {
        // 小于最小次正规一半（2⁻²⁵）→ RNE 塌缩到 ±0。
        return sign << 15;
    }
    // 次正规 f16：值 = 10 位尾数 × 2⁻²⁴，右移 (28 - e) 位做 RNE。
    let shift = (28 - e) as u32;
    let dropped = significand & ((1u64 << shift) - 1);
    let half = 1u64 << (shift - 1);
    let mut q = significand >> shift;
    if dropped > half || (dropped == half && (q & 1) == 1) {
        q += 1;
    }
    // q 进位到 1024 → 最小正规 2⁻¹⁴（exp 字段 1，尾数 0）；否则次正规（exp 字段 0）。
    if q == 1024 {
        return (sign << 15) | (1 << 10);
    }
    (sign << 15) | (q as u16)
}

/// IEEE 754 binary16 → f64 精确还原（f16 有效位 ≤ 11 bit，f64 全可精确表示）。
/// 供 Math.f16round 与 DataView getFloat16 复用。
pub fn f16_bits_to_f64(h: u16) -> f64 {
    let sign = ((h >> 15) & 1) as f64;
    let exp = ((h >> 10) & 0x1F) as i32;
    let mant = (h & 0x3FF) as f64;
    let v = if exp == 0 {
        // 零与次正规：mant × 2⁻²⁴。
        mant * 2.0f64.powi(-24)
    } else if exp == 0x1F {
        if mant == 0.0 {
            return if sign == 1.0 { f64::NEG_INFINITY } else { f64::INFINITY };
        }
        return f64::NAN;
    } else {
        // 正规：(1 + mant/2¹⁰) × 2^(exp-15)。
        (1.0 + mant / 1024.0) * 2.0f64.powi(exp - 15)
    };
    if sign == 1.0 {
        -v
    } else {
        v
    }
}

/// ToIndex（ECMA-262 §7.1.19）：ToNumber → NaN 归 0 → 非有限抛 RangeError → trunc →
/// 负值抛 RangeError。
///
/// # 边界与前提
/// - 序位按规范步序：trunc 先于判负（-0.99999 归 0，不抛）。
/// - 强转失败（对象 valueOf/toString 抛错、Symbol、BigInt）以 `Err` 传播原异常值，
///   调用方不得吞成 NaN。
fn to_index<H: VmHost>(vm: &mut H, value: JsValue, msg: &str) -> Result<usize, JsValue> {
    let n = vm
        .coerce_number_bounded(value)
        .map_err(|e| oxide_runtime_api::engine_error(vm, &e))?;
    if n.is_nan() {
        return Ok(0);
    }
    if !n.is_finite() {
        return Err(oxide_runtime_api::error::create_range_error(vm, msg));
    }
    let truncated = n.trunc();
    if truncated < 0.0 {
        return Err(oxide_runtime_api::error::create_range_error(vm, msg));
    }
    Ok(truncated as usize)
}

fn is_little_endian<H: VmHost>(vm: &mut H, args: &[u8], idx: usize) -> bool {
    args.get(idx)
        .map(|reg| oxide_runtime_api::to_boolean(vm.reg(*reg)))
        .unwrap_or(false)
}

/// 可选 byteOffset 实参的 ToIndex（缺省 → 0），强转失败传播。
fn to_index_arg<H: VmHost>(vm: &mut H, args: &[u8], idx: usize) -> Result<usize, JsValue> {
    if args.len() > idx {
        to_index(vm, vm.reg(args[idx]), "DataView offset out of bounds")
    } else {
        Ok(0)
    }
}

/// value 实参的 ToNumber（缺省 → undefined → NaN），强转失败传播。
fn coerce_value_arg<H: VmHost>(vm: &mut H, args: &[u8], idx: usize) -> Result<f64, JsValue> {
    let value = if args.len() > idx { vm.reg(args[idx]) } else { JsValue::undefined() };
    vm.coerce_number_bounded(value)
        .map_err(|e| oxide_runtime_api::engine_error(vm, &e))
}

/// ToInt32 回卷：0/±Infinity 归 0，trunc 后对 2^32 取模再按符号解释（位模式口径）。
fn to_int32(n: f64) -> i32 {
    if n == 0.0 || !n.is_finite() {
        return 0;
    }
    let int = n.trunc().rem_euclid(4_294_967_296.0) as u32;
    if int > i32::MAX as u32 {
        (int as i64 - 4_294_967_296i64) as i32
    } else {
        int as i32
    }
}

fn get_data_view_data<H: VmHost>(vm: &mut H, this_val: JsValue) -> Result<DataViewData, JsValue> {
    if !this_val.is_object() {
        return Err(oxide_runtime_api::error::create_type_error(
            vm,
            "DataView method called on incompatible receiver",
        ));
    }
    let obj_ptr = this_val.as_js_object_ptr();
    if obj_ptr.is_null() {
        return Err(oxide_runtime_api::error::create_type_error(vm, "DataView internal state invalid"));
    }
    let obj = unsafe { &*obj_ptr };
    if !obj.is_data_view_obj() {
        return Err(oxide_runtime_api::error::create_type_error(
            vm,
            "DataView method called on incompatible receiver",
        ));
    }
    let Some(data_ptr) = obj.native_fn() else {
        return Err(oxide_runtime_api::error::create_type_error(vm, "DataView internal state invalid"));
    };
    let data_ptr = data_ptr.as_ptr() as *const DataViewData;
    if data_ptr.is_null() {
        return Err(oxide_runtime_api::error::create_type_error(vm, "DataView internal state invalid"));
    }
    Ok(unsafe { *data_ptr })
}

/// 视图界判核（规范 IsViewOutOfBounds 与 GetViewByteLength 合一）：缓冲已
/// detach（AB 臂 detached 标志）、auto 视图 offset 超 live、定长视图
/// offset + 静态长超 live（含溢出）→ TypeError；通过时返回视图长
/// （auto 视图现算 live − offset，定长视图返静态长）。
fn dv_view_bounds<H: VmHost>(vm: &mut H, store: &BufferStore, view: DataViewData) -> Result<usize, JsValue> {
    if store.is_detached() {
        return Err(oxide_runtime_api::error::create_type_error(vm, "ArrayBuffer internal state invalid"));
    }
    let live = match store {
        BufferStore::Ab(payload) => payload.bytes.len(),
        BufferStore::Sab(payload) => payload.buffer.len(),
    };
    if view.length_is_auto {
        if view.byte_offset > live {
            return Err(oxide_runtime_api::error::create_type_error(vm, "ArrayBuffer internal state invalid"));
        }
        return Ok(live - view.byte_offset);
    }
    match view.byte_offset.checked_add(view.byte_length) {
        Some(end) if end <= live => Ok(view.byte_length),
        _ => Err(oxide_runtime_api::error::create_type_error(vm, "ArrayBuffer internal state invalid")),
    }
}

/// set 面入口写守卫：immutable 缓冲 → TypeError（先于一切实参强转）。
fn dv_buffer_writable<H: VmHost>(vm: &mut H, view: DataViewData) -> Result<(), JsValue> {
    let store = buffer_store(vm, view.buffer)?;
    // SAFETY: store 经 buffer_store 校验为合法缓冲区载荷（AB/SAB 双认）。
    if let BufferStore::Ab(payload) = store {
        if payload.immutable {
            return Err(oxide_runtime_api::error::create_type_error(vm, "ArrayBuffer is immutable"));
        }
    }
    Ok(())
}

/// JS 调用点后的缓冲重取纪律：重读寄存器并重取载荷，寄存器值为唯一口径；
/// detached → TypeError。
/// 返回（寄存器重读值、live 长、存储上限）。
fn revalidate_buffer<H: VmHost>(vm: &mut H, buf_reg: u8) -> Result<(JsValue, usize, usize), JsValue> {
    let buffer = vm.reg(buf_reg);
    let store = buffer_store(vm, buffer)?;
    // SAFETY: store 经 buffer_store 校验为合法缓冲区载荷（AB/SAB 双认）。
    if store.is_detached() {
        return Err(oxide_runtime_api::error::create_type_error(vm, "ArrayBuffer internal state invalid"));
    }
    let (live, max_byte_length) = match store {
        BufferStore::Ab(payload) => (payload.bytes.len(), payload.max_byte_length),
        BufferStore::Sab(payload) => (payload.buffer.len(), usize::from(payload.growable)),
    };
    Ok((buffer, live, max_byte_length))
}

/// GetViewValue 后半：按已校验的视图与偏移读 N 字节。界判核先
/// （detach/OOB → TypeError，live 长口径），后视图相对越界
/// （→ RangeError，判活视图长）。
fn read_bytes_at<const N: usize, H: VmHost>(vm: &mut H, view: DataViewData, offset: usize) -> Result<[u8; N], JsValue> {
    let store = buffer_store(vm, view.buffer)?;
    // SAFETY: store 经 buffer_store 校验为合法缓冲区载荷（AB/SAB 双认）。
    let view_len = dv_view_bounds(vm, &store, view)?;
    match offset.checked_add(N) {
        Some(end) if end <= view_len => {}
        _ => return Err(oxide_runtime_api::error::create_range_error(vm, "DataView offset out of bounds")),
    }
    let abs = view.byte_offset + offset;
    let mut out = [0u8; N];
    // 界判核已证载荷在场（detached 已拒），下方只读字节切片。
    let bytes: &[u8] = match &store {
        BufferStore::Ab(payload) => &payload.bytes,
        BufferStore::Sab(payload) => payload.buffer.as_slice(),
    };
    out.copy_from_slice(&bytes[abs..abs + N]);
    Ok(out)
}

/// SetViewValue 后半：按已校验的视图与偏移写 N 字节（读路径同序）。
fn write_bytes<const N: usize, H: VmHost>(
    vm: &mut H, view: DataViewData, offset: usize, bytes: [u8; N],
) -> Result<(), JsValue> {
    let buffer_ptr = view.buffer.as_js_object_ptr();
    if buffer_ptr.is_null() {
        return Err(oxide_runtime_api::error::create_type_error(vm, "ArrayBuffer internal state invalid"));
    }
    // SAFETY: buffer 对象与视图同生命周期，此处只读写载荷。
    let obj = unsafe { &*buffer_ptr };
    // 界判核（只读克隆）先于可变借用建立，避免活别名。
    let store = buffer_store_ptr(obj).ok_or_else(|| {
        oxide_runtime_api::error::create_type_error(vm, "ArrayBuffer method called on incompatible receiver")
    })?;
    let view_len = dv_view_bounds(vm, &store, view)?;
    match offset.checked_add(N) {
        Some(end) if end <= view_len => {}
        _ => return Err(oxide_runtime_api::error::create_range_error(vm, "DataView offset out of bounds")),
    }
    let abs = view.byte_offset + offset;
    // 界判核已拒 detached；此处取可变借用写回对象内载荷。
    let store = buffer_store_mut_ptr(obj)
        .ok_or_else(|| oxide_runtime_api::error::create_type_error(vm, "ArrayBuffer internal state invalid"))?;
    match store {
        BufferStoreMut::Ab(b) => {
            b[abs..abs + N].copy_from_slice(&bytes);
        }
        BufferStoreMut::Sab(buffer) => {
            // 界判核已证 abs + N 在活长内，越界为结构性不可达（防御背板）。
            buffer
                .write_range(abs, &bytes)
                .map_err(|_| oxide_runtime_api::error::create_type_error(vm, "ArrayBuffer internal state invalid"))?;
        }
    }
    Ok(())
}

/// 校验 receiver 原型链含 `%DataView.prototype%`（`new DataView` 构造出的实例
/// 特征，普通调用面 this = globalThis 不满足）。
fn has_data_view_proto<H: VmHost>(vm: &mut H, this_val: JsValue) -> bool {
    if !this_val.is_object() {
        return false;
    }
    let target = vm.builtin_proto(ProtoKind::DataViewProto);
    let mut cursor = this_val;
    for _ in 0..1024 {
        if !cursor.is_object() {
            return false;
        }
        let ptr = cursor.as_js_object_ptr();
        if ptr.is_null() {
            return false;
        }
        if std::ptr::eq(ptr, target) {
            return true;
        }
        cursor = unsafe { &*ptr }.proto();
    }
    false
}

/// `DataView(buffer, byteOffset, byteLength)` 构造逻辑：在 ArrayBuffer 上建立定点字节视图。
///
/// # 步骤
/// 1. receiver 原型链不含 %DataView.prototype% → TypeError（普通调用面：
///    this = globalThis 不满足；构造路径恒传 DataView 原型链上的 receiver）。
/// 2. buffer 品牌校验（ArrayBufferData）；首个载荷取用后即弃指针，
///    不持借用跨 JS 调用。
/// 3. offset = ToIndex(byteOffset) 传播式；其后重取（重读寄存器 + 载荷重取）：
///    detached 缓冲 → TypeError（在偏移强转之后）；offset > live → RangeError。
/// 4. byteLength 缺省/undefined → 缺省长 live − offset，auto 位按构造期缓冲
///    resizable 定；否则 ToIndex 传播式，其后重取按新 live 复验
///    offset + byteLength → RangeError。
/// 5. GetPrototypeFromConstructor：经 `ordinary_get` 读 NewTarget（regs[255]）
///    的 `prototype`（触发访问器，读期异常原值传播）；非对象回落 %DataView.prototype%。
/// 6. 终校验（proto 读后再重取一次）：detached → TypeError；offset > live' →
///    RangeError；显式长 offset + byteLength > live' → RangeError；auto 视图
///    存储长按 live' − offset 重算。
/// 7. 分配 OBJ_TYPE_DATA_VIEW 对象并挂 DataViewData 状态盒（终校验先于
///    分配，raise 路径无半成品对象）。
///
/// # 边界与前提
/// - 原型读取在全部初校验之后：越界 RangeError 先于抛错的 prototype getter。
/// - NewTarget 非对象（直调/缺省面）时直接回落默认原型，不抛错。
/// - 每个 JS 调用点后重取缓冲（重读寄存器 + 载荷重取），寄存器值为唯一口径。
pub fn data_view_constructor<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    if !has_data_view_proto(vm, this_val) {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "DataView must be called with new"));
    }
    let new_target = vm.reg(255);
    if args.len() < 2 {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "DataView requires an ArrayBuffer"));
    }
    let buffer = vm.reg(args[1]);
    // 首个载荷取用只做品牌校验，指针即弃，不持借用跨 JS 调用。
    native_try!(buffer_store(vm, buffer));

    let byte_offset = if args.len() > 2 {
        native_try!(to_index(vm, vm.reg(args[2]), "DataView byteOffset out of bounds"))
    } else {
        0
    };

    // 偏移强转后的重取：detached 缓冲构造抛 TypeError，且偏移的 ToNumber
    // 已恰好发生一次（规范序）。
    let (_, live, max_byte_length) = native_try!(revalidate_buffer(vm, args[1]));
    if byte_offset > live {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(
            vm,
            "DataView byteOffset out of bounds",
        ));
    }

    // byteLength 显式 undefined 视同缺省（ToIndex(undefined) = 0 会吞掉视图长度）；
    // 缺省臂 auto 位按构造期缓冲 resizable 判定。
    let explicit = args.len() > 3 && !vm.reg(args[3]).is_undefined();
    let length_is_auto = !explicit && max_byte_length != 0;
    let mut byte_length = live - byte_offset;
    if explicit {
        byte_length = native_try!(to_index(vm, vm.reg(args[3]), "DataView byteLength out of bounds"));
        // byteLength 强转后的重取，按新 live 复验。
        let (_, live, _) = native_try!(revalidate_buffer(vm, args[1]));
        if byte_offset + byte_length > live {
            return NativeResult::Err(oxide_runtime_api::error::create_range_error(
                vm,
                "DataView byteLength out of bounds",
            ));
        }
    }

    // GetPrototypeFromConstructor：普通读触发原型链上的访问器 getter，
    // 读期用户异常经原值槽恢复后重抛。NewTarget 非对象（直调/缺省面）时
    // 回落默认原型，不抛错。
    let default_proto = JsValue::from_js_object(vm.builtin_proto(ProtoKind::DataViewProto));
    let proto = if new_target.is_object() {
        let nt_ptr = new_target.as_js_object_ptr();
        let nt_obj = unsafe { &*nt_ptr };
        let proto_si = vm.perm_intern("prototype");
        let proto_val = match vm.ordinary_get(nt_obj, proto_si, new_target) {
            Ok(v) => v,
            Err(e) => return NativeResult::Err(oxide_runtime_api::engine_error(vm, &e)),
        };
        if proto_val.is_object() {
            proto_val
        } else {
            default_proto
        }
    } else {
        default_proto
    };

    // 终校验：proto getter 是用户代码窗（detach/resize 可发生），再重取一次，
    // 全部判定用 live'；auto 视图存储长按 live' − offset 重算。
    let (buffer, live, _) = native_try!(revalidate_buffer(vm, args[1]));
    if byte_offset > live {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(
            vm,
            "DataView byteOffset out of bounds",
        ));
    }
    if !length_is_auto && byte_offset + byte_length > live {
        return NativeResult::Err(oxide_runtime_api::error::create_range_error(
            vm,
            "DataView byteLength out of bounds",
        ));
    }
    let byte_length = if length_is_auto { live - byte_offset } else { byte_length };

    let mut obj = JsObject::new_empty(EMPTY_SHAPE_ID, proto);
    obj.type_tag = JsObject::OBJ_TYPE_DATA_VIEW;
    let data = Box::into_raw(Box::new(DataViewData {
        buffer,
        byte_offset,
        byte_length,
        length_is_auto,
    }));
    // SAFETY: DataView 对象不可调用，native_fn 存不透明 `Box<DataViewData>` 指针，
    // 与 ArrayBuffer / RegExp 的类型化存储模式一致。
    obj.set_native_fn(Some(unsafe { NativeFnPtr::from_raw(data as *const ()) }));
    NativeResult::Ok(JsValue::from_js_object(vm.alloc_object(obj)))
}

fn data_view_data_ptr(obj: &JsObject) -> Option<*mut DataViewData> {
    if !obj.is_data_view_obj() {
        return None;
    }
    obj.native_fn().map(|ptr| ptr.as_ptr() as *mut DataViewData)
}

/// 收集 DataView 引用的底层 buffer（GC 根边）。
pub fn data_view_native_edges(obj: &JsObject) -> Vec<JsValue> {
    let Some(ptr) = data_view_data_ptr(obj) else {
        return Vec::new();
    };
    if ptr.is_null() {
        return Vec::new();
    }
    let data = unsafe { *ptr };
    if data.buffer.is_object() {
        vec![data.buffer]
    } else {
        Vec::new()
    }
}

/// 只读核算 DataView 视图数据字节（不释放）。
pub fn data_view_native_size(obj: &JsObject) -> u64 {
    let Some(ptr) = data_view_data_ptr(obj) else {
        return 0;
    };
    if ptr.is_null() {
        return 0;
    }
    std::mem::size_of::<DataViewData>() as u64
}

/// 释放 DataView 视图数据（`Box<DataViewData>`），返回释放字节数。
pub fn drop_data_view_native(obj: &mut JsObject) -> u64 {
    let bytes = data_view_native_size(obj);
    if bytes == 0 {
        return 0;
    }
    let Some(ptr) = data_view_data_ptr(obj) else {
        return 0;
    };
    // SAFETY: ptr 非空（data_view_native_size 已验证），Box::from_raw 恰好释放一次。
    unsafe { drop(Box::from_raw(ptr)) };
    obj.set_native_fn(None);
    bytes
}

/// `DataView.prototype.getInt8(byteOffset)`：读取 1 字节有符号整数。
pub fn data_view_get_int8<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let bytes = native_try!(read_bytes_at::<1, H>(vm, view, offset));
    NativeResult::Ok(JsValue::int(i8::from_ne_bytes(bytes) as i32))
}

/// `DataView.prototype.getUint8(byteOffset)`：读取 1 字节无符号整数。
pub fn data_view_get_uint8<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let bytes = native_try!(read_bytes_at::<1, H>(vm, view, offset));
    NativeResult::Ok(JsValue::int(bytes[0] as i32))
}

/// `DataView.prototype.getInt16(byteOffset, littleEndian)`：读取 2 字节有符号整数。
pub fn data_view_get_int16<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let bytes = native_try!(read_bytes_at::<2, H>(vm, view, offset));
    let n = if is_little_endian(vm, args, 2) {
        i16::from_le_bytes(bytes)
    } else {
        i16::from_be_bytes(bytes)
    };
    NativeResult::Ok(JsValue::int(n as i32))
}

/// `DataView.prototype.getUint16(byteOffset, littleEndian)`：读取 2 字节无符号整数。
pub fn data_view_get_uint16<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let bytes = native_try!(read_bytes_at::<2, H>(vm, view, offset));
    let n = if is_little_endian(vm, args, 2) {
        u16::from_le_bytes(bytes)
    } else {
        u16::from_be_bytes(bytes)
    };
    NativeResult::Ok(JsValue::int(n as i32))
}

/// `DataView.prototype.getInt32(byteOffset, littleEndian)`：读取 4 字节有符号整数。
pub fn data_view_get_int32<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let bytes = native_try!(read_bytes_at::<4, H>(vm, view, offset));
    let n = if is_little_endian(vm, args, 2) {
        i32::from_le_bytes(bytes)
    } else {
        i32::from_be_bytes(bytes)
    };
    NativeResult::Ok(JsValue::int(n))
}

/// `DataView.prototype.getUint32(byteOffset, littleEndian)`：读取 4 字节无符号整数。
pub fn data_view_get_uint32<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let bytes = native_try!(read_bytes_at::<4, H>(vm, view, offset));
    let n = if is_little_endian(vm, args, 2) {
        u32::from_le_bytes(bytes)
    } else {
        u32::from_be_bytes(bytes)
    };
    NativeResult::Ok(JsValue::float(n as f64))
}

/// `DataView.prototype.getFloat32(byteOffset, littleEndian)`：读取 4 字节单精度浮点。
pub fn data_view_get_float32<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let bytes = native_try!(read_bytes_at::<4, H>(vm, view, offset));
    let n = if is_little_endian(vm, args, 2) {
        f32::from_le_bytes(bytes)
    } else {
        f32::from_be_bytes(bytes)
    };
    NativeResult::Ok(JsValue::float(n as f64))
}

/// `DataView.prototype.getFloat16(byteOffset, littleEndian)`：读取 2 字节半精度浮点。
pub fn data_view_get_float16<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let bytes = native_try!(read_bytes_at::<2, H>(vm, view, offset));
    let bits = if is_little_endian(vm, args, 2) {
        u16::from_le_bytes(bytes)
    } else {
        u16::from_be_bytes(bytes)
    };
    NativeResult::Ok(JsValue::float(f16_bits_to_f64(bits)))
}

/// `DataView.prototype.getFloat64(byteOffset, littleEndian)`：读取 8 字节双精度浮点。
pub fn data_view_get_float64<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let bytes = native_try!(read_bytes_at::<8, H>(vm, view, offset));
    let n = if is_little_endian(vm, args, 2) {
        f64::from_le_bytes(bytes)
    } else {
        f64::from_be_bytes(bytes)
    };
    NativeResult::Ok(JsValue::float(n))
}

/// `DataView.prototype.getBigInt64(byteOffset, littleEndian)`：读取 8 字节有符号 64 位
/// 整数并返回 BigInt 值。
pub fn data_view_get_big_int64<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let bytes = native_try!(read_bytes_at::<8, H>(vm, view, offset));
    let n = if is_little_endian(vm, args, 2) {
        i64::from_le_bytes(bytes)
    } else {
        i64::from_be_bytes(bytes)
    };
    NativeResult::Ok(vm.new_bigint(BigInt::from(n)))
}

/// `DataView.prototype.getBigUint64(byteOffset, littleEndian)`：读取 8 字节无符号
/// 64 位整数并返回 BigInt 值。
pub fn data_view_get_big_uint64<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let bytes = native_try!(read_bytes_at::<8, H>(vm, view, offset));
    let n = if is_little_endian(vm, args, 2) {
        u64::from_le_bytes(bytes)
    } else {
        u64::from_be_bytes(bytes)
    };
    NativeResult::Ok(vm.new_bigint(BigInt::from(n)))
}

/// `DataView.prototype.setInt8(byteOffset, value)`：写入 1 字节有符号整数。
///
/// 步序：品牌 → immutable 写守卫 → ToIndex(byteOffset) → ToInt32(value)
/// 回卷 → 越界 RangeError → 写。
pub fn data_view_set_int8<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    native_try!(dv_buffer_writable(vm, view));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let n = to_int32(native_try!(coerce_value_arg(vm, args, 2)));
    native_try!(write_bytes::<1, H>(vm, view, offset, [n as u8]));
    NativeResult::Ok(JsValue::undefined())
}

/// `DataView.prototype.setUint8(byteOffset, value)`：写入 1 字节无符号整数。
pub fn data_view_set_uint8<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    native_try!(dv_buffer_writable(vm, view));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let n = to_int32(native_try!(coerce_value_arg(vm, args, 2)));
    native_try!(write_bytes::<1, H>(vm, view, offset, [n as u8]));
    NativeResult::Ok(JsValue::undefined())
}

/// `DataView.prototype.setInt16(byteOffset, value, littleEndian)`：写入 2 字节有符号整数。
pub fn data_view_set_int16<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    native_try!(dv_buffer_writable(vm, view));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let n = to_int32(native_try!(coerce_value_arg(vm, args, 2)));
    let bytes = if is_little_endian(vm, args, 3) {
        (n as u16).to_le_bytes()
    } else {
        (n as u16).to_be_bytes()
    };
    native_try!(write_bytes::<2, H>(vm, view, offset, bytes));
    NativeResult::Ok(JsValue::undefined())
}

/// `DataView.prototype.setUint16(byteOffset, value, littleEndian)`：写入 2 字节无符号整数。
pub fn data_view_set_uint16<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    native_try!(dv_buffer_writable(vm, view));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let n = to_int32(native_try!(coerce_value_arg(vm, args, 2)));
    let bytes = if is_little_endian(vm, args, 3) {
        (n as u16).to_le_bytes()
    } else {
        (n as u16).to_be_bytes()
    };
    native_try!(write_bytes::<2, H>(vm, view, offset, bytes));
    NativeResult::Ok(JsValue::undefined())
}

/// `DataView.prototype.setInt32(byteOffset, value, littleEndian)`：写入 4 字节有符号整数。
pub fn data_view_set_int32<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    native_try!(dv_buffer_writable(vm, view));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let n = to_int32(native_try!(coerce_value_arg(vm, args, 2)));
    let bytes = if is_little_endian(vm, args, 3) { n.to_le_bytes() } else { n.to_be_bytes() };
    native_try!(write_bytes::<4, H>(vm, view, offset, bytes));
    NativeResult::Ok(JsValue::undefined())
}

/// `DataView.prototype.setUint32(byteOffset, value, littleEndian)`：写入 4 字节无符号整数。
pub fn data_view_set_uint32<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    native_try!(dv_buffer_writable(vm, view));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let n = to_int32(native_try!(coerce_value_arg(vm, args, 2)));
    let bytes = if is_little_endian(vm, args, 3) {
        (n as u32).to_le_bytes()
    } else {
        (n as u32).to_be_bytes()
    };
    native_try!(write_bytes::<4, H>(vm, view, offset, bytes));
    NativeResult::Ok(JsValue::undefined())
}

/// `DataView.prototype.setFloat32(byteOffset, value, littleEndian)`：写入单精度浮点。
pub fn data_view_set_float32<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    native_try!(dv_buffer_writable(vm, view));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let value = native_try!(coerce_value_arg(vm, args, 2)) as f32;
    let bytes = if is_little_endian(vm, args, 3) {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    };
    native_try!(write_bytes::<4, H>(vm, view, offset, bytes));
    NativeResult::Ok(JsValue::undefined())
}

/// `DataView.prototype.setFloat16(byteOffset, value, littleEndian)`：按 IEEE 754
/// binary16 舍入写入 2 字节半精度浮点（NaN 规范化由 `f64_to_f16_bits` 处理）。
pub fn data_view_set_float16<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    native_try!(dv_buffer_writable(vm, view));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let value = native_try!(coerce_value_arg(vm, args, 2));
    let bits = f64_to_f16_bits(value);
    let bytes = if is_little_endian(vm, args, 3) {
        bits.to_le_bytes()
    } else {
        bits.to_be_bytes()
    };
    native_try!(write_bytes::<2, H>(vm, view, offset, bytes));
    NativeResult::Ok(JsValue::undefined())
}

/// `DataView.prototype.setFloat64(byteOffset, value, littleEndian)`：写入双精度浮点。
pub fn data_view_set_float64<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    native_try!(dv_buffer_writable(vm, view));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let value = native_try!(coerce_value_arg(vm, args, 2));
    let bytes = if is_little_endian(vm, args, 3) {
        value.to_le_bytes()
    } else {
        value.to_be_bytes()
    };
    native_try!(write_bytes::<8, H>(vm, view, offset, bytes));
    NativeResult::Ok(JsValue::undefined())
}

/// `DataView.prototype.setBigInt64(byteOffset, value, littleEndian)`：按 ToBigInt
/// 语义接收值（Number 入参抛 TypeError），取低 64 位位模式写入 8 字节有符号整数。
///
/// 步序：品牌 → immutable 写守卫 → ToIndex(byteOffset) → ToBigInt(value)
/// → 越界 RangeError → 写。
pub fn data_view_set_big_int64<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    native_try!(dv_buffer_writable(vm, view));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let value = if args.len() > 2 { vm.reg(args[2]) } else { JsValue::undefined() };
    let b =
        native_try!(oxide_runtime_api::to_bigint_full(value, vm).map_err(|e| oxide_runtime_api::engine_error(vm, &e)));
    let low = low64(vm, b) as i64;
    let bytes = if is_little_endian(vm, args, 3) {
        low.to_le_bytes()
    } else {
        low.to_be_bytes()
    };
    native_try!(write_bytes::<8, H>(vm, view, offset, bytes));
    NativeResult::Ok(JsValue::undefined())
}

/// `DataView.prototype.setBigUint64(byteOffset, value, littleEndian)`：按 ToBigInt
/// 语义接收值（Number 入参抛 TypeError），取低 64 位位模式写入 8 字节无符号整数。
pub fn data_view_set_big_uint64<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    native_try!(dv_buffer_writable(vm, view));
    let offset = native_try!(to_index_arg(vm, args, 1));
    let value = if args.len() > 2 { vm.reg(args[2]) } else { JsValue::undefined() };
    let b =
        native_try!(oxide_runtime_api::to_bigint_full(value, vm).map_err(|e| oxide_runtime_api::engine_error(vm, &e)));
    let low = low64(vm, b);
    let bytes = if is_little_endian(vm, args, 3) {
        low.to_le_bytes()
    } else {
        low.to_be_bytes()
    };
    native_try!(write_bytes::<8, H>(vm, view, offset, bytes));
    NativeResult::Ok(JsValue::undefined())
}

/// 取 BigInt 值低 64 位位模式：与 2^64-1 掩码后恒非负且可转 u64。
fn low64<H: VmHost>(vm: &mut H, val: JsValue) -> u64 {
    let v = vm.bigint_value(val);
    (v & (BigInt::from(u64::MAX))).to_u64().unwrap_or(u64::MAX)
}

/// `DataView.prototype.toString`：校验 receiver 后返回 `[object DataView]`。
pub fn data_view_to_string<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    native_try!(get_data_view_data(vm, this_val));
    NativeResult::Ok(vm.new_string("[object DataView]"))
}

/// `DataView.prototype.buffer` getter：返回该视图所锚定的 ArrayBuffer 对象。
pub fn data_view_buffer_getter<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    NativeResult::Ok(view.buffer)
}

/// `DataView.prototype.byteOffset` getter：返回视图起始字节在 buffer 内的偏移。
/// 缓冲已 detach 或视图越界（live 长口径）→ TypeError。
pub fn data_view_byte_offset_getter<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    let store = native_try!(buffer_store(vm, view.buffer));
    native_try!(dv_view_bounds(vm, &store, view));
    NativeResult::Ok(JsValue::float(view.byte_offset as f64))
}

/// `DataView.prototype.byteLength` getter：返回视图覆盖的字节长度。
/// 缓冲已 detach 或视图越界 → TypeError；auto 视图返 live − offset 活读
/// （存储值仅构造期语义）。
pub fn data_view_byte_length_getter<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(if args.is_empty() { 0 } else { args[0] });
    let view = native_try!(get_data_view_data(vm, this_val));
    let store = native_try!(buffer_store(vm, view.buffer));
    let view_len = native_try!(dv_view_bounds(vm, &store, view));
    NativeResult::Ok(JsValue::float(view_len as f64))
}
