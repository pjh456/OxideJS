//! ECMAScript 对象完整强转与宿主入口：`to_object` / `to_primitive` /
//! `to_number_full` / `to_string_full` / `to_string_value_full` / `to_bigint_full` /
//! `to_string_for_string_constructor` / `to_units_full` / `abstract_eq` /
//! `to_integer_or_infinity_bounded` / `materialize_string_box`。
//!
//! 纯强转与比较（无宿主）在 `oxide_ecma_ops::coercion`，本模块经它复用。

use oxide_ecma_ops::coercion::{abstract_eq_primitives, strict_equality, to_number, to_string, ToPrimitiveHint};
use oxide_types::error::VmError;
use oxide_types::object::{JsObject, PropAttributes};
use oxide_types::private_key::make_int_key;
use oxide_types::shape::EMPTY_SHAPE_ID;
use oxide_types::value::{JsType, JsValue};

use crate::host::{HostCoercion, HostErrors, HostKernel, HostValues, ProtoKind, VmHost};
use crate::native_result::from_engine_error;

/// 把任意值转为 UTF-16 单元序列（`ToPrimitive(string hint)` 的单元口径）：
/// 字符串值直接借出单元（Flat 惰性编码、rope 扁平化）；Symbol 返回 TypeError
/// 错误；其余值经 ToString 原始值路径后 UTF-16 编码。
///
/// # 边界与前提
/// 非字符串原始值经 [`to_string`] 编码，故调用方须已排除 Symbol（§7.1.17）。
pub fn to_units_full<H: VmHost>(val: JsValue, host: &mut H) -> Result<Vec<u16>, VmError> {
    if val.is_string() {
        return Ok(host.string_units(val).into_owned());
    }
    if val.is_symbol() {
        return Err(VmError::TypeError("Cannot convert a Symbol value to a string".into()));
    }
    let prim = to_primitive(val, ToPrimitiveHint::String, host)?;
    // ToPrimitive 的基元结果可为 Symbol（toString/valueOf 返回 Symbol）：
    // ToString(Symbol) 按规范须抛 TypeError。
    if prim.is_symbol() {
        return Err(VmError::TypeError("Cannot convert a Symbol value to a string".into()));
    }
    if prim.is_string() {
        return Ok(host.string_units(prim).into_owned());
    }
    // 非字符串原始值（数字等）：先格式化再编码。
    let s = to_string(prim);
    Ok(s.encode_utf16().collect())
}

/// IsLooselyEqual(x, y) — ECMA-262 §7.2.15（`==`）。
///
/// 同类型委托严格相等；null 与 undefined 互等；BigInt/Number/String 两两
/// 转数值比较；Boolean 操作数先 ToNumber；原始值 vs Object 经 ToPrimitive
/// 强制转换后重入（Symbol 与 Object 同样触发，规范步骤 10-11）。对象路径
/// 可能调用用户 `valueOf` / `toString` / `@@toPrimitive`，因此需要 `VmHost`
/// 参数与 `Result`（回调抛出的 TypeError 以 `Err` 传播）。
pub fn abstract_eq<H: VmHost>(lhs: JsValue, rhs: JsValue, host: &mut H) -> Result<bool, VmError> {
    let tl = lhs.js_type();
    let tr = rhs.js_type();
    // [[IsHTMLDDA]] 宿主对象：宽松相等一律按 undefined 处理（B.3.4），
    // 重入 undefined 口径（undefined/null 互等、与其余类型不等）。
    if tl == JsType::Object {
        // SAFETY: Object 型 JsValue 的载荷位是存活对象的裸指针，借用即时消费。
        if unsafe { &*lhs.as_js_object_ptr() }.is_html_dda_obj() {
            return abstract_eq(JsValue::undefined(), rhs, host);
        }
    }
    if tr == JsType::Object {
        // SAFETY: 同上。
        if unsafe { &*rhs.as_js_object_ptr() }.is_html_dda_obj() {
            return abstract_eq(lhs, JsValue::undefined(), host);
        }
    }
    // 同类型 → 严格相等（含 Object/Object 指针同一）。
    if tl == tr {
        return Ok(strict_equality(lhs, rhs));
    }
    // 双侧原始值：委托原始值核心（无宿主、无异常通道）。
    if tl != JsType::Object && tr != JsType::Object {
        return Ok(abstract_eq_primitives(lhs, rhs));
    }
    // Object 与原始值：ToPrimitive 后重入。to_primitive 必返原始值，
    // 重入即收敛到原始值核心，与单次委托等价。
    match (tl, tr) {
        (
            JsType::Object,
            JsType::Int | JsType::Double | JsType::String | JsType::BigInt | JsType::Symbol | JsType::Bool,
        ) => {
            let rhs = if tr == JsType::Bool {
                // Boolean 先 ToNumber（int(0/1) 轻量编码），与原始值核心
                // 的 Boolean 重入口径一致。
                JsValue::int(rhs.as_bool() as i32)
            } else {
                rhs
            };
            let prim = to_primitive(lhs, ToPrimitiveHint::Number, host)?;
            abstract_eq(prim, rhs, host)
        }
        (
            JsType::Int | JsType::Double | JsType::String | JsType::BigInt | JsType::Symbol | JsType::Bool,
            JsType::Object,
        ) => {
            let lhs = if tl == JsType::Bool {
                // 同上。
                JsValue::int(lhs.as_bool() as i32)
            } else {
                lhs
            };
            let prim = to_primitive(rhs, ToPrimitiveHint::Number, host)?;
            abstract_eq(lhs, prim, host)
        }
        // 其余组合不相等（含 null/undefined 与其它类型；Object/Object 已由同类型分支处理）。
        _ => Ok(false),
    }
}

/// ToIntegerOrInfinity 的 builtins 版本：对象经 ToPrimitive(number) 后取整，
/// NaN/±0 → 0，±Inf 保留；转换异常向上传播。
pub fn to_integer_or_infinity_bounded<H: VmHost>(vm: &mut H, val: JsValue) -> Result<f64, JsValue> {
    let n = match vm.coerce_number_bounded(val) {
        Ok(v) => v,
        Err(msg) => return Err(from_engine_error(vm, &msg.to_string())),
    };
    Ok(if n.is_nan() || n == 0.0 { 0.0 } else { n.trunc() })
}

/// 把 String 盒的规范固有属性面物化为普通 shape 属性：被包串写入
/// `boxed_value` 载荷，字符索引 0..len-1（writable:false / enumerable:true /
/// configurable:false）与 `length`（writable:false / enumerable:false /
/// configurable:false）逐键 shape 转换后落属性区。
///
/// 物化后 String exotic 的 [[Get]]/[[Has]]/[[Set]]/[[DefineOwnProperty]]/
/// [[Delete]]/枚举语义由既有属性机制承担：写失败静默（sloppy）/抛错
/// （strict）、同值重定义放行与异值重定义抛 TypeError、delete 返 false，
/// 与 exotic 定义逐条同值，VM 属性派发面零特判。
///
/// # 步骤
/// 1. 整串单元序列落地（借用结束），`boxed_value` 记被包串
/// 2. 逐单元：整数键 shape 转换 → 单单元串落槽 → 索引属性 meta
/// 3. `length` 键 shape 转换 → 单元数落槽 → length 属性 meta
///
/// # 边界与前提
/// - 调用时对象须为刚分配的空盒（EMPTY_SHAPE_ID、无属性），构造点唯一入口
/// - 长串构造成本与单元数线性（每键一次 shape 转换 + 单单元串），
///   ASCII 单元命中 perm 静态表免 session 分配
///
/// # 副作用
/// - 修改对象 shape 链、属性区与 generation；单单元串/整串进 session 字符串区
pub fn materialize_string_box<H: HostKernel + HostValues>(host: &mut H, obj: &mut JsObject, str_val: JsValue) {
    let units = host.string_units(str_val).into_owned();
    let len = units.len();
    obj.set_boxed_value(str_val);
    for (i, &unit) in units.iter().enumerate() {
        let shape_id = host.make_shape(obj.shape_id(), make_int_key(i as u32));
        obj.set_shape_id(shape_id);
        let ch = host.single_unit(unit).unwrap_or_else(|| host.new_string_units(&[unit]));
        obj.push_prop(ch);
        obj.set_data_meta(i as u32, PropAttributes::new(false, true, false));
    }
    let length_si = host.perm_intern("length");
    let shape_id = host.make_shape(obj.shape_id(), length_si);
    obj.set_shape_id(shape_id);
    obj.push_prop(JsValue::int(len as i32));
    obj.set_data_meta(len as u32, PropAttributes::new(false, false, false));
    obj.bump_generation();
}

/// ToObject（ECMA-262 §7.1.13）：null/undefined 抛 TypeError，其余原始值包装为对应包装对象。
///
/// 包装对象按类型选择原型（String/Number/Boolean 原型或默认 Object 原型）；
/// 被包基元写入对象专属载荷字段，不占命名属性区。字符串盒经
/// [`materialize_string_box`] 同步物化字符索引与 length 固有属性面。
pub fn to_object<H: HostErrors + HostKernel + HostValues>(val: JsValue, host: &mut H) -> Result<JsValue, VmError> {
    if val.is_object() {
        return Ok(val);
    }
    if val.is_null() || val.is_undefined() {
        return Err(VmError::TypeError("Cannot convert null or undefined to object".into()));
    }
    let (proto_ptr, type_tag) = if val.is_string() {
        (host.builtin_proto(ProtoKind::StringProto), JsObject::OBJ_TYPE_STRING_OBJ)
    } else if val.is_int() || val.is_double() {
        (host.builtin_proto(ProtoKind::NumberProto), JsObject::OBJ_TYPE_NUMBER_OBJ)
    } else if val.is_bool() {
        (host.builtin_proto(ProtoKind::BooleanProto), JsObject::OBJ_TYPE_BOOLEAN_OBJ)
    } else if val.is_bigint() {
        (host.builtin_proto(ProtoKind::BigIntProto), JsObject::OBJ_TYPE_PLAIN)
    } else if val.is_symbol() {
        (host.builtin_proto(ProtoKind::SymbolProto), JsObject::OBJ_TYPE_SYMBOL_OBJ)
    } else {
        (host.builtin_proto(ProtoKind::ObjectProto), JsObject::OBJ_TYPE_PLAIN)
    };
    let proto_val = JsValue::from_js_object(proto_ptr);
    let obj = host.alloc_object(JsObject::new_empty(EMPTY_SHAPE_ID, proto_val));
    let obj_val = JsValue::from_js_object(obj);
    let obj_ref = unsafe { &mut *obj };
    obj_ref.type_tag = type_tag;
    if val.is_string() {
        materialize_string_box(host, obj_ref, val);
    } else {
        obj_ref.set_boxed_value(val);
    }
    Ok(obj_val)
}

/// ToPrimitive(input, hint) per ECMA-262 §7.1.1.
///
/// 原始值原样通过。对象经 VM 的 `coerce_primitive_bounded` 强制转换——先查询
/// `obj[Symbol.toPrimitive]`，否则按 hint 顺序运行 OrdinaryToPrimitive
/// （valueOf/toString）。对象路径集中在单处，避免在此重复 OrdinaryToPrimitive。
pub fn to_primitive<H: HostCoercion>(val: JsValue, hint: ToPrimitiveHint, host: &mut H) -> Result<JsValue, VmError> {
    if !val.is_object() {
        return Ok(val);
    }
    host.coerce_primitive_bounded(val, hint)
}

/// 带完整对象强制转换的 ToNumber(input)：对象经 ToPrimitive（number hint）
/// 处理；Symbol 值按规范抛 TypeError。
pub fn to_number_full<H: HostCoercion + HostErrors>(val: JsValue, host: &mut H) -> Result<f64, VmError> {
    let primitive = to_primitive(val, ToPrimitiveHint::Number, host)?;
    if primitive.is_symbol() {
        return Err(VmError::TypeError("Cannot convert a Symbol value to a number".into()));
    }
    Ok(to_number(primitive))
}

/// 带完整对象强制转换的 ToString(input)：对象经 ToPrimitive（string hint）处理；
/// Symbol 值按规范（§7.1.17）抛 TypeError。
pub fn to_string_full<H: HostCoercion + HostErrors>(val: JsValue, host: &mut H) -> Result<String, VmError> {
    let primitive = to_primitive(val, ToPrimitiveHint::String, host)?;
    if primitive.is_symbol() {
        return Err(VmError::TypeError("Cannot convert a Symbol value to a string".into()));
    }
    Ok(to_string(primitive))
}

/// ToPrimitive(string hint) 完整转换并返回字符串*值*：字符串值原样返回（载荷
/// 形态保留，非 Flat 不 lossy）；Symbol 返回 TypeError；其余值经 ToString 后
/// 以新字符串值返回（非 Flat 源的转换结果落良形 Flat）。
pub fn to_string_value_full<H: VmHost>(val: JsValue, host: &mut H) -> Result<JsValue, VmError> {
    if val.is_string() {
        return Ok(val);
    }
    let primitive = to_primitive(val, ToPrimitiveHint::String, host)?;
    if primitive.is_symbol() {
        return Err(VmError::TypeError("Cannot convert a Symbol value to a string".into()));
    }
    if primitive.is_string() {
        return Ok(primitive);
    }
    Ok(host.new_string_owned(to_string(primitive)))
}

/// 带完整对象强制转换的 ToBigInt(input)（§7.1.14）：BigInt 原样；Boolean → 0/1；
/// String 走 StringToBigInt；Number/Symbol/undefined/null → TypeError；对象经
/// ToPrimitive（default hint）后递归处理。
pub fn to_bigint_full<H: VmHost>(val: JsValue, host: &mut H) -> Result<JsValue, VmError> {
    let primitive = to_primitive(val, ToPrimitiveHint::Default, host)?;
    if primitive.is_bigint() {
        return Ok(primitive);
    }
    if primitive.is_bool() {
        let v = if primitive.as_bool() { 1 } else { 0 };
        return Ok(host.new_bigint(num_bigint::BigInt::from(v)));
    }
    if primitive.is_int() || primitive.is_double() {
        return Err(VmError::TypeError("Cannot convert a Number value to a BigInt".into()));
    }
    if primitive.is_string() {
        return string_to_bigint_full(host, &to_string(primitive));
    }
    // undefined / null / symbol。
    Err(VmError::TypeError("Cannot convert value to a BigInt".into()))
}

/// StringToBigInt（§7.1.14 步骤）：去首尾空白，可选 +/- 号与 0x/0o/0b 前缀；
/// 空串 → 0n；非法 → SyntaxError。
fn string_to_bigint_full<H: VmHost>(host: &mut H, s: &str) -> Result<JsValue, VmError> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(host.new_bigint(num_bigint::BigInt::from(0)));
    }
    let (neg, rest) = if let Some(r) = trimmed.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix('+') {
        (false, r)
    } else {
        (false, trimmed)
    };
    // StringIntegerLiteral：符号只允许出现在纯十进制前；0x/0o/0b 前缀前带
    // +/-（如 "-0x1"）属于非法语法。
    let (radix, digits) = if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        if neg {
            return Err(VmError::Internal(
                host.error_message_text("SyntaxError", "Cannot convert string to BigInt: invalid integer literal"),
            ));
        }
        (16u32, hex)
    } else if let Some(oct) = rest.strip_prefix("0o").or_else(|| rest.strip_prefix("0O")) {
        if neg {
            return Err(VmError::Internal(
                host.error_message_text("SyntaxError", "Cannot convert string to BigInt: invalid integer literal"),
            ));
        }
        (8u32, oct)
    } else if let Some(bin) = rest.strip_prefix("0b").or_else(|| rest.strip_prefix("0B")) {
        if neg {
            return Err(VmError::Internal(
                host.error_message_text("SyntaxError", "Cannot convert string to BigInt: invalid integer literal"),
            ));
        }
        (2u32, bin)
    } else {
        (10u32, rest)
    };
    if digits.is_empty() {
        return Err(VmError::Internal(
            host.error_message_text("SyntaxError", "Cannot convert string to a BigInt: invalid integer literal"),
        ));
    }
    // StringIntegerLiteral 四种基数语法均不含数字分隔符；parse_bytes 会接受
    // 下划线，故先显式拒绝。
    if digits.contains('_') {
        return Err(VmError::Internal(
            host.error_message_text("SyntaxError", "Cannot convert string to a BigInt: invalid integer literal"),
        ));
    }
    let m = num_bigint::BigInt::parse_bytes(digits.as_bytes(), radix).ok_or_else(|| {
        VmError::Internal(
            host.error_message_text("SyntaxError", "Cannot convert string to BigInt: invalid integer literal"),
        )
    })?;
    Ok(host.new_bigint(if neg { -m } else { m }))
}

/// `String()` 构造器的字符串转换（§21.1.1.1）：原始 Symbol 值返回描述串
/// `Symbol(desc)`（步骤 2a）；其余走完整 ToString（步骤 3）——装箱 Symbol 的
/// ToPrimitive 返回 Symbol 本体，ToString 抛 TypeError。
pub fn to_string_for_string_constructor<H: VmHost>(val: JsValue, host: &mut H) -> Result<String, VmError> {
    // 原始 Symbol：步骤 2a，SymbolDescriptiveString（不经 ToString）。
    // 描述表按 realm 内局部下标索引，取局部下标（realm 0 与全载荷一致）。
    if val.is_symbol() {
        let desc = host.symbol_description(val.as_symbol_local_index()).unwrap_or_default();
        return Ok(format!("Symbol({desc})"));
    }
    // 步骤 3：ToString。装箱 Symbol 经 ToPrimitive 得 Symbol 本体，ToString 抛 TypeError。
    let primitive = to_primitive(val, ToPrimitiveHint::String, host)?;
    if primitive.is_symbol() {
        return Err(VmError::TypeError("Cannot convert a Symbol value to a string".into()));
    }
    Ok(to_string(primitive))
}
