//! OxideJS 编译期诊断：符号查找路径的类型化编译错误。
//!
//! [`CompileError`] 由 thiserror derive 生成，变体文案逐字节复刻 symbol
//! 查找原 `format!` 文案；`From<CompileError> for String` 让 `Result<_, String>`
//! 处的 `?` 传播零改动。

use thiserror::Error;

/// 符号查找路径上的编译期错误。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CompileError {
    /// 标识符在整个作用域栈上没有绑定。
    #[error("Identifier '{name}' is not defined")]
    NotDefined { name: String },
    /// 绑定存在但未初始化（块级声明点前读取）。
    #[error("Cannot access '{name}' before initialization")]
    BeforeInitialization { name: String },
    /// 其余编译期错误的兜底，文案原样透传。
    #[error("{detail}")]
    Unsupported { detail: String },
}

impl From<CompileError> for String {
    fn from(err: CompileError) -> String {
        err.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_defined_display() {
        let err = CompileError::NotDefined { name: "x".into() };
        assert_eq!(err.to_string(), "Identifier 'x' is not defined");
        assert_eq!(String::from(err), "Identifier 'x' is not defined");
    }

    #[test]
    fn before_initialization_display() {
        let err = CompileError::BeforeInitialization { name: "y".into() };
        assert_eq!(err.to_string(), "Cannot access 'y' before initialization");
    }

    #[test]
    fn unsupported_display_is_verbatim() {
        let err = CompileError::Unsupported { detail: "boom".into() };
        assert_eq!(err.to_string(), "boom");
    }
}
