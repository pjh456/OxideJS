//! TypedArray/DataView 载荷类型与 vtable：实现在 `oxide_builtins_typed_arrays`，
//! 入口侧经 `register_ta_vtable` 注入一次；runtime_api 的 object、atomics、
//! structured_clone 路径经 vtable 分派，对 builtins 保持零依赖。

use oxide_kernel::SharedBuffer;
use oxide_types::object::{JsObject, TypedArrayKind};
use oxide_types::value::JsValue;
use std::sync::OnceLock;

use crate::error::BuiltinError;
use crate::NativeResult;

#[derive(Clone, Copy)]
pub struct TypedArrayData {
    pub kind: TypedArrayKind,
    pub buffer: JsValue,
    pub byte_offset: usize,
    /// `length` 的两种口径：`auto_length` 为 true（构造省略长度、subarray 省略
    /// end 落于可缩放缓冲）时视图长度随底层 buffer 实时伸缩；false 时
    /// `length` 为定长，buffer 收缩只触发越界，不改长度。
    pub length: usize,
    pub auto_length: bool,
}

/// DataView 视图状态盒。`byte_length` 语义随 `length_is_auto` 分流：
/// 定长视图存静态长；auto 视图（构造时 byteLength 缺省且构造期缓冲可 resize）
/// 存构造期 live − offset 初值，活读一律现算 live − offset。
#[derive(Clone, Copy)]
pub struct DataViewData {
    pub buffer: JsValue,
    pub byte_offset: usize,
    pub byte_length: usize,
    pub length_is_auto: bool,
}

/// TypedArray 统一数值键门三态：`Ordinary` 非数字串（走普通属性路径）；
/// `NumericInvalid` 数字无效（负/分数/±Infinity/NaN/越界，含 "-0" 特例）；
/// `NumericValid` 界内整数索引（携带索引）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TaIndexGate {
    Ordinary,
    NumericInvalid,
    NumericValid(u32),
}

/// TypedArray 实现面 vtable：字段为按目标 VM 类型单态化的函数项，VM 指针以
/// `*mut ()` 传递，调用点按当前泛型实参还原（与 `NativeFnPtr` 同纪律，仅
/// `Vm` 实例化下成立）。`register_ta_vtable` 先于任何 VM 构造注入。
pub struct TaVtable {
    pub view_length: fn(*mut (), &JsObject) -> usize,
    /// 视图底层缓冲是否可缩放：ArrayBuffer 存储态 `max_byte_length` 非 0
    /// （0 即定长），SharedArrayBuffer 为 growable。Object.freeze 对可缩放
    /// 缓冲的 TypedArray 抛 TypeError。
    pub buffer_is_resizable: fn(*mut (), &JsObject) -> bool,
    pub index_gate: fn(*mut (), &JsObject, u32) -> TaIndexGate,
    pub get_data: fn(*mut (), JsValue) -> Result<TypedArrayData, JsValue>,
    pub live_length: fn(TypedArrayData) -> usize,
    pub validate: fn(*mut (), TypedArrayData, bool) -> Result<TypedArrayData, JsValue>,
    pub element_get: fn(*mut (), &JsObject, u32) -> Result<JsValue, BuiltinError>,
    pub element_define: fn(*mut (), &JsObject, u32, JsValue) -> Result<(), BuiltinError>,
    pub join: fn(*mut (), &[u8]) -> NativeResult,
    pub read_element: fn(*mut (), TypedArrayKind, &[u8], usize) -> JsValue,
    pub write_element: fn(*mut (), TypedArrayKind, &mut [u8], usize, JsValue),
    pub write_element_shared: fn(*mut (), TypedArrayKind, &SharedBuffer, usize, JsValue),
    pub element_value: fn(*mut (), TypedArrayKind, JsValue) -> Result<JsValue, JsValue>,
    pub to_integer_or_infinity: fn(*mut (), JsValue) -> Result<f64, JsValue>,
    pub proto_ptr: fn(*mut (), TypedArrayKind) -> *mut JsObject,
    pub create: fn(*mut (), TypedArrayKind, JsValue, usize, usize, bool, JsValue) -> *mut JsObject,
}

static TA_VTABLE: OnceLock<TaVtable> = OnceLock::new();

/// 注入 TypedArray vtable（幂等，首注生效）。
pub fn register_ta_vtable(vtable: TaVtable) {
    let _ = TA_VTABLE.set(vtable);
}

/// 读取 TypedArray vtable；未注入即 panic（TA 路径只在注册后的 VM 内可达）。
pub fn ta_vtable() -> &'static TaVtable {
    TA_VTABLE.get().expect("typed array vtable not registered")
}
