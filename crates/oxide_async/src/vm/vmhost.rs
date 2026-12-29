//! `oxide_runtime_api` 能力子 trait 委托实现：宿主接口各项委托到 `Vm` 同名固有方法。

use std::ffi::c_void;
use std::sync::Arc;

use oxide_builtins_host::event_target::ListenerEntry;
use oxide_builtins_host::host::HostError;
use oxide_builtins_host::message_value::MessageValue;
use oxide_kernel::KernelCore;
use oxide_kernel::SharedBuffer;
use oxide_runtime_api::module_ns::{ns_table_ptr, ModuleNsOrigin};
use oxide_runtime_api::{
    to_string, EvalCallForm, HostCalls, HostKernel, HostProperties, ModuleEvalState, ProtoKind, ShapeNode,
};
use oxide_types::error::VmError;
use oxide_types::mem::P;
use oxide_types::object::{Cell, JsObject, PropAttributes};
use oxide_types::value::JsValue;

use super::{ModuleRecord, ModuleStatus, Vm};
use crate::PropOps;

impl oxide_runtime_api::HostRegisters for Vm {
    fn reg(&self, idx: u8) -> JsValue {
        self.reg(idx)
    }
    fn set_reg(&mut self, idx: u8, val: JsValue) {
        self.set_reg(idx, val);
    }
    fn native_overflow_count(&self) -> usize {
        self.native_overflow_count
    }
    fn native_overflow_at(&self, i: usize) -> JsValue {
        self.spill_stack[self.native_overflow_base + i]
    }
    fn constructing_native(&self) -> bool {
        self.constructing_native
    }
}

impl oxide_runtime_api::HostValues for Vm {
    fn alloc_object(&mut self, obj: JsObject) -> *mut JsObject {
        self.alloc_object(obj)
    }
    fn new_string(&mut self, s: &str) -> JsValue {
        self.new_string(s)
    }
    fn new_string_owned(&mut self, s: String) -> JsValue {
        Vm::new_string_owned(self, s)
    }
    fn number_to_string_cached(&mut self, d: f64) -> JsValue {
        Vm::number_to_string_cached(self, d)
    }
    fn new_bigint(&mut self, v: num_bigint::BigInt) -> JsValue {
        Vm::new_bigint(self, v)
    }
    fn bigint_value(&mut self, val: JsValue) -> &num_bigint::BigInt {
        Vm::bigint_value(self, val)
    }
    fn string_units(&self, val: JsValue) -> std::borrow::Cow<'_, [u16]> {
        // SAFETY: 调用方保证 val 为字符串值。perm 串由内核持有永不释放；session
        // 串仅经 &mut self 路径（new_string/GC）释放，&self 借用期间编译器强制
        // 不存在 &mut 存续，字符串不会在借用期内回收。
        unsafe { (*val.as_string_ptr()).units() }
    }
    fn new_string_units(&mut self, units: &[u16]) -> JsValue {
        Vm::new_string_units(self, units)
    }
    fn new_string_units_owned(&mut self, units: Vec<u16>) -> JsValue {
        Vm::new_string_units_owned(self, units)
    }
}

/// ProtoKind → BuiltinWorld 字段单表：每行一个 match 臂，`builtin_proto`
/// 与后续读取面共用本表；新增内建读取面只在表内追加行。
macro_rules! proto_kind_table {
    ($kind:expr, $world:expr) => {
        match $kind {
            ProtoKind::ObjectProto => &$world.object_proto,
            ProtoKind::ArrayProto => &$world.array_proto,
            ProtoKind::FunctionProto => &$world.function_proto,
            ProtoKind::StringProto => &$world.string_proto,
            ProtoKind::NumberProto => &$world.number_proto,
            ProtoKind::BooleanProto => &$world.boolean_proto,
            ProtoKind::SymbolProto => &$world.symbol_proto,
            ProtoKind::BigIntProto => &$world.bigint_proto,
            ProtoKind::ErrorProto => &$world.error_proto,
            ProtoKind::TypeErrorProto => &$world.type_error_proto,
            ProtoKind::ReferenceErrorProto => &$world.reference_error_proto,
            ProtoKind::RangeErrorProto => &$world.range_error_proto,
            ProtoKind::SyntaxErrorProto => &$world.syntax_error_proto,
            ProtoKind::UriErrorProto => &$world.uri_error_proto,
            ProtoKind::EvalErrorProto => &$world.eval_error_proto,
            ProtoKind::SuppressedErrorProto => &$world.suppressed_error_proto,
            ProtoKind::DateProto => &$world.date_proto,
            ProtoKind::SetProto => &$world.set_proto,
            ProtoKind::MapProto => &$world.map_proto,
            ProtoKind::RegExpProto => &$world.regexp_proto,
            ProtoKind::ArrayBufferProto => &$world.array_buffer_proto,
            ProtoKind::SharedArrayBufferProto => &$world.shared_array_buffer_proto,
            ProtoKind::DataViewProto => &$world.data_view_proto,
            ProtoKind::TypedArrayProto => &$world.typed_array_proto,
            ProtoKind::Int8ArrayProto => &$world.int8array_proto,
            ProtoKind::Uint8ArrayProto => &$world.uint8array_proto,
            ProtoKind::Uint8ClampedArrayProto => &$world.uint8clampedarray_proto,
            ProtoKind::Int16ArrayProto => &$world.int16array_proto,
            ProtoKind::Uint16ArrayProto => &$world.uint16array_proto,
            ProtoKind::Int32ArrayProto => &$world.int32array_proto,
            ProtoKind::Uint32ArrayProto => &$world.uint32array_proto,
            ProtoKind::Float32ArrayProto => &$world.float32array_proto,
            ProtoKind::Float64ArrayProto => &$world.float64array_proto,
            ProtoKind::BigInt64ArrayProto => &$world.bigint64array_proto,
            ProtoKind::BigUint64ArrayProto => &$world.biguint64array_proto,
            ProtoKind::InstantProto => &$world.instant_proto,
            ProtoKind::PlainDateProto => &$world.plain_date_proto,
            ProtoKind::PlainTimeProto => &$world.plain_time_proto,
            ProtoKind::DurationProto => &$world.duration_proto,
            ProtoKind::ZonedDateTimeProto => &$world.zoned_date_time_proto,
            ProtoKind::PlainDateTimeProto => &$world.plain_date_time_proto,
            ProtoKind::PlainMonthDayProto => &$world.plain_month_day_proto,
            ProtoKind::PlainYearMonthProto => &$world.plain_year_month_proto,
            ProtoKind::IteratorProto => &$world.iterator_proto,
            ProtoKind::ArrayIteratorProto => &$world.array_iterator_proto,
            ProtoKind::MapIteratorProto => &$world.map_iterator_proto,
            ProtoKind::SetIteratorProto => &$world.set_iterator_proto,
            ProtoKind::StringIteratorProto => &$world.string_iterator_proto,
            ProtoKind::RegExpStringIteratorProto => &$world.regexp_string_iterator_proto,
            ProtoKind::IteratorHelperProto => &$world.iterator_helper_proto,
            ProtoKind::DisposableStackProto => &$world.disposable_stack_proto,
            ProtoKind::AsyncDisposableStackProto => &$world.async_disposable_stack_proto,
            ProtoKind::RegExpConstructor => &$world.regexp_constructor,
            ProtoKind::ArrayBufferConstructor => &$world.array_buffer_constructor,
            ProtoKind::SharedArrayBufferConstructor => &$world.shared_array_buffer_constructor,
            ProtoKind::Int8ArrayConstructor => &$world.int8array_constructor,
            ProtoKind::Uint8ArrayConstructor => &$world.uint8array_constructor,
            ProtoKind::Uint8ClampedArrayConstructor => &$world.uint8clampedarray_constructor,
            ProtoKind::Int16ArrayConstructor => &$world.int16array_constructor,
            ProtoKind::Uint16ArrayConstructor => &$world.uint16array_constructor,
            ProtoKind::Int32ArrayConstructor => &$world.int32array_constructor,
            ProtoKind::Uint32ArrayConstructor => &$world.uint32array_constructor,
            ProtoKind::Float32ArrayConstructor => &$world.float32array_constructor,
            ProtoKind::Float64ArrayConstructor => &$world.float64array_constructor,
            ProtoKind::BigInt64ArrayConstructor => &$world.bigint64array_constructor,
            ProtoKind::BigUint64ArrayConstructor => &$world.biguint64array_constructor,
            ProtoKind::MessagePortProto => &$world.message_port_proto,
            ProtoKind::BroadcastChannelProto => &$world.broadcast_channel_proto,
            ProtoKind::EventProto => &$world.event_proto,
            ProtoKind::MessageEventProto => &$world.message_event_proto,
            ProtoKind::ErrorEventProto => &$world.error_event_proto,
            ProtoKind::CustomEventProto => &$world.custom_event_proto,
            ProtoKind::NumberFormatConstructor => &$world.number_format_constructor,
            ProtoKind::NumberFormatProto => &$world.number_format_proto,
            ProtoKind::DateTimeFormatConstructor => &$world.date_time_format_constructor,
            ProtoKind::DateTimeFormatProto => &$world.date_time_format_proto,
            ProtoKind::CollatorConstructor => &$world.collator_constructor,
            ProtoKind::CollatorProto => &$world.collator_proto,
            ProtoKind::PluralRulesConstructor => &$world.plural_rules_constructor,
            ProtoKind::PluralRulesProto => &$world.plural_rules_proto,
            ProtoKind::ListFormatConstructor => &$world.list_format_constructor,
            ProtoKind::ListFormatProto => &$world.list_format_proto,
            ProtoKind::RelativeTimeFormatConstructor => &$world.relative_time_format_constructor,
            ProtoKind::RelativeTimeFormatProto => &$world.relative_time_format_proto,
            ProtoKind::DisplayNamesConstructor => &$world.display_names_constructor,
            ProtoKind::DisplayNamesProto => &$world.display_names_proto,
            ProtoKind::SegmenterConstructor => &$world.segmenter_constructor,
            ProtoKind::SegmenterProto => &$world.segmenter_proto,
            ProtoKind::LocaleConstructor => &$world.locale_constructor,
            ProtoKind::LocaleProto => &$world.locale_proto,
            ProtoKind::DurationFormatConstructor => &$world.duration_format_constructor,
            ProtoKind::DurationFormatProto => &$world.duration_format_proto,
        }
    };
}

impl oxide_runtime_api::HostKernel for Vm {
    fn perm_intern(&self, s: &str) -> u32 {
        self.kernel_core.perm_interner().intern(s).0
    }
    fn perm_lookup(&self, si: u32) -> Option<&str> {
        self.kernel_core.perm_interner().lookup(si)
    }
    fn make_shape(&self, parent: u32, prop_si: u32) -> u32 {
        self.kernel_core.shape_forge().make_shape(parent, prop_si)
    }
    fn lookup_position(&self, shape_id: u32, prop_si: u32) -> Option<u32> {
        self.kernel_core.shape_forge().lookup_position(shape_id, prop_si)
    }
    fn get_shape(&self, id: u32) -> Option<ShapeNode> {
        self.kernel_core.shape_forge().get_shape(id).map(|s| ShapeNode {
            id: s.id,
            property_name: s.property_name,
            parent: s.parent,
            depth: s.depth,
        })
    }
    fn perm_interner_ptr(&self) -> *const c_void {
        Arc::as_ptr(self.kernel_core.perm_interner()) as *const c_void
    }
    fn shape_forge_ptr(&self) -> *const c_void {
        Arc::as_ptr(self.kernel_core.shape_forge()) as *const c_void
    }
    fn builtin_proto(&self, kind: ProtoKind) -> *mut JsObject {
        // session 守卫存活至方法返回：world 借用不跨语句长存。
        let session = self.session();
        let world = session.builtin_world();
        let p = proto_kind_table!(kind, world);
        P::as_ptr(p) as *mut JsObject
    }
    fn string_default_iterator(&self) -> *const JsObject {
        let session = self.session();
        session.builtin_world().string_default_iterator.get()
    }
    fn global_object(&self) -> P<JsObject> {
        let session = self.session();
        session.global_object().clone()
    }
    fn kernel_core(&self) -> Arc<KernelCore> {
        Arc::clone(self.kernel_core())
    }
}

impl oxide_runtime_api::HostProperties for Vm {
    fn property_key_si(&mut self, val: JsValue) -> u32 {
        // 对象键转换（to_string_full）失败时降级为空键：本 trait 路径供不传播
        // 键转换异常的内置站点（Object defineProperty/fromEntries/hasOwn、
        // 数值串内部键等）使用；按规范须传播异常的站点用返回 Result 的
        // `to_property_key_si`，转换异常原样保留。
        PropOps::property_key_si(self, val).unwrap_or_else(|_| self.kernel_core.perm_interner().intern("").0)
    }
    fn to_property_key_si(&mut self, val: JsValue) -> Result<u32, VmError> {
        // ToPropertyKey 完整路径：转换异常（对象 ToPrimitive 抛错 / Symbol 处理）
        // 原样返回，供需传播异常的 builtins（groupBy / __defineGetter__ 等）使用。
        PropOps::property_key_si(self, val)
    }
    fn string_key_si(&mut self, s: &str) -> u32 {
        // 与运行时字符串键同口径：含 FFFD 的键文本按 encode_key 形态入键空间
        // （FFFD 键的 JSON.parse 键与字面量/拼接构造的运行时键身份一致）。
        self.string_key_text(s)
    }
    fn resolve_property(&self, obj: &JsObject, prop_name_si: u32) -> Option<JsValue> {
        PropOps::resolve_property(self, obj, prop_name_si)
    }
    fn has_property(&mut self, obj: &JsObject, prop_name_si: u32) -> Result<bool, VmError> {
        PropOps::has_property(self, obj, prop_name_si)
    }
    fn get_own_property_slot(&self, obj: &JsObject, prop_name_si: u32) -> Option<u32> {
        PropOps::get_own_property_slot(self, obj, prop_name_si)
    }
    fn arguments_mapping_alive(&self, state: &oxide_types::arguments_map::ArgumentsMapState) -> bool {
        PropOps::arguments_mapping_alive(self, state)
    }
    fn is_top_frame(&self, frame_depth: u32) -> bool {
        PropOps::is_top_frame(self, frame_depth)
    }
    fn ordinary_get(&mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue) -> Result<JsValue, VmError> {
        PropOps::ordinary_get(self, obj, prop_name_si, receiver)
    }
    fn ordinary_set(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, strict: bool,
    ) -> Result<(), VmError> {
        // builtin 调用边界：写失败返回格式化 Err，不就地展开（见 ordinary_set_builtin）。
        PropOps::ordinary_set_builtin(self, obj, prop_name_si, val, receiver, strict)
    }
    fn proxy_set_via_receiver(
        &mut self, receiver: &JsObject, prop_name_si: u32, val: JsValue,
    ) -> Result<bool, VmError> {
        // receiver 数据分支 consult：sloppy 口径（访问器 / 不可写数据静默返
        // false，不抛错），供 Reflect.set 的 receiver 臂投影为 false。
        PropOps::proxy_set_via_receiver(self, receiver, prop_name_si, val, false, false)
    }
    fn proxy_call_trap(
        &mut self, proxy: &JsObject, trap_name_si: u32, args: &[JsValue],
    ) -> Result<Option<JsValue>, VmError> {
        <Vm as PropOps>::call_trap(self, proxy, trap_name_si, args)
    }
    fn proxy_trap_bool_result(&self, result: JsValue, trap_name: &str) -> Result<bool, VmError> {
        <Vm as PropOps>::trap_bool_result(result, trap_name)
    }
    fn get_prototype_of(&mut self, obj: &JsObject) -> Result<JsValue, VmError> {
        if !obj.is_proxy_obj() {
            return Ok(obj.proto());
        }
        // 代理路径：getPrototypeOf trap（实参 target），缺失落穿 target 的
        // [[GetPrototypeOf]]（target 自身为代理时经递归再路由）。
        let target = oxide_builtins_core::proxy::proxy_state_ref(obj).expect("状态盒").target;
        match <Vm as PropOps>::call_trap(self, obj, self.perm_intern("getPrototypeOf"), &[target])? {
            Some(result) => {
                // 返值须为对象或 null（规范 10.5.3.1），否则 TypeError。
                if !result.is_object() && !result.is_null() {
                    return Err(VmError::TypeError(
                        "a [[GetPrototypeOf]] trap returned a non-object and non-null value".to_string(),
                    ));
                }
                // 不变量：target 不可扩展时，trap 结果须与 target 的
                // [[GetPrototypeOf]] 结果 SameValue（规范 10.5.1 步 9-12）。
                if !self.is_extensible(unsafe { &*target.as_js_object_ptr() })? {
                    // SAFETY: target 由构造器校验为非空对象指针。
                    let target_proto = self.get_prototype_of(unsafe { &*target.as_js_object_ptr() })?;
                    if !oxide_runtime_api::same_value(result, target_proto) {
                        return Err(VmError::TypeError(
                            "a [[GetPrototypeOf]] trap returned a value different from the non-extensible target's prototype"
                                .to_string(),
                        ));
                    }
                }
                Ok(result)
            }
            // SAFETY: target 由构造器校验为非空对象指针。
            None => self.get_prototype_of(unsafe { &*target.as_js_object_ptr() }),
        }
    }
    fn set_prototype_of(&mut self, obj: &mut JsObject, proto: JsValue) -> Result<bool, VmError> {
        if !obj.is_proxy_obj() {
            // OrdinarySetPrototypeOf 步 2-4：新旧 SameValue 直接成功；不可扩展
            // 且新旧不同返回 false。
            if !obj.is_extensible() && obj.proto() != proto {
                return Ok(false);
            }
            return match obj.set_proto(proto) {
                Ok(()) => Ok(true),
                // 成环（新原型已在原型链上）：规范返回 false，非错误。
                Err("cyclic __proto__ value") => Ok(false),
                Err(msg) => Err(VmError::Flattened(oxide_runtime_api::format_error_message("TypeError", msg))),
            };
        }
        // 代理路径：setPrototypeOf trap（实参 target、newProto），缺失落穿 target
        // 的 [[SetPrototypeOf]]（target 自身为代理时经递归再路由）。
        let target = oxide_builtins_core::proxy::proxy_state_ref(obj).expect("状态盒").target;
        let trap_result =
            match <Vm as PropOps>::call_trap(self, obj, self.perm_intern("setPrototypeOf"), &[target, proto])? {
                Some(r) => r,
                // SAFETY: target 由构造器校验为非空对象指针。
                None => return self.set_prototype_of(unsafe { &mut *target.as_js_object_ptr() }, proto),
            };
        if !<Vm as PropOps>::trap_bool_result(trap_result, "setPrototypeOf")? {
            return Ok(false);
        }
        // 不变量：trap 报 true 且 target 不可扩展时，proto 须与 target 的
        // [[GetPrototypeOf]] 结果 SameValue（规范 10.5.2 步 10-12）；target
        // 可扩展时直接成功，不读 target 原型。
        if !self.is_extensible(unsafe { &*target.as_js_object_ptr() })? {
            // SAFETY: target 由构造器校验为非空对象指针。
            let target_proto = self.get_prototype_of(unsafe { &*target.as_js_object_ptr() })?;
            if !oxide_runtime_api::same_value(proto, target_proto) {
                return Err(VmError::TypeError(
                    "a [[SetPrototypeOf]] trap returned true for a non-extensible target with a different prototype"
                        .to_string(),
                ));
            }
        }
        Ok(true)
    }
    fn is_extensible(&mut self, obj: &JsObject) -> Result<bool, VmError> {
        if !obj.is_proxy_obj() {
            return Ok(obj.is_extensible());
        }
        // 代理路径：isExtensible trap 路由（实参 target，结果经布尔投影，
        // 报告须与 target 实际可扩展状态一致），缺失落穿 target。
        oxide_builtins_core::object::proxy_is_extensible(self, obj).map_err(|e| VmError::Flattened(e.to_string()))
    }
    fn prevent_extensions(&mut self, obj: &mut JsObject) -> Result<bool, VmError> {
        if !obj.is_proxy_obj() {
            obj.set_extensible(false);
            // 不可扩展位是借池脏检查按世代判污染的盲区，bump 一次让残留可扩展状态被重建。
            obj.bump_generation();
            return Ok(true);
        }
        // 代理路径：preventExtensions trap 路由（含报告与 target 可扩展状态
        // 一致性检查），缺失落穿 target 的普通 preventExtensions。
        match oxide_builtins_core::object::proxy_prevent_extensions(self, obj) {
            Ok(status) => Ok(status),
            // 还原原始异常值入 uncaught 侧通道（保身份）。
            Err(exc) => {
                self.last_uncaught_value = Some(exc);
                Err(VmError::Flattened(self.error_text(exc)))
            }
        }
    }
    fn own_keys(&mut self, obj: &JsObject) -> Result<Vec<JsValue>, VmError> {
        match oxide_builtins_core::object::own_keys_proxy_aware(self, obj) {
            Ok((keys, _storage)) => {
                let mut out = Vec::with_capacity(keys.len());
                for (si, _pos) in keys {
                    out.push(oxide_builtins_core::object::key_si_to_js_key(self, si));
                }
                Ok(out)
            }
            // 还原原始异常值入 uncaught 侧通道（保身份）。
            Err(exc) => {
                self.last_uncaught_value = Some(exc);
                Err(VmError::Flattened(self.error_text(exc)))
            }
        }
    }
    fn get_own_property_desc(&mut self, obj: &JsObject, key_si: u32) -> Result<Option<JsValue>, VmError> {
        match oxide_builtins_core::object::own_descriptor_value(self, obj, key_si) {
            Ok(desc) => Ok(desc),
            // 还原原始异常值入 uncaught 侧通道（保身份）。
            Err(exc) => {
                self.last_uncaught_value = Some(exc);
                Err(VmError::Flattened(self.error_text(exc)))
            }
        }
    }
    fn delete_own(&mut self, obj: &mut JsObject, key_si: u32) -> Result<bool, VmError> {
        match oxide_builtins_core::object::delete_own_property(self, obj, key_si) {
            Ok(deleted) => Ok(deleted),
            // 还原原始异常值入 uncaught 侧通道（保身份）。
            Err(exc) => {
                self.last_uncaught_value = Some(exc);
                Err(VmError::Flattened(self.error_text(exc)))
            }
        }
    }
    fn define_data_property(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, attributes: PropAttributes,
    ) -> Result<(), VmError> {
        PropOps::define_data_property(self, obj, prop_name_si, val, attributes)
    }
    fn define_accessor_property(
        &mut self, obj: &mut JsObject, prop_name_si: u32, get: JsValue, set: JsValue, attributes: PropAttributes,
    ) -> Result<(), VmError> {
        PropOps::define_accessor_property(self, obj, prop_name_si, get, set, attributes)
    }
    fn set_or_create_prop_value(&mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue) {
        PropOps::set_or_create_prop_value(self, obj, prop_name_si, val)
    }
    fn sync_global_builtin_mirror(&mut self, obj: &JsObject, key_si: u32, val: JsValue) {
        PropOps::sync_global_builtin_mirror(self, obj, key_si, val)
    }
}

impl oxide_runtime_api::HostCoercion for Vm {
    fn lookup_str(&self, val: JsValue) -> Option<String> {
        self.lookup_str(val)
    }
    fn coerce_primitive_bounded(
        &mut self, value: JsValue, hint: oxide_runtime_api::ToPrimitiveHint,
    ) -> Result<JsValue, VmError> {
        self.coerce_primitive_bounded(value, hint)
    }
    fn coerce_number_bounded(&mut self, value: JsValue) -> Result<f64, VmError> {
        self.coerce_number_bounded(value)
    }
}

impl oxide_runtime_api::HostCalls for Vm {
    fn take_uncaught_value(&mut self) -> Option<JsValue> {
        self.last_uncaught_value.take()
    }
    fn restore_uncaught_value(&mut self, value: Option<JsValue>) {
        self.last_uncaught_value = value;
    }
    fn take_pending_length_exception(&mut self) -> Option<JsValue> {
        self.pending_length_exception.take()
    }
    fn clear_uncaught_value(&mut self) {
        self.last_uncaught_value = None;
    }
    fn move_uncaught_to_pending_length(&mut self) {
        self.pending_length_exception = self.last_uncaught_value.take();
    }
    fn call_function_sync(&mut self, callee: JsValue, receiver: JsValue, args: &[JsValue]) -> Result<JsValue, VmError> {
        self.call_function_sync(callee, receiver, args)
    }
    fn evaluate_module_async(&mut self, callee: JsValue) -> Result<JsValue, VmError> {
        // 同步执行模块函数到首个挂起点：TLA 模块返 capability promise，同步模块返命名空间。
        let result = self.call_function_sync(callee, JsValue::undefined(), &[])?;
        // 返值为 promise（TLA 模块）：单次 drain 排空到静止，取结算值。
        if self.is_promise_value(result) {
            self.drain_microtasks();
            let obj = unsafe { &*result.as_js_object_ptr() };
            return match oxide_types::promise::promise_settled_value(obj) {
                Some((true, value)) => Ok(value),
                Some((false, reason)) => Err(VmError::Flattened(self.error_text(reason))),
                // 宏任务挂起（drain 后仍 pending）：返 capability promise，不阻塞。
                None => Ok(result),
            };
        }
        // 同步模块：命名空间原样返回。
        Ok(result)
    }
    fn is_promise_value(&self, v: JsValue) -> bool {
        oxide_types::promise::PromiseVmExt::is_promise_value(self, v)
    }
    fn promise_settled_value(&self, promise: JsValue) -> Option<(bool, JsValue)> {
        if !promise.is_object() {
            return None;
        }
        let ptr = promise.as_js_object_ptr();
        if ptr.is_null() {
            return None;
        }
        let obj = unsafe { &*ptr };
        oxide_types::promise::promise_settled_value(obj)
    }
    fn get_module_eval_state(&self, path: &str) -> Option<ModuleEvalState> {
        self.module_eval_states.get(path).cloned()
    }
    fn set_module_eval_state(&mut self, path: &str, evaluated: bool, namespace: JsValue) {
        self.module_eval_states
            .insert(path.to_string(), ModuleEvalState { evaluated, namespace });
        let mut record = self.module_registry.remove(path).unwrap_or(ModuleRecord {
            namespace: JsValue::undefined(),
            error: None,
            export_names: Vec::new(),
            status: ModuleStatus::Linking,
            import_meta: None,
            source_object: None,
            declared_exports: Vec::new(),
        });
        record.namespace = namespace;
        record.status = if evaluated { ModuleStatus::Evaluated } else { ModuleStatus::Evaluating };
        if evaluated {
            // 成功清旧错误：先失败后成功的模块记录不得残留错误值。
            record.error = None;
        }
        self.module_registry.insert(path.to_string(), record);
    }
    fn get_module_record(&self, path: &str) -> Option<ModuleRecord> {
        self.module_registry.get(path).cloned()
    }
    fn set_module_record(&mut self, path: &str, record: ModuleRecord) {
        self.module_registry.insert(path.to_string(), record);
    }
    fn set_module_record_status(&mut self, path: &str, status: ModuleStatus) {
        let mut record = self.module_registry.remove(path).unwrap_or(ModuleRecord {
            namespace: JsValue::undefined(),
            error: None,
            export_names: Vec::new(),
            status: ModuleStatus::Linking,
            import_meta: None,
            source_object: None,
            declared_exports: Vec::new(),
        });
        record.status = status;
        self.module_registry.insert(path.to_string(), record);
    }
    fn ensure_deferred_ns_evaluation(&mut self, obj: &JsObject, key_si: Option<u32>) -> Result<(), VmError> {
        // 非 deferred module namespace 直接 no-op（热路径零成本）。
        if !obj.is_module_namespace() || !obj.is_deferred() {
            return Ok(());
        }
        // symbol-like 键（Symbol 或 deferred 的 "then"）走 Ordinary* 路径，不触发。
        if let Some(key) = key_si {
            if oxide_types::private_key::is_symbol_key(key) {
                return Ok(());
            }
            if key == self.perm_intern("then") {
                return Ok(());
            }
        }
        // 读状态盒（经 native_data 裸指针，Box 堆分配 GC 不搬移，指针稳定）。
        let Some(state) = oxide_runtime_api::module_ns::deferred_state_mut(obj) else {
            return Ok(());
        };
        if state.evaluated {
            // 已求值：失败缓存原值重抛（保错误对象身份），成功 no-op。
            if let Some(err) = state.error {
                // 还原 uncaught 侧通道为缓存的原错误值，调用方（[[Get]] 等）
                // 经 raise_call_error 原值重抛，保 sameValue 身份。
                self.last_uncaught_value = Some(err);
                return Err(VmError::Flattened(self.error_text(err)));
            }
            return Ok(());
        }
        // cyclic 守卫：[[Module]] 为 undefined 哨兵（自导入/祖先 defer）时，
        // 标记在场即求值中 → TypeError；标记已清（祖先已求值完毕）按已求值处理。
        if state.module.is_undefined() {
            if self.evaluating_module.is_some() {
                return Err(VmError::TypeError("cyclic module evaluation".to_string()));
            }
            state.evaluated = true;
            return Ok(());
        }
        // [[Module]] 为函数：标记等于本函数即自求值中（安全网）→ TypeError。
        if self.evaluating_module == Some(state.module) {
            return Err(VmError::TypeError("cyclic module evaluation".to_string()));
        }
        // 提升求值过的 TLA 模块：per-module 状态已结算（或结算中），直接取缓存
        // 命名空间，防 `evaluate_module_async` 重跑模块函数（双求值）。
        let path = state.path.clone();
        // 记录已 Error：原错误值重抛（保 sameValue 身份），状态盒不再取。
        if let Some(record) = self.get_module_record(&path) {
            if record.status == ModuleStatus::Error {
                if let Some(err) = record.error {
                    self.last_uncaught_value = Some(err);
                    return Err(VmError::Flattened(self.error_text(err)));
                }
            }
        }
        if let Some(ms) = self.get_module_eval_state(&path) {
            if ms.evaluated {
                state.namespace = ms.namespace;
                state.evaluated = true;
                self.sync_module_record_exports(&path, ms.namespace);
                return Ok(());
            }
            match self.promise_settled_value(ms.namespace) {
                Some((true, value)) => {
                    self.set_module_eval_state(&path, true, value);
                    state.namespace = value;
                    state.evaluated = true;
                    self.sync_module_record_exports(&path, value);
                    return Ok(());
                }
                Some((false, reason)) => {
                    // capability promise 已拒绝：状态盒与记录同写 Error，
                    // 原拒绝原因转错误对象缓存，经侧通道还原供调用方原值重抛。
                    let error = oxide_runtime_api::error::create_from_text(self, &to_string(reason));
                    self.set_module_eval_state(&path, true, JsValue::undefined());
                    let carry_meta = self.module_registry.get(&path).and_then(|r| r.import_meta);
                    let carry_meta_src = self.module_registry.get(&path).and_then(|r| r.source_object);
                    self.set_module_record(
                        &path,
                        ModuleRecord {
                            namespace: JsValue::undefined(),
                            error: Some(error),
                            export_names: Vec::new(),
                            status: ModuleStatus::Error,
                            import_meta: carry_meta,
                            source_object: carry_meta_src,
                            declared_exports: Vec::new(),
                        },
                    );
                    state.error = Some(error);
                    state.evaluated = true;
                    self.last_uncaught_value = Some(error);
                    return Err(VmError::Flattened(self.error_text(error)));
                }
                // pending 且未结算：先排空微任务复查（外层 gate 可能已把模块函数驱动到
                // 结算），仍 pending 则挂起等待既有 capability promise，不重跑模块函数
                //（重跑会令嵌套 TLA 依赖二次求值）。
                None => {
                    self.drain_microtasks();
                    match self.promise_settled_value(ms.namespace) {
                        Some((true, value)) => {
                            self.set_module_eval_state(&path, true, value);
                            state.namespace = value;
                            state.evaluated = true;
                            self.sync_module_record_exports(&path, value);
                            return Ok(());
                        }
                        Some((false, reason)) => {
                            let error = oxide_runtime_api::error::create_from_text(self, &to_string(reason));
                            self.set_module_eval_state(&path, true, JsValue::undefined());
                            let carry_meta = self.module_registry.get(&path).and_then(|r| r.import_meta);
                            let carry_meta_src = self.module_registry.get(&path).and_then(|r| r.source_object);
                            self.set_module_record(
                                &path,
                                ModuleRecord {
                                    namespace: JsValue::undefined(),
                                    error: Some(error),
                                    export_names: Vec::new(),
                                    status: ModuleStatus::Error,
                                    import_meta: carry_meta,
                                    source_object: carry_meta_src,
                                    declared_exports: Vec::new(),
                                },
                            );
                            state.error = Some(error);
                            state.evaluated = true;
                            self.last_uncaught_value = Some(error);
                            return Err(VmError::Flattened(self.error_text(error)));
                        }
                        // 排空后仍 pending（宏任务挂起）：标 deferred 已求值（读回落预注册
                        // 占位），往 capability promise 挂内部反应，结算后写状态盒与记录。
                        None => {
                            state.evaluated = true;
                            let ns_obj = JsValue::from_js_object(obj as *const JsObject as *mut JsObject);
                            self.hang_deferred_capability(&path, ms.namespace, ns_obj);
                            return Ok(());
                        }
                    }
                }
            }
        }
        // 状态盒缺失（模块从未启动）：兜底重跑模块函数（唯一重跑场景）。
        self.set_module_record_status(&path, ModuleStatus::Evaluating);
        // EvaluateSync：调依赖模块函数（异步驱动到静止），缓存结果命名空间或失败错误。
        // 置 deferred 同步求值标志：环回依赖目标仍在求值时 __moduleNsByPath 抛 cyclic。
        let saved_deferred = self.deferred_sync_eval;
        self.deferred_sync_eval = true;
        let eval_result = self.evaluate_module_async(state.module);
        self.deferred_sync_eval = saved_deferred;
        match eval_result {
            Ok(ns) => {
                state.namespace = ns;
                state.evaluated = true;
                self.set_module_eval_state(&path, true, ns);
                self.sync_module_record_exports(&path, ns);
            }
            Err(text) => {
                // 原错误值经 uncaught 侧通道取走存入状态盒，并还原侧通道供
                // 调用方（[[Get]] 等）原值重抛。
                let exc = self.last_uncaught_value.take();
                state.error = exc;
                state.evaluated = true;
                self.last_uncaught_value = exc;
                self.set_module_record_error(&path, exc);
                return Err(text);
            }
        }
        Ok(())
    }
    fn evaluating_module(&self) -> Option<JsValue> {
        self.evaluating_module
    }
    fn set_evaluating_module(&mut self, val: Option<JsValue>) {
        self.evaluating_module = val;
    }
    fn deferred_sync_eval(&self) -> bool {
        self.deferred_sync_eval
    }
    fn set_deferred_sync_eval(&mut self, val: bool) {
        self.deferred_sync_eval = val;
    }
    fn construct_ctor(&mut self, ctor: JsValue, args: &[JsValue]) -> Result<JsValue, JsValue> {
        Vm::construct_ctor(self, ctor, args)
    }
    fn construct_ctor_nt(&mut self, ctor: JsValue, new_target: JsValue, args: &[JsValue]) -> Result<JsValue, JsValue> {
        Vm::construct_with(self, ctor, new_target, args)
    }
}

impl Vm {
    pub(crate) fn set_module_record_error(&mut self, path: &str, error: Option<JsValue>) {
        let mut record = self.module_registry.remove(path).unwrap_or(ModuleRecord {
            namespace: JsValue::undefined(),
            error: None,
            export_names: Vec::new(),
            status: ModuleStatus::Linking,
            import_meta: None,
            source_object: None,
            declared_exports: Vec::new(),
        });
        record.error = error;
        record.status = ModuleStatus::Error;
        self.module_registry.insert(path.to_string(), record);
    }

    fn sync_module_record_exports(&mut self, path: &str, namespace: JsValue) {
        if !namespace.is_object() {
            return;
        }
        let obj = unsafe { &*namespace.as_js_object_ptr() };
        if !obj.is_module_namespace() {
            return;
        }
        let table = ns_table_ptr(obj);
        if table.is_null() {
            return;
        }
        // SAFETY: 条目表归命名空间对象的 native_data 持有，求值期间不搬移。
        let entries = unsafe { &(*table).entries };
        let export_names: Vec<String> = entries
            .iter()
            .filter(|entry| !matches!(entry.origin, ModuleNsOrigin::Ambiguous))
            .filter_map(|entry| self.perm_lookup(entry.name_si).map(str::to_string))
            .collect();
        if let Some(record) = self.module_registry.get_mut(path) {
            record.export_names = export_names;
        }
    }

    /// pending 挂起：deferred 命名空间触发的模块求值仍在途（capability promise 未结算）时，
    /// 不重跑模块函数，改为往该 promise 推内部 fulfill/reject 反应：结算后写状态盒与记录，
    /// 并回填 deferred 命名空间（保 `[[Module]]`/`[[Evaluated]]`/`[[Namespace]]` 三槽一致）。
    fn hang_deferred_capability(&mut self, path: &str, capability: JsValue, ns_obj: JsValue) {
        let ful = self.make_deferred_settle_closure(deferred_ns_fulfill, path, ns_obj);
        let rej = self.make_deferred_settle_closure(deferred_ns_reject, path, ns_obj);
        let state_ptr = self.promise_state_ptr(capability);
        // SAFETY: promise_state_ptr 返回存活状态盒指针；推两条反应期间无 GC 搬移。
        unsafe {
            let state = &mut *state_ptr;
            state.reactions.push(oxide_types::promise::PromiseReaction {
                promise: capability,
                resolve: ful,
                reject: JsValue::undefined(),
                handler: JsValue::undefined(),
                is_fulfill: true,
            });
            state.reactions.push(oxide_types::promise::PromiseReaction {
                promise: capability,
                resolve: JsValue::undefined(),
                reject: rej,
                handler: JsValue::undefined(),
                is_fulfill: false,
            });
        }
    }

    fn make_deferred_settle_closure(
        &mut self, native: crate::native::NativeFn, path: &str, ns_obj: JsValue,
    ) -> JsValue {
        let fn_proto = self.realm.session.borrow().builtin_world().fn_proto_val();
        let mut func = JsObject::new_empty(oxide_kernel::shape_forge::EMPTY_SHAPE_ID, fn_proto);
        func.set_function(true);
        // SAFETY: native 是合法 NativeFn 函数项。
        func.set_native_fn(Some(unsafe { oxide_types::object::NativeFnPtr::from_raw(native as *const ()) }));
        func.set_native_arg_count(1);
        let ptr = self.alloc_object(func);
        // SAFETY: ptr 由 alloc_object 新建，返回非空 arena 指针。
        let obj = unsafe { &mut *ptr };
        let path_si = self.perm_intern("defer_ns_path");
        let path_val = self.new_string(path);
        <Vm as PropOps>::set_or_create_prop_value(self, obj, path_si, path_val);
        let ns_si = self.perm_intern("defer_ns_obj");
        <Vm as PropOps>::set_or_create_prop_value(self, obj, ns_si, ns_obj);
        self.add_fn_name_length(obj, "", 1);
        JsValue::from_js_object(ptr)
    }

    /// 读 deferred 结算闭包携带的 (path, ns 对象)。
    fn deferred_settle_props(&mut self) -> (String, JsValue) {
        let callee = self.regs[254];
        if !callee.is_object() {
            return (String::new(), JsValue::undefined());
        }
        let obj = unsafe { &*callee.as_js_object_ptr() };
        let path_si = self.perm_intern("defer_ns_path");
        let path = <Vm as PropOps>::resolve_property(self, obj, path_si)
            .map(oxide_runtime_api::to_string)
            .unwrap_or_default();
        let ns_si = self.perm_intern("defer_ns_obj");
        let ns_obj = <Vm as PropOps>::resolve_property(self, obj, ns_si).unwrap_or(JsValue::undefined());
        (path, ns_obj)
    }
}

/// deferred capability fulfill 反应：结算值（命名空间）写状态盒与记录，回填 deferred
/// 命名空间三槽。结算值在实参区第 1 槽（第 0 槽 receiver）。
fn deferred_ns_fulfill(vm: &mut Vm, args: &[u8]) -> oxide_runtime_api::NativeResult {
    let (path, ns_obj) = vm.deferred_settle_props();
    let value = vm.reg(if args.len() > 1 { args[1] } else { 0 });
    vm.set_module_eval_state(&path, true, value);
    vm.sync_module_record_exports(&path, value);
    if let Some(ns_ptr) = if ns_obj.is_object() { Some(ns_obj.as_js_object_ptr()) } else { None } {
        // SAFETY: is_object 保证指针非空；deferred 状态盒经 native_data 裸指针稳定。
        if let Some(state) = oxide_runtime_api::module_ns::deferred_state_mut(unsafe { &mut *ns_ptr }) {
            state.namespace = value;
            state.evaluated = true;
            state.error = None;
        }
    }
    oxide_runtime_api::NativeResult::Ok(JsValue::undefined())
}

/// deferred capability reject 反应：原拒绝原因建错误对象，写 Error 记录与状态盒，
/// 回填 deferred 命名空间错误缓存。拒绝原因在实参区第 1 槽。
fn deferred_ns_reject(vm: &mut Vm, args: &[u8]) -> oxide_runtime_api::NativeResult {
    let (path, ns_obj) = vm.deferred_settle_props();
    let reason = vm.reg(if args.len() > 1 { args[1] } else { 0 });
    let error = if reason.is_object() {
        reason
    } else {
        oxide_runtime_api::error::create_from_text(vm, &oxide_runtime_api::to_string(reason))
    };
    vm.set_module_eval_state(&path, true, JsValue::undefined());
    let import_meta = vm.get_module_record(&path).and_then(|r| r.import_meta);
    let import_meta_src = vm.get_module_record(&path).and_then(|r| r.source_object);
    vm.set_module_record(
        &path,
        ModuleRecord {
            namespace: JsValue::undefined(),
            error: Some(error),
            export_names: Vec::new(),
            status: ModuleStatus::Error,
            import_meta,
            source_object: import_meta_src,
            declared_exports: Vec::new(),
        },
    );
    if let Some(ns_ptr) = if ns_obj.is_object() { Some(ns_obj.as_js_object_ptr()) } else { None } {
        // SAFETY: is_object 保证指针非空。
        if let Some(state) = oxide_runtime_api::module_ns::deferred_state_mut(unsafe { &mut *ns_ptr }) {
            state.error = Some(error);
            state.evaluated = true;
        }
    }
    oxide_runtime_api::NativeResult::Ok(JsValue::undefined())
}

impl oxide_runtime_api::HostErrors for Vm {
    fn pc(&self) -> usize {
        self.pc
    }
    fn checked_object_ptr(&mut self, val: JsValue, error_msg: &str) -> Result<Option<*mut JsObject>, VmError> {
        self.checked_object_ptr(val, error_msg)
    }
    fn raise_type_error(&mut self, msg: &str) -> Result<(), VmError> {
        self.raise_type_error(msg)
    }
    fn raise_captured(&mut self, exc: JsValue) -> Result<(), VmError> {
        self.raise_captured(exc)
    }
    fn error_message_text(&self, kind: &str, msg: &str) -> String {
        self.error_message_text(kind, msg)
    }
    fn call_stack_function_names(&self) -> Vec<String> {
        self.frames
            .iter()
            .rev()
            .map(|f| {
                self.kernel_core
                    .perm_interner()
                    .lookup(f.function_name)
                    .unwrap_or("<anonymous>")
                    .to_string()
            })
            .collect()
    }
    fn function_is_strict(&self, obj: &JsObject) -> bool {
        // native 函数（sub_module_index == 0）无子模块，callee_module 返回 None，
        // 按严格处理（受限访问器对其抛错）。
        self.callee_module(obj).map(|m| m.is_strict).unwrap_or(true)
    }
    fn function_is_restricted(&mut self, obj: &JsObject) -> Result<bool, VmError> {
        // 严格函数对象、箭头函数，或 [[Prototype]] 为三个动态函数原型之一（生成器 /
        // 异步 / 异步生成器函数）：caller/arguments 访问一律受限。原型经
        // [[GetPrototypeOf]] 路由取（代理函数对象经 getPrototypeOf trap）。
        if obj.is_arrow() {
            return Ok(true);
        }
        if self.function_is_strict(obj) {
            return Ok(true);
        }
        let proto = self.get_prototype_of(obj)?;
        if !proto.is_object() {
            return Ok(false);
        }
        let p = proto.as_js_object_ptr() as *const JsObject;
        Ok(std::ptr::eq(p, self.realm.generator_function_proto.borrow().as_ptr())
            || std::ptr::eq(p, self.realm.async_function_proto.borrow().as_ptr())
            || std::ptr::eq(p, self.realm.async_generator_function_proto.borrow().as_ptr()))
    }
    fn step_rng(&mut self) {
        self.step_rng()
    }
    fn math_rng_value(&self) -> f64 {
        self.math_rng_value()
    }
    fn sub_module_function_name(&self, gen: u32, sub_idx: u16) -> String {
        self.tables
            .get(&gen)
            .and_then(|t| t.modules.get(sub_idx as usize))
            .and_then(|m| m.function_name.clone())
            .unwrap_or_default()
    }
    fn module_frame_cell(&self, cell_idx: u32) -> Option<*mut Cell> {
        self.cell_stack
            .last()
            .and_then(|cells| cells.get(cell_idx as usize).copied())
            .filter(|p| !p.is_null())
    }
}

impl oxide_runtime_api::HostDynamicCompile for Vm {
    fn create_dynamic_function(
        &mut self, params: &[String], body: &str, is_generator: bool, is_async: bool,
    ) -> Result<JsValue, VmError> {
        self.create_dynamic_function(params, body, is_generator, is_async)
    }
    fn create_dynamic_script(
        &mut self, code: &str, form: EvalCallForm, caller_env: JsValue, with_chain: JsValue,
    ) -> Result<JsValue, VmError> {
        self.create_dynamic_script(code, form, caller_env, with_chain)
    }
    fn dynamic_import(
        &mut self, spec: JsValue, options: JsValue, phase: &str, base_dir: &str,
    ) -> Result<JsValue, VmError> {
        self.dynamic_import(spec, options, phase, base_dir)
    }
}

impl oxide_runtime_api::HostSymbols for Vm {
    fn realm_id(&self) -> u32 {
        self.realm_id()
    }
    fn symbol_intern(&mut self, desc: Option<String>) -> u32 {
        self.realm.symbols.borrow_mut().intern(desc)
    }
    fn symbol_description(&self, idx: u32) -> Option<String> {
        self.realm.symbols.borrow().description(idx).map(|s| s.to_string())
    }
    fn symbol_lookup_global(&self, key: &str) -> Option<u32> {
        self.realm.symbols.borrow().lookup_global(key)
    }
    fn symbol_register_global(&mut self, key: String, idx: u32) {
        self.realm.symbols.borrow_mut().register_global(key, idx)
    }
    fn symbol_key_for_id(&self, idx: u32) -> Option<String> {
        self.realm.symbols.borrow().key_for_id(idx)
    }
}

#[cfg(feature = "host")]
impl oxide_runtime_api::HostAtomics for Vm {
    fn atomics_new_waiter_promise(&mut self) -> JsValue {
        self.atomics_new_waiter_promise()
    }
    fn atomics_register_waiter(
        &mut self, buffer: &Arc<SharedBuffer>, offset: usize, promise: JsValue, timeout_ms: f64,
    ) {
        self.atomics_register_waiter(buffer, offset, promise, timeout_ms)
    }
    fn atomics_wake_waiters(&mut self, buffer: &Arc<SharedBuffer>, offset: usize, count: f64) -> usize {
        self.atomics_wake_waiters(buffer, offset, count)
    }
    fn agent_can_block(&self) -> bool {
        self.can_block
    }
}

/// 关闭 `host` 特性时无等待者存储：登记丢弃、唤醒恒 0，promise 工厂照常。
#[cfg(not(feature = "host"))]
impl oxide_runtime_api::HostAtomics for Vm {
    fn atomics_new_waiter_promise(&mut self) -> JsValue {
        let (promise, _resolve, _reject) = self.new_promise_capability();
        promise
    }
    fn atomics_register_waiter(
        &mut self, _buffer: &Arc<SharedBuffer>, _offset: usize, _promise: JsValue, _timeout_ms: f64,
    ) {
    }
    fn atomics_wake_waiters(&mut self, _buffer: &Arc<SharedBuffer>, _offset: usize, _count: f64) -> usize {
        0
    }
    fn agent_can_block(&self) -> bool {
        self.can_block
    }
}

impl oxide_builtins_host::host::HostWorkerDelivery for Vm {
    fn spawn_worker(&mut self, script: &str, name: &str, location: &str) -> Result<u64, HostError> {
        self.spawn_worker(script, name, location)
    }
    fn worker_post_message(&mut self, id: u64, msg: MessageValue) -> Result<(), HostError> {
        self.worker_post_message(id, msg)
    }
    fn worker_terminate(&mut self, id: u64) -> Result<(), HostError> {
        self.worker_terminate(id)
    }
    fn worker_request_close(&mut self) {
        self.worker_request_close()
    }
    fn poll_worker_messages(&mut self, id: u64) -> oxide_builtins_host::host::WorkerPoll {
        self.poll_worker_messages(id)
    }
    fn deliver_worker_messages(&mut self) -> bool {
        self.deliver_worker_messages()
    }
    fn cleanup_disconnected_workers(&mut self) {
        self.cleanup_disconnected_workers()
    }
    fn shutdown_workers(&mut self) {
        self.shutdown_workers()
    }
    fn active_workers(&self) -> Vec<u64> {
        self.active_workers()
    }
    fn worker_object(&self, id: u64) -> Option<JsValue> {
        self.worker_object(id)
    }
}

impl oxide_runtime_api::HostBroadcast for Vm {
    fn bc_register(&self, name: &str, port: *mut JsObject) {
        self.realm
            .gc
            .borrow_mut()
            .broadcast_channels
            .entry(name.to_string())
            .or_default()
            .push(port);
    }
    fn bc_unregister(&self, name: &str, port: *mut JsObject) {
        if let Some(v) = self.realm.gc.borrow_mut().broadcast_channels.get_mut(name) {
            v.retain(|p| *p != port);
        }
    }
    fn bc_lookup(&self, name: &str) -> Vec<*mut JsObject> {
        self.realm.gc.borrow().broadcast_channels.get(name).cloned().unwrap_or_default()
    }
}

#[cfg(feature = "host")]
impl oxide_builtins_host::host::HostEventTarget for Vm {
    fn et_register(&self, target: *mut JsObject, entry: ListenerEntry) {
        self.et_register(target, entry)
    }
    fn et_unregister(&self, target: *mut JsObject, type_si: u32, callback: JsValue, capture: bool) {
        self.et_unregister(target, type_si, callback, capture)
    }
    fn et_lookup(&self, target: *mut JsObject) -> Vec<ListenerEntry> {
        self.et_lookup(target)
    }
}

/// 关闭 `host` 特性时无监听器存储：登记与注销 no-op、查询恒空。
#[cfg(not(feature = "host"))]
impl oxide_builtins_host::host::HostEventTarget for Vm {
    fn et_register(&self, _target: *mut JsObject, _entry: ListenerEntry) {}
    fn et_unregister(&self, _target: *mut JsObject, _type_si: u32, _callback: JsValue, _capture: bool) {}
    fn et_lookup(&self, _target: *mut JsObject) -> Vec<ListenerEntry> {
        Vec::new()
    }
}
