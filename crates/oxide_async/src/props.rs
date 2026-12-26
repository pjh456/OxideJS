//! 属性键推导与解析：JsValue 转属性键 si（整数键区间/字符串键/Symbol 键）、
//! 数组下标反解、非对象基删除与属性解析及自身属性槽查找。

use oxide_types::private_key::encode_symbol_key;

use crate::vm::Vm;

impl Vm {
    pub fn symbol_value_key(&self, idx: u32) -> u32 {
        encode_symbol_key(self.realm_id(), idx)
    }
}
