//! 运行时错误类型。
//!
//! [`JsErrorKind`] 对应 ECMAScript 内置错误类型；[`JsError`] 携带 kind 与消息，
//! 在引擎内作为错误值在栈间传播，可通过 `From<JsError> for String` 转成消息文本。

use thiserror::Error;

/// ECMAScript 内置错误类型。
///
/// 对应全局构造函数 `TypeError`、`RangeError`、`ReferenceError` 等，
/// `Display` 输出即为错误名字符串。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Error)]
pub enum JsErrorKind {
    #[error("TypeError")]
    TypeError,
    #[error("RangeError")]
    RangeError,
    #[error("ReferenceError")]
    ReferenceError,
    #[error("SyntaxError")]
    SyntaxError,
    #[error("Error")]
    Error,
    #[error("URIError")]
    URIError,
    #[error("EvalError")]
    EvalError,
}

/// 一个引擎运行时错误：错误类型 [`kind`](JsError::kind) + 消息文本。
///
/// `Display` 输出为 `"{kind}: {message}"` 形式，与 JS `Error#toString()` 一致。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{kind}: {message}")]
pub struct JsError {
    pub kind: JsErrorKind,
    pub message: String,
}

impl JsError {
    /// 构造 [`JsErrorKind::TypeError`]。
    pub fn type_error(msg: impl Into<String>) -> Self {
        Self::new(JsErrorKind::TypeError, msg)
    }

    /// 构造 [`JsErrorKind::RangeError`]。
    pub fn range_error(msg: impl Into<String>) -> Self {
        Self::new(JsErrorKind::RangeError, msg)
    }

    /// 构造 [`JsErrorKind::ReferenceError`]。
    pub fn reference_error(msg: impl Into<String>) -> Self {
        Self::new(JsErrorKind::ReferenceError, msg)
    }

    /// 构造 [`JsErrorKind::SyntaxError`]。
    pub fn syntax_error(msg: impl Into<String>) -> Self {
        Self::new(JsErrorKind::SyntaxError, msg)
    }

    /// 构造无特定类型的 [`JsErrorKind::Error`]。
    pub fn generic(msg: impl Into<String>) -> Self {
        Self::new(JsErrorKind::Error, msg)
    }

    /// 按指定 kind 与消息构造错误。
    pub fn new(kind: JsErrorKind, msg: impl Into<String>) -> Self {
        Self { kind, message: msg.into() }
    }
}

impl From<JsError> for String {
    fn from(value: JsError) -> Self {
        value.to_string()
    }
}

/// VM 执行错误：载荷为错误文本，`Display` 逐字节复刻迁移前的运行时文本。
///
/// 四个变体对应四种文本形态：`Flattened` 是原生调用内部展平的异常文本，
/// `Uncaught` 是逃出 run 边界的未捕获异常，`TypeError` 是强转失败的
/// `TypeError` 消息，`Internal` 是不属于任何 JS 错误 kind 的内部错误。
#[derive(Debug, Clone, PartialEq, Error)]
pub enum VmError {
    /// 原生 builtin 调用内部（`native_call_depth > 0`）展平的异常文本，原样展示。
    #[error("{0}")]
    Flattened(String),
    /// 未捕获异常逃出 run 边界，展示为 `uncaught {kind}: {message}`。
    #[error("uncaught {0}")]
    Uncaught(String),
    /// 强转失败的 `TypeError`，展示为 `TypeError: {message}`。
    #[error("TypeError: {0}")]
    TypeError(String),
    /// 内部错误（步进上限、槽位越界等），原样展示。
    #[error("{0}")]
    Internal(String),
}

impl From<&str> for VmError {
    fn from(value: &str) -> Self {
        Self::Internal(value.to_string())
    }
}

impl From<String> for VmError {
    fn from(value: String) -> Self {
        Self::Flattened(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_display_is_error_name() {
        assert_eq!(JsErrorKind::TypeError.to_string(), "TypeError");
        assert_eq!(JsErrorKind::EvalError.to_string(), "EvalError");
    }

    #[test]
    fn js_error_display_is_kind_colon_message() {
        let err = JsError::type_error("not a function");
        assert_eq!(err.to_string(), "TypeError: not a function");
        assert_eq!(String::from(JsError::generic("boom")), "Error: boom");
    }

    #[test]
    fn vm_error_variants_reproduce_runtime_text() {
        assert_eq!(VmError::Flattened("TypeError: x".into()).to_string(), "TypeError: x");
        assert_eq!(VmError::Uncaught("TypeError: x".into()).to_string(), "uncaught TypeError: x");
        assert_eq!(VmError::TypeError("x".into()).to_string(), "TypeError: x");
        assert_eq!(
            VmError::Internal("VM step limit exceeded at pc=3".into()).to_string(),
            "VM step limit exceeded at pc=3"
        );
        assert_eq!(VmError::from("plain").to_string(), "plain");
        assert_eq!(VmError::from(String::from("plain")).to_string(), "plain");
    }
}
