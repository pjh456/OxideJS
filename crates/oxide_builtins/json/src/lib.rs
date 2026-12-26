//! OxideJS JSON 内置实现：parse（递归下降解析器与 reviver）、stringify、
//! rawJSON、isRawJSON。键遍历三辅助（`walk_own_keys`、`key_si_to_js_value`、
//! `delete_own_property`）留 `oxide_builtins_core::object`，本 crate 取用。

pub mod json;
