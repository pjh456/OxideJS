//! 对象分配、字符串创建与 BigInt 值子 trait。

use oxide_types::object::JsObject;
use oxide_types::value::JsValue;

/// 对象分配 / 字符串创建 / BigInt 值。
pub trait HostValues {
    fn alloc_object(&mut self, obj: JsObject) -> *mut JsObject;
    fn new_string(&mut self, s: &str) -> JsValue;
    /// move 接收 `String` 创建会话字符串，避免一次整串克隆。
    fn new_string_owned(&mut self, s: String) -> JsValue;
    /// 有限 double 转串，带十六槽 last-value 缓存：命中返回已登记为 GC 根的
    /// session 串，miss 走原数值转串链并写槽。
    ///
    /// # 注意事项
    /// - 非有限值（NaN/±Infinity）走永久常量表，不进槽。
    /// - `full_reset` 在 session 串释放前清空槽；轻量 `reset` 保留槽
    ///   （session 串跨 eval 存活，缓存串仍有效）。
    fn number_to_string_cached(&mut self, d: f64) -> JsValue;
    /// 取 ASCII 单字符的永久字符串值：命中返回共享 perm 串（零分配、可指针
    /// 短路比较），非 ASCII 返回 `None` 由调用方回落普通字符串创建。
    ///
    /// # 注意事项
    /// `&self` 可借用期调用；`None` 回落 `new_string` 是 `&mut` 路径，须先结束
    /// 本次 `&self` 借用（返回值即时消费即可）。
    fn single_char(&self, ch: char) -> Option<JsValue> {
        if ch.is_ascii() {
            Some(JsValue::string(oxide_types::string_forge::single_char_ptr(ch as u8)))
        } else {
            None
        }
    }
    /// 借出字符串值的 UTF-16 单元序列（Flat 惰性编码 / FlatU16 直接借用 /
    /// Cons 扁平化缓存），生命周期绑定到 `&self` 借用。调用方须保证
    /// `val` 为字符串值。
    fn string_units(&self, val: JsValue) -> std::borrow::Cow<'_, [u16]>;
    /// 取单单元的永久字符串值：ASCII 单元命中共享 perm 串（零分配、可指针
    /// 短路），非 ASCII 返回 `None` 由调用方回落单元创建。
    fn single_unit(&self, u: u16) -> Option<JsValue> {
        if u < 0x80 {
            Some(JsValue::string(oxide_types::string_forge::single_char_ptr(u as u8)))
        } else {
            None
        }
    }
    /// 以单元序列创建会话字符串（智能路由：含孤立 surrogate 落 FlatU16）。
    fn new_string_units(&mut self, units: &[u16]) -> JsValue;
    /// 同 `new_string_units`，以 owned 单元序列接收，避免一次克隆。
    fn new_string_units_owned(&mut self, units: Vec<u16>) -> JsValue;
    /// 分配 BigInt 值（num_bigint::BigInt box 登记到 VM，返回携带指针的 `JsValue`）。
    fn new_bigint(&mut self, v: num_bigint::BigInt) -> JsValue;
    /// 读取 BigInt 值；调用方须保证 `val.is_bigint()`。
    fn bigint_value(&mut self, val: JsValue) -> &num_bigint::BigInt;
}
