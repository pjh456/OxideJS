//! 查找与有界强制转换子 trait。

use oxide_types::error::VmError;
use oxide_types::value::JsValue;

/// 查找 / 强制转换。
pub trait HostCoercion {
    fn lookup_str(&self, val: JsValue) -> Option<String>;
    fn coerce_primitive_bounded(&mut self, value: JsValue, hint: crate::ToPrimitiveHint) -> Result<JsValue, VmError>;
    fn coerce_number_bounded(&mut self, value: JsValue) -> Result<f64, VmError>;
}
