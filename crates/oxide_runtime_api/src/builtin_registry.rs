//! 内置绑定声明式注册表：`BuiltinSpec` 描述一条内置绑定（名称、安装目标、
//! 形参个数与 native 函数项指针），`BuiltinRegistry` 聚合 spec 表。
//! 进程级静态钩子 [`register_builtin_registry`] 由入口侧注入一次，全部
//! session 创建路径经 [`builtin_registry`] 读取同一份表。

use std::sync::OnceLock;

/// 内置 spec 的安装目标（安装模式）。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BuiltinTarget {
    /// global object 上的普通函数（含 `__module*` 模块求值辅助）。
    GlobalFunction,
    /// global object 上注册的核心构造器。
    GlobalConstructor,
    /// Object 原型上的命名方法。
    ObjectProtoMethod,
    /// Function 原型上的命名方法。
    FunctionProtoMethod,
    /// Error 原型上的命名方法。
    ErrorProtoMethod,
    /// Reflect 单例对象上的命名方法。
    ReflectMethod,
    /// console 对象上的命名方法。
    ConsoleMethod,
    /// ShadowRealm 原型上的命名方法。
    ShadowRealmProtoMethod,
    /// 构造器/单例对象（由 ctor_slot 指明）上的命名方法。
    CtorMethod,
    /// 原型（由 ctor_slot 指明）上的命名方法。
    ProtoMethod,
    /// 构造器/单例对象上的常量数据属性（值见 `BuiltinSpec::const_value`）。
    CtorConst,
    /// 原型上的 well-known 符号方法（符号 id 见 `BuiltinSpec::symbol_id`）。
    ProtoSymbolMethod,
    /// 原型上的 well-known 符号访问器 getter（set 恒 undefined；符号 id 见 `symbol_id`）。
    ProtoSymbolGetter,
    /// 原型上的字符串键访问器 getter（set 恒 undefined）。
    ProtoAccessorGetter,
    /// 原型上的字符串键 get+set 访问器对（getter 见 `fn_ptr`，setter 见 `fn_ptr2`）。
    ProtoAccessorGetset,
    /// 构造器上的字符串键访问器 getter（set 恒 undefined）。
    CtorAccessorGetter,
    /// 构造器上的字符串键 get+set 访问器对（getter 见 `fn_ptr`，setter 见 `fn_ptr2`）。
    CtorAccessorGetset,
    /// 构造器上的 well-known 符号访问器 getter（符号 id 见 `symbol_id`）。
    CtorSymbolGetter,
    /// global 单例对象槽位（Math/JSON，槽位由 ctor_slot 指明）。
    GlobalValue,
    /// Array.prototype 上的命名方法（含 toString/toSource；kernel 表外的补装项）。
    ArrayProtoMethod,
    /// Map.prototype 上的命名方法。
    MapProtoMethod,
    /// Set.prototype 上的命名方法。
    SetProtoMethod,
    /// WeakSet.prototype 上的命名方法（站点标签 = 族名，走 bind_labeled_method）。
    WeakSetProtoMethod,
    /// WeakMap.prototype 上的命名方法（站点标签 = 族名，走 bind_labeled_method）。
    WeakMapProtoMethod,
    /// Iterator 构造器上的静态方法（from/zip/zipKeyed/concat）。
    IteratorStaticMethod,
    /// well-known 符号数据属性（值为 `name` 内串的 perm_string；符号 id 见 `symbol_id`）。
    SymbolDataProp,
    /// 命名空间成员槽（命名空间对象由安装器指明，值取 `domain_ptrs(ctor_slot)` 的构造器/对象槽）。
    NamespaceMember,
}

/// 核心构造器槽位（`BuiltinTarget::GlobalConstructor` 的安装来源）。
/// `BuiltinWorld` P 字段槽位由构造器安装器直接解析；Error 子类型、stub 与
/// ShadowRealm 槽位仅作判别，构造器本体由专用安装器 Box 自建。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BuiltinCtorSlot {
    /// `BuiltinWorld::object_constructor`。
    ObjectConstructor,
    /// `BuiltinWorld::function_constructor`。
    FunctionConstructor,
    /// `BuiltinWorld::error_constructor`。
    ErrorConstructor,
    /// `BuiltinWorld::type_error_proto` 对应的 Box 子类型构造器。
    TypeErrorConstructor,
    /// `BuiltinWorld::reference_error_proto` 对应的 Box 子类型构造器。
    ReferenceErrorConstructor,
    /// `BuiltinWorld::range_error_proto` 对应的 Box 子类型构造器。
    RangeErrorConstructor,
    /// `BuiltinWorld::syntax_error_proto` 对应的 Box 子类型构造器。
    SyntaxErrorConstructor,
    /// `BuiltinWorld::uri_error_proto` 对应的 Box 子类型构造器。
    URIErrorConstructor,
    /// `BuiltinWorld::eval_error_proto` 对应的 Box 子类型构造器。
    EvalErrorConstructor,
    /// `BuiltinWorld::suppressed_error_proto` 对应的 Box 子类型构造器。
    SuppressedErrorConstructor,
    /// WeakRef stub 构造器（Box 自建，原型带 constructor 回指）。
    WeakRefStub,
    /// FinalizationRegistry stub 构造器（Box 自建，原型带 constructor 回指）。
    FinalizationRegistryStub,
    /// ShadowRealm 构造器（VM 原生实现，Box 自建）。
    ShadowRealm,
    /// `BuiltinWorld::number_constructor` / `number_proto`。
    NumberConstructor,
    /// `BuiltinWorld::bigint_constructor` / `bigint_proto`。
    BigIntConstructor,
    /// `BuiltinWorld::boolean_constructor` / `boolean_proto`。
    BooleanConstructor,
    /// `BuiltinWorld::symbol_constructor` / `symbol_proto`。
    SymbolConstructor,
    /// `BuiltinWorld::string_constructor` / `string_proto`。
    StringConstructor,
    /// `BuiltinWorld::regexp_constructor` / `regexp_proto`。
    RegExpConstructor,
    /// `BuiltinWorld::math_object`（单例，无原型面）。
    MathObject,
    /// `BuiltinWorld::json_object`（单例，无原型面）。
    JsonObject,
    /// `BuiltinWorld::array_constructor` / `array_proto`。
    ArrayConstructor,
    /// `BuiltinWorld::map_constructor` / `map_proto`。
    MapConstructor,
    /// `BuiltinWorld::set_constructor` / `set_proto`。
    SetConstructor,
    /// WeakSet 构造器（Box 自建，P 留存 stub_objects，不占 world 字段槽）。
    WeakSetConstructor,
    /// WeakMap 构造器（Box 自建，P 留存 stub_objects，不占 world 字段槽）。
    WeakMapConstructor,
    /// Iterator 构造器（Box 自建，prototype 指向 %IteratorPrototype%）。
    IteratorConstructor,
    /// `BuiltinWorld::array_buffer_constructor` / `array_buffer_proto`。
    ArrayBufferConstructor,
    /// `BuiltinWorld::shared_array_buffer_constructor` / `shared_array_buffer_proto`。
    SharedArrayBufferConstructor,
    /// `BuiltinWorld::data_view_constructor` / `data_view_proto`。
    DataViewConstructor,
    /// `BuiltinWorld::atomics_object`（单例纯对象，原型链落 Object.prototype）。
    AtomicsObject,
    /// `BuiltinWorld::typed_array_constructor` / `typed_array_proto`（抽象构造器与共享原型）。
    TypedArrayAbstractConstructor,
    /// `BuiltinWorld::int8array_constructor` / `int8array_proto`。
    Int8ArrayConstructor,
    /// `BuiltinWorld::uint8array_constructor` / `uint8array_proto`。
    Uint8ArrayConstructor,
    /// `BuiltinWorld::uint8clampedarray_constructor` / `uint8clampedarray_proto`。
    Uint8ClampedArrayConstructor,
    /// `BuiltinWorld::int16array_constructor` / `int16array_proto`。
    Int16ArrayConstructor,
    /// `BuiltinWorld::uint16array_constructor` / `uint16array_proto`。
    Uint16ArrayConstructor,
    /// `BuiltinWorld::int32array_constructor` / `int32array_proto`。
    Int32ArrayConstructor,
    /// `BuiltinWorld::uint32array_constructor` / `uint32array_proto`。
    Uint32ArrayConstructor,
    /// `BuiltinWorld::float32array_constructor` / `float32array_proto`。
    Float32ArrayConstructor,
    /// `BuiltinWorld::float64array_constructor` / `float64array_proto`。
    Float64ArrayConstructor,
    /// `BuiltinWorld::bigint64array_constructor` / `bigint64array_proto`。
    BigInt64ArrayConstructor,
    /// `BuiltinWorld::biguint64array_constructor` / `biguint64array_proto`。
    BigUint64ArrayConstructor,
    /// `BuiltinWorld::date_constructor` / `date_proto`。
    DateConstructor,
    /// `BuiltinWorld::temporal_object`（Temporal 命名空间对象，非构造器）。
    TemporalObject,
    /// `BuiltinWorld::temporal_now_object`（Temporal.Now 命名空间对象，非构造器）。
    TemporalNowObject,
    /// `BuiltinWorld::instant_constructor` / `instant_proto`。
    TemporalInstantConstructor,
    /// `BuiltinWorld::zoned_date_time_constructor` / `zoned_date_time_proto`。
    TemporalZonedDateTimeConstructor,
    /// `BuiltinWorld::plain_date_constructor` / `plain_date_proto`。
    TemporalPlainDateConstructor,
    /// `BuiltinWorld::plain_time_constructor` / `plain_time_proto`。
    TemporalPlainTimeConstructor,
    /// `BuiltinWorld::plain_date_time_constructor` / `plain_date_time_proto`。
    TemporalPlainDateTimeConstructor,
    /// `BuiltinWorld::duration_constructor` / `duration_proto`。
    TemporalDurationConstructor,
    /// `BuiltinWorld::plain_month_day_constructor` / `plain_month_day_proto`。
    TemporalPlainMonthDayConstructor,
    /// `BuiltinWorld::plain_year_month_constructor` / `plain_year_month_proto`。
    TemporalPlainYearMonthConstructor,
    /// `BuiltinWorld::intl_object`（Intl 命名空间对象，非构造器）。
    IntlObject,
    /// `BuiltinWorld::number_format_constructor` / `number_format_proto`。
    IntlNumberFormatConstructor,
    /// `BuiltinWorld::date_time_format_constructor` / `date_time_format_proto`。
    IntlDateTimeFormatConstructor,
    /// `BuiltinWorld::collator_constructor` / `collator_proto`。
    IntlCollatorConstructor,
    /// `BuiltinWorld::plural_rules_constructor` / `plural_rules_proto`。
    IntlPluralRulesConstructor,
    /// `BuiltinWorld::list_format_constructor` / `list_format_proto`。
    IntlListFormatConstructor,
    /// `BuiltinWorld::relative_time_format_constructor` / `relative_time_format_proto`。
    IntlRelativeTimeFormatConstructor,
    /// `BuiltinWorld::display_names_constructor` / `display_names_proto`。
    IntlDisplayNamesConstructor,
    /// `BuiltinWorld::segmenter_constructor` / `segmenter_proto`。
    IntlSegmenterConstructor,
    /// `BuiltinWorld::locale_constructor` / `locale_proto`。
    IntlLocaleConstructor,
    /// `BuiltinWorld::duration_format_constructor` / `duration_format_proto`。
    IntlDurationFormatConstructor,
    /// `BuiltinWorld::event_constructor` / `event_proto`。
    EventConstructor,
    /// `BuiltinWorld::message_event_constructor` / `message_event_proto`。
    MessageEventConstructor,
    /// `BuiltinWorld::error_event_constructor` / `error_event_proto`。
    ErrorEventConstructor,
    /// `BuiltinWorld::custom_event_constructor` / `custom_event_proto`。
    CustomEventConstructor,
    /// `BuiltinWorld::event_target_proto`（EventTarget 无构造器，仅原型）。
    EventTargetProto,
    /// `BuiltinWorld::message_channel_constructor` / `message_port_proto`。
    MessageChannelConstructor,
    /// `BuiltinWorld::broadcast_channel_constructor` / `broadcast_channel_proto`。
    BroadcastChannelConstructor,
    /// Worker 构造器（VM 原生实现，Box 自建，不占 BuiltinWorld 槽）。
    WorkerConstructor,
    /// `BuiltinWorld::disposable_stack_proto`（构造器 Box 自建，不占 BuiltinWorld 槽）。
    DisposableStackProto,
    /// `BuiltinWorld::async_disposable_stack_proto`（构造器 Box 自建，不占 BuiltinWorld 槽）。
    AsyncDisposableStackProto,
}

/// 常量数据属性的取值（`BuiltinTarget::CtorConst` 专用）。
#[derive(Copy, Clone, Debug)]
pub enum BuiltinConstValue {
    /// 无取值（非 CtorConst 目标占位）。
    None,
    /// f64 常量（Number/Math 常量）。
    Float(f64),
    /// i32 常量。
    Int(i32),
}

/// 单条内置绑定的声明式描述。
///
/// `fn_ptr` 是单态化到目标 VM 的 `fn(&mut V, &[u8]) -> NativeResult` 函数项
/// 指针转成的 `*const ()`，安装器经 `NativeFnPtr::from_raw` 转回。
pub struct BuiltinSpec {
    /// 属性名（global 或原型上的键）。
    pub name: &'static str,
    /// 安装目标。
    pub target: BuiltinTarget,
    /// 构造器/原型/单例槽位（ctor 系与 proto 系目标共用，指明域）。
    pub ctor_slot: BuiltinCtorSlot,
    /// 形参个数（Function.length）。
    pub nargs: u8,
    /// native 形参个数（仅 `GlobalConstructor`：与 `nargs` 可不同，如 Symbol）。
    pub native_nargs: u8,
    /// 常量取值（仅 `CtorConst`）。
    pub const_value: BuiltinConstValue,
    /// native 函数项指针。
    pub fn_ptr: *const (),
    /// 第二个函数项指针（仅 `CtorAccessorGetset` 的 setter）。
    pub fn_ptr2: *const (),
    /// well-known 符号 id（仅符号系目标；`CtorSymbolGetter`/`ProtoSymbolMethod`）。
    pub symbol_id: u32,
    /// 别名源属性名（空串 = 无别名）：安装点把 `alias_name` 名下已绑函数对象
    /// 复制到本 spec 键（字符串键别名）或符号键（`symbol_id` 指明）。
    pub alias_name: &'static str,
    /// 站点标签（weak 族专用）：方法 wrapper 复用键带族名标签，防跨家族同名
    /// 方法槽撞键；空串 = 无标签。
    pub site_label: &'static str,
}

// SAFETY: fn_ptr 指向不可变代码段，函数项生命周期覆盖进程；注册表经静态
// 钩子一次性注入，注入后只读。
unsafe impl Send for BuiltinSpec {}
unsafe impl Sync for BuiltinSpec {}

impl BuiltinSpec {
    /// global 普通函数 spec。
    pub const fn global_function(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::GlobalFunction,
            ctor_slot: BuiltinCtorSlot::ObjectConstructor,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// 核心构造器 spec（global 槽 + 构造器面）；`native_nargs` 为 native 形参
    /// 个数，`nargs` 为 Function.length（两者可不同，如 Symbol）。
    pub const fn global_constructor(
        name: &'static str, ctor_slot: BuiltinCtorSlot, nargs: u8, native_nargs: u8, fn_ptr: *const (),
    ) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::GlobalConstructor,
            ctor_slot,
            nargs,
            native_nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// Object 原型命名方法 spec。
    pub const fn object_proto_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ObjectProtoMethod,
            ctor_slot: BuiltinCtorSlot::ObjectConstructor,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// Function 原型命名方法 spec。
    pub const fn function_proto_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::FunctionProtoMethod,
            ctor_slot: BuiltinCtorSlot::FunctionConstructor,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// Error 原型命名方法 spec。
    pub const fn error_proto_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ErrorProtoMethod,
            ctor_slot: BuiltinCtorSlot::ErrorConstructor,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// Reflect 单例方法 spec。
    pub const fn reflect_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ReflectMethod,
            ctor_slot: BuiltinCtorSlot::ObjectConstructor,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// console 方法 spec。
    pub const fn console_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ConsoleMethod,
            ctor_slot: BuiltinCtorSlot::ObjectConstructor,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// ShadowRealm 原型命名方法 spec。
    pub const fn shadow_realm_proto_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ShadowRealmProtoMethod,
            ctor_slot: BuiltinCtorSlot::ShadowRealm,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// 构造器/单例对象命名方法 spec（ctor_slot 指明域）。
    pub const fn ctor_method(name: &'static str, ctor_slot: BuiltinCtorSlot, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::CtorMethod,
            ctor_slot,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// 原型命名方法 spec（ctor_slot 指明域）。
    pub const fn proto_method(name: &'static str, ctor_slot: BuiltinCtorSlot, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ProtoMethod,
            ctor_slot,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// 构造器/单例常量数据属性 spec（描述符 {f,f,f} 由安装器统一设置）。
    pub const fn ctor_const(name: &'static str, ctor_slot: BuiltinCtorSlot, const_value: BuiltinConstValue) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::CtorConst,
            ctor_slot,
            nargs: 0,
            native_nargs: 0,
            const_value,
            fn_ptr: std::ptr::null(),
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// 原型 well-known 符号方法 spec（`name` 为 `[Symbol.x]` 式标签）。
    pub const fn proto_symbol_method(
        name: &'static str, ctor_slot: BuiltinCtorSlot, symbol_id: u32, nargs: u8, fn_ptr: *const (),
    ) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ProtoSymbolMethod,
            ctor_slot,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id,
            alias_name: "",
            site_label: "",
        }
    }
    /// 原型 well-known 符号访问器 getter spec（`name` 为 `get [Symbol.x]` 式标签）。
    pub const fn proto_symbol_getter(
        name: &'static str, ctor_slot: BuiltinCtorSlot, symbol_id: u32, fn_ptr: *const (),
    ) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ProtoSymbolGetter,
            ctor_slot,
            nargs: 0,
            native_nargs: 0,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id,
            alias_name: "",
            site_label: "",
        }
    }
    /// 原型字符串键访问器 getter spec。
    pub const fn proto_accessor_getter(name: &'static str, ctor_slot: BuiltinCtorSlot, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ProtoAccessorGetter,
            ctor_slot,
            nargs: 0,
            native_nargs: 0,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// 原型字符串键 get+set 访问器对 spec。
    pub const fn proto_accessor_getset(
        name: &'static str, ctor_slot: BuiltinCtorSlot, getter: *const (), setter: *const (),
    ) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ProtoAccessorGetset,
            ctor_slot,
            nargs: 0,
            native_nargs: 0,
            const_value: BuiltinConstValue::None,
            fn_ptr: getter,
            fn_ptr2: setter,
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// 构造器字符串键访问器 getter spec。
    pub const fn ctor_accessor_getter(name: &'static str, ctor_slot: BuiltinCtorSlot, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::CtorAccessorGetter,
            ctor_slot,
            nargs: 0,
            native_nargs: 0,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// 构造器字符串键 get+set 访问器对 spec。
    pub const fn ctor_accessor_getset(
        name: &'static str, ctor_slot: BuiltinCtorSlot, getter: *const (), setter: *const (),
    ) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::CtorAccessorGetset,
            ctor_slot,
            nargs: 0,
            native_nargs: 0,
            const_value: BuiltinConstValue::None,
            fn_ptr: getter,
            fn_ptr2: setter,
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// 构造器 well-known 符号访问器 getter spec（`name` 为 `get [Symbol.x]` 式标签）。
    pub const fn ctor_symbol_getter(
        name: &'static str, ctor_slot: BuiltinCtorSlot, symbol_id: u32, fn_ptr: *const (),
    ) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::CtorSymbolGetter,
            ctor_slot,
            nargs: 0,
            native_nargs: 0,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id,
            alias_name: "",
            site_label: "",
        }
    }
    /// global 单例对象槽位 spec（Math/JSON；fn_ptr 不用）。
    pub const fn global_value(name: &'static str, ctor_slot: BuiltinCtorSlot) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::GlobalValue,
            ctor_slot,
            nargs: 0,
            native_nargs: 0,
            const_value: BuiltinConstValue::None,
            fn_ptr: std::ptr::null(),
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// Array.prototype 命名方法 spec（ctor_slot = ArrayConstructor）。
    pub const fn array_proto_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ArrayProtoMethod,
            ctor_slot: BuiltinCtorSlot::ArrayConstructor,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// Map.prototype 命名方法 spec（ctor_slot = MapConstructor）。
    pub const fn map_proto_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::MapProtoMethod,
            ctor_slot: BuiltinCtorSlot::MapConstructor,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// Set.prototype 命名方法 spec（ctor_slot = SetConstructor）。
    pub const fn set_proto_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::SetProtoMethod,
            ctor_slot: BuiltinCtorSlot::SetConstructor,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// WeakSet.prototype 命名方法 spec（site_label 为族名标签）。
    pub const fn weak_set_proto_method(
        name: &'static str, site_label: &'static str, nargs: u8, fn_ptr: *const (),
    ) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::WeakSetProtoMethod,
            ctor_slot: BuiltinCtorSlot::WeakSetConstructor,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label,
        }
    }
    /// WeakMap.prototype 命名方法 spec（site_label 为族名标签）。
    pub const fn weak_map_proto_method(
        name: &'static str, site_label: &'static str, nargs: u8, fn_ptr: *const (),
    ) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::WeakMapProtoMethod,
            ctor_slot: BuiltinCtorSlot::WeakMapConstructor,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label,
        }
    }
    /// Iterator 构造器静态方法 spec（ctor_slot = IteratorConstructor）。
    pub const fn iterator_static_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::IteratorStaticMethod,
            ctor_slot: BuiltinCtorSlot::IteratorConstructor,
            nargs,
            native_nargs: nargs,
            const_value: BuiltinConstValue::None,
            fn_ptr,
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// well-known 符号数据属性 spec（值为 `name` 内串的 perm_string，
    /// 描述符 {writable:false, enumerable:false, configurable:true}）。
    pub const fn symbol_data_prop(name: &'static str, ctor_slot: BuiltinCtorSlot, symbol_id: u32) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::SymbolDataProp,
            ctor_slot,
            nargs: 0,
            native_nargs: 0,
            const_value: BuiltinConstValue::None,
            fn_ptr: std::ptr::null(),
            fn_ptr2: std::ptr::null(),
            symbol_id,
            alias_name: "",
            site_label: "",
        }
    }
    /// 命名空间成员 spec（`name` 为命名空间对象上的成员键，ctor_slot 指明成员对象槽）。
    pub const fn namespace_member(name: &'static str, ctor_slot: BuiltinCtorSlot) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::NamespaceMember,
            ctor_slot,
            nargs: 0,
            native_nargs: 0,
            const_value: BuiltinConstValue::None,
            fn_ptr: std::ptr::null(),
            fn_ptr2: std::ptr::null(),
            symbol_id: 0,
            alias_name: "",
            site_label: "",
        }
    }
    /// 覆盖别名源属性名（链式）：安装点把该名字下已绑函数对象复制到本 spec 键。
    pub const fn with_alias(mut self, alias_name: &'static str) -> Self {
        self.alias_name = alias_name;
        self
    }
}

/// 内置 spec 集合：`specs()` 给全表，`by_target` 按安装目标过滤。
pub struct BuiltinRegistry {
    specs: Vec<BuiltinSpec>,
}

impl BuiltinRegistry {
    /// 由 spec 表建注册表。
    pub fn new(specs: Vec<BuiltinSpec>) -> Self {
        BuiltinRegistry { specs }
    }
    /// 全表（安装顺序即表序）。
    pub fn specs(&self) -> &[BuiltinSpec] {
        &self.specs
    }
    /// 追加一条 spec（VM 本地 helper 等注册侧扩展）。
    pub fn push(&mut self, spec: BuiltinSpec) {
        self.specs.push(spec);
    }
    /// 拆出 spec 表（跨 crate 组装后重建注册表用）。
    pub fn into_specs(self) -> Vec<BuiltinSpec> {
        self.specs
    }
    /// 按安装目标过滤的 spec 迭代器。
    pub fn by_target(&self, target: BuiltinTarget) -> impl Iterator<Item = &BuiltinSpec> {
        self.specs.iter().filter(move |spec| spec.target == target)
    }
}

static REGISTRY: OnceLock<&'static BuiltinRegistry> = OnceLock::new();

/// 注册进程级内置注册表：首次注册生效，重复注册忽略（各入口注入同一份表）。
pub fn register_builtin_registry(registry: &'static BuiltinRegistry) {
    let _ = REGISTRY.set(registry);
}

/// 读取已注册的内置注册表；未注册时返回 `None`。
pub fn builtin_registry() -> Option<&'static BuiltinRegistry> {
    REGISTRY.get().copied()
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn by_target_filters_specs() {
        let fn_ptr = |name: &'static str| name.as_ptr() as *const ();
        let mut registry = BuiltinRegistry::new(vec![
            BuiltinSpec::global_function("parseInt", 2, fn_ptr("parseInt")),
            BuiltinSpec::global_constructor("Object", BuiltinCtorSlot::ObjectConstructor, 1, 1, fn_ptr("Object")),
            BuiltinSpec::object_proto_method("toString", 0, fn_ptr("toString")),
        ]);
        registry.push(BuiltinSpec::global_function("__moduleWaitAll", 0, fn_ptr("waitAll")));
        registry.push(BuiltinSpec::global_constructor(
            "Function",
            BuiltinCtorSlot::FunctionConstructor,
            1,
            1,
            fn_ptr("Function"),
        ));
        registry.push(BuiltinSpec::global_constructor(
            "Error",
            BuiltinCtorSlot::ErrorConstructor,
            1,
            1,
            fn_ptr("Error"),
        ));
        registry.push(BuiltinSpec::global_constructor(
            "Symbol",
            BuiltinCtorSlot::SymbolConstructor,
            0,
            1,
            fn_ptr("Symbol"),
        ));
        registry.push(BuiltinSpec::global_constructor(
            "TypeError",
            BuiltinCtorSlot::TypeErrorConstructor,
            1,
            1,
            fn_ptr("TypeError"),
        ));
        registry.push(BuiltinSpec::function_proto_method("toSource", 0, fn_ptr("toSource")));
        registry.push(BuiltinSpec::error_proto_method("toSource", 0, fn_ptr("toSource")));
        registry.push(BuiltinSpec::reflect_method("apply", 3, fn_ptr("apply")));
        registry.push(BuiltinSpec::console_method("log", 1, fn_ptr("log")));
        registry.push(BuiltinSpec::shadow_realm_proto_method("evaluate", 1, fn_ptr("evaluate")));
        registry.push(BuiltinSpec::ctor_method(
            "isInteger",
            BuiltinCtorSlot::NumberConstructor,
            1,
            fn_ptr("isInteger"),
        ));
        registry.push(BuiltinSpec::proto_method(
            "toFixed",
            BuiltinCtorSlot::NumberConstructor,
            1,
            fn_ptr("toFixed"),
        ));
        registry.push(BuiltinSpec::ctor_const(
            "EPSILON",
            BuiltinCtorSlot::NumberConstructor,
            BuiltinConstValue::Float(2.220446049250313e-16),
        ));
        registry.push(BuiltinSpec::proto_symbol_method(
            "[Symbol.iterator]",
            BuiltinCtorSlot::StringConstructor,
            0,
            0,
            fn_ptr("iterator"),
        ));
        registry.push(BuiltinSpec::proto_accessor_getter(
            "source",
            BuiltinCtorSlot::RegExpConstructor,
            fn_ptr("source"),
        ));
        registry.push(BuiltinSpec::ctor_accessor_getter(
            "lastMatch",
            BuiltinCtorSlot::RegExpConstructor,
            fn_ptr("lastMatch"),
        ));
        registry.push(BuiltinSpec::ctor_accessor_getset(
            "input",
            BuiltinCtorSlot::RegExpConstructor,
            fn_ptr("input"),
            fn_ptr("setInput"),
        ));
        registry.push(BuiltinSpec::ctor_symbol_getter(
            "get [Symbol.species]",
            BuiltinCtorSlot::RegExpConstructor,
            10,
            fn_ptr("species"),
        ));
        registry.push(BuiltinSpec::global_value("Math", BuiltinCtorSlot::MathObject));
        assert_eq!(registry.by_target(BuiltinTarget::GlobalFunction).count(), 2);
        assert_eq!(registry.by_target(BuiltinTarget::GlobalConstructor).count(), 5);
        assert_eq!(registry.by_target(BuiltinTarget::ObjectProtoMethod).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::FunctionProtoMethod).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::ErrorProtoMethod).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::ReflectMethod).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::ConsoleMethod).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::ShadowRealmProtoMethod).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::CtorMethod).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::ProtoMethod).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::CtorConst).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::ProtoSymbolMethod).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::ProtoAccessorGetter).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::CtorAccessorGetter).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::CtorAccessorGetset).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::CtorSymbolGetter).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::GlobalValue).count(), 1);
        assert_eq!(registry.specs().len(), 22);
    }
}
