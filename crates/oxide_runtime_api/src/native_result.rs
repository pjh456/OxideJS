//! builtin native 函数的返回值：`Ok`/`Err`/`TailCall` 三态，含构造与转换辅助；
//! 另存 Array 域共享助手（`from_engine_error`、`create_new_array`、
//! `is_constructor_value`、`arraylike_get`），嵌套 crate `oxide_builtins_array`
//! 与本 crate 其余模块共用。

use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_types::object::{JsObject, MAX_DENSE_PROPS};
use oxide_types::value::JsValue;

use crate::error::create_from_text;
use crate::host::{
    HostCalls, HostErrors, HostKernel, HostProperties, HostRegisters, HostSymbols, HostValues, ProtoKind, VmHost,
};

/// 每个 builtin native 函数的返回值。
pub enum NativeResult {
    Ok(JsValue),
    Err(JsValue),
    TailCall { callee: JsValue, this: JsValue, args: Vec<JsValue> },
}

impl NativeResult {
    /// 构造成功结果，携带一个 `JsValue` 返回值。
    pub fn ok(val: JsValue) -> Self {
        Self::Ok(val)
    }

    /// 构造失败结果，携带被抛出的异常值。
    pub fn err(val: JsValue) -> Self {
        Self::Err(val)
    }

    /// 取出成功值；若为 `Err` 或 `TailCall` 则 panic。仅用于已知必然成功的场景。
    pub fn unwrap(self) -> JsValue {
        match self {
            Self::Ok(val) => val,
            Self::Err(_) => panic!("called `NativeResult::unwrap()` on an `Err` value"),
            Self::TailCall { .. } => panic!("called `NativeResult::unwrap()` on a `TailCall` value"),
        }
    }

    /// 把 `Err` 分支的错误值映射为自定义错误类型并转为 `Result`；
    /// `TailCall` 不能转换，遇到时 panic。
    pub fn map_err<E, F>(self, op: F) -> Result<JsValue, E>
    where
        F: FnOnce(JsValue) -> E,
    {
        match self {
            Self::Ok(val) => Ok(val),
            Self::Err(err) => Err(op(err)),
            Self::TailCall { .. } => panic!("TailCall cannot be converted to Result"),
        }
    }
}

/// 引擎调用边界抛出的错误恢复为原始异常值（透传），否则按错误文本构造对应 kind 的错误。
pub fn from_engine_error<H: VmHost>(vm: &mut H, err: &str) -> JsValue {
    vm.take_uncaught_value().unwrap_or_else(|| create_from_text(vm, err))
}

/// 新建长度 n 的空数组：原型取 Array.prototype，元素区按 min(n, MAX_DENSE_PROPS) 预留。
pub fn create_new_array<H: VmHost>(vm: &mut H, n: usize) -> *mut JsObject {
    let proto = vm.builtin_proto(ProtoKind::ArrayProto);
    vm.alloc_object(JsObject::new_array(
        EMPTY_SHAPE_ID,
        JsValue::from_js_object(proto),
        n.min(MAX_DENSE_PROPS),
    ))
}

/// IsConstructor 的近似判定（与 Array species 构造的检查保持一致）。
///
/// native 函数须带构造器 tag；bound 包装恒接受（target 可构造性在
/// `dispatch_new_bound` 入口复核，此处仅判值形态）。
#[inline]
pub fn is_constructor_value(c: JsValue) -> bool {
    if !c.is_object() {
        return false;
    }
    let c_obj = unsafe { &*c.as_js_object_ptr() };
    c_obj.is_function()
        && !c_obj.is_arrow()
        && !(c_obj.native_fn().is_some()
            && c_obj.type_tag != JsObject::OBJ_TYPE_CONSTRUCTOR
            && c_obj.type_tag != JsObject::OBJ_TYPE_BOUND)
}

/// 判断值是否为可调用对象（native 或字节码函数）。
pub fn is_callable(value: JsValue) -> bool {
    if !value.is_object() {
        return false;
    }
    let ptr = value.as_js_object_ptr();
    !ptr.is_null() && unsafe { &*ptr }.is_function()
}

/// 把 `call_function_sync` 返回的 `Err` 文本恢复为原始异常值；
/// 无保留的 uncaught 值时回退为普通 TypeError。
pub fn engine_error<
    H: HostCalls + HostErrors + HostKernel + HostProperties + HostRegisters + HostSymbols + HostValues,
>(
    vm: &mut H, err: &str,
) -> JsValue {
    vm.take_uncaught_value().unwrap_or_else(|| create_from_text(vm, err))
}

/// 从 arraylike 读取 index 位置元素（按规范 Get：访问器/原型链/异常完整传播）。
/// 调用方保证 `ptr` 指向存活对象（this/参数对象或本 crate 新建数组）。
#[allow(clippy::not_unsafe_ptr_arg_deref)]
#[inline(always)]
pub fn arraylike_get<H: VmHost>(vm: &mut H, ptr: *mut JsObject, i: usize) -> Result<JsValue, JsValue> {
    // 真数组密集直读快路径：无元素元信息表（记录 hole/accessor 的可选侧表，
    // 空指针判定为 O(1)）且索引在元素区内时，直接读数据槽，免每元素构造数字串
    // + 属性键转换。语义与 ordinary_get 的数组分支一致：无元素元信息表保证该
    // 索引恒为数据属性，直读数据槽与规范 Get 结果相同。
    let obj = unsafe { &*ptr };
    if obj.is_array() && obj.array_elements_meta_vec().is_none() && i < obj.array_prop_count as usize {
        return Ok(obj.get_prop_at(i));
    }
    let key_str = vm.new_string(&i.to_string());
    let key_si = vm.property_key_si(key_str);
    let recv = JsValue::from_js_object(ptr);
    match vm.ordinary_get(obj, key_si, recv) {
        Ok(v) => Ok(v),
        Err(msg) => Err(from_engine_error(vm, &msg)),
    }
}
