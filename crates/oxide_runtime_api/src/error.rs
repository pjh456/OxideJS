use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_runtime_api::{HostKernel, HostValues, ProtoKind};
use oxide_types::error::VmError;
use oxide_types::object::{JsObject, PropAttributes};
use oxide_types::value::JsValue;
use thiserror::Error;

/// 内置解析 / 校验 / 防御路径的类型化错误。
///
/// `Display` 逐字节复刻迁移前的错误文本：[`BuiltinError::Type`] 与 [`BuiltinError::Range`]
/// 带对应 kind 前缀，其余变体原样展示消息。文本通道消费方（[`create_from_text`]、
/// temporal 的 `native_engine_error`）靠前缀恢复错误对象，前缀不得漂移。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BuiltinError {
    /// 语法错误（JSON 与 Temporal ISO 解析）：原样展示消息。
    #[error("{0}")]
    Syntax(String),
    /// 类型错误：展示为 `TypeError: {0}`。
    #[error("TypeError: {0}")]
    Type(String),
    /// 范围错误：展示为 `RangeError: {0}`。
    #[error("RangeError: {0}")]
    Range(String),
    /// 已带 kind 前缀的透传文本与内部防御文本：原样展示。
    #[error("{0}")]
    Text(String),
}

impl BuiltinError {
    /// 原始消息（不含 [`BuiltinError::Type`] / [`BuiltinError::Range`] 附加的 kind 前缀），
    /// 供自行重建错误对象的边界（如 JSON.parse 的 SyntaxError）取用。
    pub fn message(&self) -> &str {
        match self {
            Self::Syntax(msg) | Self::Type(msg) | Self::Range(msg) | Self::Text(msg) => msg,
        }
    }
}

impl From<String> for BuiltinError {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

/// [`VmError`] 到 [`BuiltinError`] 的文本降级：TypeError 保 kind 前缀变体，
/// 其余变体取展平文本入 `Text`（展示逐字节一致）。
impl From<VmError> for BuiltinError {
    fn from(value: VmError) -> Self {
        match value {
            VmError::TypeError(msg) => Self::Type(msg),
            other => Self::Text(other.to_string()),
        }
    }
}

impl From<&str> for BuiltinError {
    fn from(value: &str) -> Self {
        Self::Text(value.to_string())
    }
}

impl From<BuiltinError> for String {
    fn from(value: BuiltinError) -> Self {
        value.to_string()
    }
}

/// 按错误类型名创建对应 Error 对象（message 非空时写为自身属性）。
/// 这是引擎内部构造错误的统一入口，供 VM/native 层抛错使用。
pub fn create_kind_error<H: HostKernel + HostValues>(host: &mut H, kind: &str, msg: &str) -> JsValue {
    let proto_ptr = match kind {
        "TypeError" => host.builtin_proto(ProtoKind::TypeErrorProto),
        "RangeError" => host.builtin_proto(ProtoKind::RangeErrorProto),
        "ReferenceError" => host.builtin_proto(ProtoKind::ReferenceErrorProto),
        "SyntaxError" => host.builtin_proto(ProtoKind::SyntaxErrorProto),
        "URIError" => host.builtin_proto(ProtoKind::UriErrorProto),
        "EvalError" => host.builtin_proto(ProtoKind::EvalErrorProto),
        _ => host.builtin_proto(ProtoKind::ErrorProto),
    };
    let obj = host.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::from_js_object(proto_ptr)));
    if !msg.is_empty() {
        let si_msg = host.perm_intern("message");
        let shape = host.make_shape(EMPTY_SHAPE_ID, si_msg);
        let msg_val = host.new_string(msg);
        unsafe {
            (*obj).set_shape_id(shape);
            let pos = (*obj).push_prop(msg_val);
            // message 按规范为非枚举数据属性，避免泄漏进 Object.keys/for-in/JSON。
            (*obj).set_data_meta(pos, PropAttributes::new(true, false, true));
        }
    }
    // 标记 Error 家族标签：Object.prototype.toString 据此输出 `[object Error]`。
    unsafe {
        (*obj).type_tag = JsObject::OBJ_TYPE_ERROR;
    }
    JsValue::from_js_object(obj)
}

/// 创建一个带指定 message 的 TypeError 对象。
pub fn create_type_error<H: HostKernel + HostValues>(host: &mut H, msg: &str) -> JsValue {
    create_kind_error(host, "TypeError", msg)
}

/// 创建一个带指定 message 的普通 Error 对象。
pub fn create_error<H: HostKernel + HostValues>(host: &mut H, msg: &str) -> JsValue {
    create_kind_error(host, "Error", msg)
}

/// 错误文本的 kind 前缀表：`(kind 名, 前缀)`，供文本恢复与 `define` 通道共用。
/// `Error` 排在末位，避免在匹配更具体的子类前缀之前抢先命中。
const KIND_PREFIXES: [(&str, &str); 8] = [
    ("TypeError", "TypeError: "),
    ("ReferenceError", "ReferenceError: "),
    ("RangeError", "RangeError: "),
    ("SyntaxError", "SyntaxError: "),
    ("URIError", "URIError: "),
    ("EvalError", "EvalError: "),
    ("DataCloneError", "DataCloneError: "),
    ("Error", "Error: "),
];

/// 拆分错误文本的 kind 前缀：`"RangeError: msg"` 返回 `Some(("RangeError", "msg"))`，
/// 无已知前缀返回 `None`。文本可带 `"uncaught "` 包装。
///
/// # 注意事项
/// - 仅在错误文本通道（kind 前缀约定）内使用；kind 名与创建入口的映射保持
///   单向，调用方不得据此改写原始异常值。
/// - 空消息错误的文本即裸 kind 名（如 `"uncaught RangeError"`，与
///   `String(new RangeError())` 序列化一致），按原文恢复 kind。
pub fn split_kinded(text: &str) -> Option<(&'static str, &str)> {
    let text = text.strip_prefix("uncaught ").unwrap_or(text);
    if let Some((kind, _)) = KIND_PREFIXES.iter().find(|(kind, _)| *kind == text) {
        return Some((*kind, ""));
    }
    KIND_PREFIXES
        .iter()
        .find_map(|(kind, prefix)| text.strip_prefix(prefix).map(|rest| (*kind, rest)))
}

/// 从错误文本（形如 `TypeError: msg` / `ReferenceError: msg`）解析类型前缀并创建
/// 对应 kind 的错误对象；无前缀时创建普通 Error。
///
/// # 使用场景
/// 异常传播链中错误对象被降级为文本（error_text 输出、`last_uncaught_value` 被
/// 嵌套覆盖后的兜底路径）时，据此恢复错误类型，避免全部塌缩成普通 Error。
pub fn create_from_text<H: HostKernel + HostValues>(host: &mut H, text: &str) -> JsValue {
    match split_kinded(text) {
        Some((kind, msg)) => create_kind_error(host, kind, msg),
        None => create_error(host, text.strip_prefix("uncaught ").unwrap_or(text)),
    }
}

/// 创建一个带指定 message 的 ReferenceError 对象。
pub fn create_reference_error<H: HostKernel + HostValues>(host: &mut H, msg: &str) -> JsValue {
    create_kind_error(host, "ReferenceError", msg)
}

/// 创建一个带指定 message 的 RangeError 对象。
pub fn create_range_error<H: HostKernel + HostValues>(host: &mut H, msg: &str) -> JsValue {
    create_kind_error(host, "RangeError", msg)
}

/// ToIndex 尾段（ECMA-262 §7.1.19 的截断与界检查）：NaN 归 0，向零截断，
/// 落在 `[0, hi)` 之外抛 RangeError(msg)。`hi` 为开区上界，不需上夹时传
/// `f64::INFINITY`。调用方负责把值强转成 f64（各域强转入口不同）。
#[inline]
pub fn to_index_range<H: HostKernel + HostValues>(vm: &mut H, n: f64, msg: &str, hi: f64) -> Result<usize, JsValue> {
    let integer = if n.is_nan() { 0.0 } else { n.trunc() };
    if !(0.0..hi).contains(&integer) {
        return Err(create_range_error(vm, msg));
    }
    Ok(integer as usize)
}

/// 从 `defineProperty` 通道的错误文本恢复异常对象。
///
/// 数组 length 的 `ArraySetLength` 非法值以 `"RangeError: "` 前缀标记 kind，
/// 强转期 `ToPrimitive`/`ToNumber` 失败以 `"TypeError: "` 前缀标记，两者均须保留
/// kind；其余 define 失败（非可配置收窄、不可扩展、accessor 冲突等）为无前缀
/// 文本，统一投影为 TypeError。
pub fn create_define_failure<H: HostKernel + HostValues>(host: &mut H, msg: &str) -> JsValue {
    match split_kinded(msg) {
        Some((kind, rest)) => create_kind_error(host, kind, rest),
        None => create_type_error(host, msg),
    }
}

/// 创建一个带指定 message 的 SyntaxError 对象。
pub fn create_syntax_error<H: HostKernel + HostValues>(host: &mut H, msg: &str) -> JsValue {
    create_kind_error(host, "SyntaxError", msg)
}

/// 创建一个带指定 message 的 URIError 对象。
pub fn create_uri_error<H: HostKernel + HostValues>(host: &mut H, msg: &str) -> JsValue {
    create_kind_error(host, "URIError", msg)
}
