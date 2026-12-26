use std::hash::{Hash, Hasher};

use oxide_types::value::{JsType, JsValue};

use oxide_runtime_api::{bigint_data, same_value_zero};

/// Set/Map 的键包装：相等与哈希都按 SameValueZero 值语义：
/// - Number：数值相等——NaN 与自身相同、+0/-0 同键、int/double 表示合并；
/// - String/BigInt：内容相等——运行期构造与常量池的同内容值互为同键；
/// - Object/Function：引用相等；Symbol 按下标相同；Bool/null/undefined 按值。
#[derive(Clone, Copy, Debug)]
pub struct SetKey(pub JsValue);

impl PartialEq for SetKey {
    fn eq(&self, other: &Self) -> bool {
        same_value_zero(self.0, other.0)
    }
}

impl Eq for SetKey {}

impl Hash for SetKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let v = self.0;
        // 先写类标签再写载荷：SameValueZero 相等的值哈希必须一致，
        // 标签使跨类碰撞（合法但浪费探测）尽量不发生。
        match v.js_type() {
            // Number：规范位——NaN 经 `JsValue::float` 归一到统一位模式，
            // ±0 归 +0，int/double 混合表示经 f64 转换后一致。
            JsType::Int | JsType::Double => {
                0u8.hash(state);
                let d = if v.is_int() { v.as_int() as f64 } else { v.as_double() };
                let bits = if d == 0.0 { 0.0f64.to_bits() } else { JsValue::float(d).to_bits() };
                bits.hash(state);
            }
            // String：单元序列（rope 经扁平化缓存，幂等；单元口径与
            // same_value_zero 的内容比较同域，同值同哈希）。
            JsType::String => {
                1u8.hash(state);
                // SAFETY: 串指针在 native 调用期间存活（session 串不在调用中途释放），
                // 借出在本哈希调用内即时消费。
                unsafe { (*v.as_string_ptr()).units().as_ref().hash(state) };
            }
            // BigInt：`to_bytes_le` 规范形（零号统一 NoZero，同值同字节）。
            JsType::BigInt => {
                2u8.hash(state);
                // SAFETY: bigint box 由 VM 登记，存活至 full_reset。
                let (sign, mag) = unsafe { bigint_data(v) }.to_bytes_le();
                matches!(sign, num_bigint::Sign::Minus).hash(state);
                mag.hash(state);
            }
            // Object：引用同一性。
            JsType::Object => {
                3u8.hash(state);
                v.to_bits().hash(state);
            }
            // Symbol：符号表下标。
            JsType::Symbol => {
                4u8.hash(state);
                v.as_symbol_index().hash(state);
            }
            // Bool：值本身。
            JsType::Bool => {
                5u8.hash(state);
                v.as_bool().hash(state);
            }
            JsType::Null => 6u8.hash(state),
            JsType::Undefined => 7u8.hash(state),
        }
    }
}

pub type SetInner = indexmap::IndexSet<SetKey>;
