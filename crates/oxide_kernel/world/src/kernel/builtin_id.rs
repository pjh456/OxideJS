//! 内置对象单表生成：`builtin_table` 的 129 行（变体名、判别值、`BuiltinWorld`
//! 字段名、脏家族）生成 `BuiltinId`、`NUM_BUILTINS`、`ALL`、`family()` 映射与
//! `BuiltinWorld` 的 P 字段、`get_by_id`、`all_p_fields`；`builtin_families`
//! 的 26 个家族对生成 `BuiltinFamily` 与 `BuiltinDirtySet`。另有世代快照
//! （`BuiltinSnapshot`）。新增内置对象只需在表加一行，构造与重建的逐字段
//! 特形留在 construct/rebuild/bind。

use oxide_types::mem::P;
use oxide_types::object::JsObject;

use crate::builtin::BuiltinWorld;

/// 内置对象单表：每行「变体名 = 判别值 => BuiltinWorld 字段名 : 脏家族;」。
/// 判别值即数组下标，字段名与 `BuiltinWorld` P 字段一一对应，家族名取自
/// `builtin_families`。分组注释在宏展开前被词法器剥离，可自由插入行间。
/// 接收吞噬器路径与选择子，把全部行内联成一次吞噬器调用。
#[macro_export]
macro_rules! builtin_table {
    ($eat:ident ($sel:ident)) => {
        $eat!(@p ($sel)
        // ── 基础 proto 与构造器 ──
        ObjectProto = 0 => object_proto : Object;
        ArrayProto = 1 => array_proto : Array;
        FunctionProto = 2 => function_proto : Function;
        StringProto = 3 => string_proto : String;
        NumberProto = 4 => number_proto : Number;
        BooleanProto = 5 => boolean_proto : Boolean;
        ErrorProto = 6 => error_proto : ErrorFamily;
        SymbolProto = 7 => symbol_proto : SymbolFamily;
        ObjectConstructor = 8 => object_constructor : Object;
        ArrayConstructor = 9 => array_constructor : Array;
        FunctionConstructor = 10 => function_constructor : Function;
        StringConstructor = 11 => string_constructor : String;
        NumberConstructor = 12 => number_constructor : Number;
        BooleanConstructor = 13 => boolean_constructor : Boolean;
        ErrorConstructor = 14 => error_constructor : ErrorFamily;
        SymbolConstructor = 15 => symbol_constructor : SymbolFamily;
        // ── Error 子类型（SuppressedError 原型在 75） ──
        TypeErrorProto = 16 => type_error_proto : ErrorFamily;
        ReferenceErrorProto = 17 => reference_error_proto : ErrorFamily;
        RangeErrorProto = 18 => range_error_proto : ErrorFamily;
        SyntaxErrorProto = 19 => syntax_error_proto : ErrorFamily;
        UriErrorProto = 20 => uri_error_proto : ErrorFamily;
        EvalErrorProto = 21 => eval_error_proto : ErrorFamily;
        // ── 全局单例与 Date/Set/Map/RegExp ──
        MathObject = 22 => math_object : Math;
        JsonObject = 23 => json_object : Json;
        DateConstructor = 24 => date_constructor : Date;
        DateProto = 25 => date_proto : Date;
        SetConstructor = 26 => set_constructor : Set;
        SetProto = 27 => set_proto : Set;
        MapConstructor = 28 => map_constructor : Map;
        MapProto = 29 => map_proto : Map;
        RegExpConstructor = 30 => regexp_constructor : Regexp;
        RegExpProto = 31 => regexp_proto : Regexp;
        // ── ArrayBuffer / DataView ──
        ArrayBufferConstructor = 32 => array_buffer_constructor : ArrayBuffer;
        ArrayBufferProto = 33 => array_buffer_proto : ArrayBuffer;
        DataViewConstructor = 34 => data_view_constructor : DataView;
        DataViewProto = 35 => data_view_proto : DataView;
        // ── TypedArray 家族（TypedArrayConstructor 在 128） ──
        TypedArrayProto = 36 => typed_array_proto : TypedArrayFamily;
        Int8ArrayConstructor = 37 => int8array_constructor : TypedArrayFamily;
        Int8ArrayProto = 38 => int8array_proto : TypedArrayFamily;
        Uint8ArrayConstructor = 39 => uint8array_constructor : TypedArrayFamily;
        Uint8ArrayProto = 40 => uint8array_proto : TypedArrayFamily;
        Uint8ClampedArrayConstructor = 41 => uint8clampedarray_constructor : TypedArrayFamily;
        Uint8ClampedArrayProto = 42 => uint8clampedarray_proto : TypedArrayFamily;
        Int16ArrayConstructor = 43 => int16array_constructor : TypedArrayFamily;
        Int16ArrayProto = 44 => int16array_proto : TypedArrayFamily;
        Uint16ArrayConstructor = 45 => uint16array_constructor : TypedArrayFamily;
        Uint16ArrayProto = 46 => uint16array_proto : TypedArrayFamily;
        Int32ArrayConstructor = 47 => int32array_constructor : TypedArrayFamily;
        Int32ArrayProto = 48 => int32array_proto : TypedArrayFamily;
        Uint32ArrayConstructor = 49 => uint32array_constructor : TypedArrayFamily;
        Uint32ArrayProto = 50 => uint32array_proto : TypedArrayFamily;
        Float32ArrayConstructor = 51 => float32array_constructor : TypedArrayFamily;
        Float32ArrayProto = 52 => float32array_proto : TypedArrayFamily;
        Float64ArrayConstructor = 53 => float64array_constructor : TypedArrayFamily;
        Float64ArrayProto = 54 => float64array_proto : TypedArrayFamily;
        BigInt64ArrayConstructor = 55 => bigint64array_constructor : TypedArrayFamily;
        BigInt64ArrayProto = 56 => bigint64array_proto : TypedArrayFamily;
        BigUint64ArrayConstructor = 57 => biguint64array_constructor : TypedArrayFamily;
        BigUint64ArrayProto = 58 => biguint64array_proto : TypedArrayFamily;
        // ── Temporal 家族（BigInt 桩对象在 67-68，归 Stubs 家族） ──
        TemporalObject = 59 => temporal_object : Temporal;
        TemporalNowObject = 60 => temporal_now_object : Temporal;
        InstantConstructor = 61 => instant_constructor : Temporal;
        InstantProto = 62 => instant_proto : Temporal;
        PlainDateConstructor = 63 => plain_date_constructor : Temporal;
        PlainDateProto = 64 => plain_date_proto : Temporal;
        PlainTimeConstructor = 65 => plain_time_constructor : Temporal;
        PlainTimeProto = 66 => plain_time_proto : Temporal;
        BigIntConstructor = 67 => bigint_constructor : Stubs;
        BigIntProto = 68 => bigint_proto : Stubs;
        DurationConstructor = 69 => duration_constructor : Temporal;
        DurationProto = 70 => duration_proto : Temporal;
        ZonedDateTimeConstructor = 71 => zoned_date_time_constructor : Temporal;
        ZonedDateTimeProto = 72 => zoned_date_time_proto : Temporal;
        PlainDateTimeConstructor = 73 => plain_date_time_constructor : Temporal;
        PlainDateTimeProto = 74 => plain_date_time_proto : Temporal;
        SuppressedErrorProto = 75 => suppressed_error_proto : ErrorFamily;
        Console = 76 => console_object : Console;
        PlainMonthDayConstructor = 77 => plain_month_day_constructor : Temporal;
        PlainMonthDayProto = 78 => plain_month_day_proto : Temporal;
        PlainYearMonthConstructor = 79 => plain_year_month_constructor : Temporal;
        PlainYearMonthProto = 80 => plain_year_month_proto : Temporal;
        // ── SharedArrayBuffer / Atomics ──
        SharedArrayBufferProto = 81 => shared_array_buffer_proto : SharedArrayBuffer;
        SharedArrayBufferConstructor = 82 => shared_array_buffer_constructor : SharedArrayBuffer;
        AtomicsObject = 83 => atomics_object : Atomics;
        // ── 异步迭代器原型（集合迭代器原型在 119-124，同归 Object 家族） ──
        AsyncIteratorProto = 84 => async_iterator_proto : Object;
        // ── MessageChannel / BroadcastChannel（内核接线占位） ──
        MessagePortProto = 85 => message_port_proto : MessageChannel;
        MessageChannelCtor = 86 => message_channel_constructor : MessageChannel;
        BroadcastChannelProto = 87 => broadcast_channel_proto : BroadcastChannel;
        BroadcastChannelCtor = 88 => broadcast_channel_constructor : BroadcastChannel;
        // ── Event 家族 ──
        EventProto = 89 => event_proto : Event;
        EventCtor = 90 => event_constructor : Event;
        MessageEventProto = 91 => message_event_proto : Event;
        MessageEventCtor = 92 => message_event_constructor : Event;
        ErrorEventProto = 93 => error_event_proto : Event;
        ErrorEventCtor = 94 => error_event_constructor : Event;
        CustomEventProto = 95 => custom_event_proto : Event;
        CustomEventCtor = 96 => custom_event_constructor : Event;
        EventTargetProto = 97 => event_target_proto : Event;
        // ── Intl 家族 ──
        IntlObject = 98 => intl_object : Intl;
        NumberFormatConstructor = 99 => number_format_constructor : Intl;
        NumberFormatProto = 100 => number_format_proto : Intl;
        DateTimeFormatConstructor = 101 => date_time_format_constructor : Intl;
        DateTimeFormatProto = 102 => date_time_format_proto : Intl;
        CollatorConstructor = 103 => collator_constructor : Intl;
        CollatorProto = 104 => collator_proto : Intl;
        PluralRulesConstructor = 105 => plural_rules_constructor : Intl;
        PluralRulesProto = 106 => plural_rules_proto : Intl;
        ListFormatConstructor = 107 => list_format_constructor : Intl;
        ListFormatProto = 108 => list_format_proto : Intl;
        RelativeTimeFormatConstructor = 109 => relative_time_format_constructor : Intl;
        RelativeTimeFormatProto = 110 => relative_time_format_proto : Intl;
        DisplayNamesConstructor = 111 => display_names_constructor : Intl;
        DisplayNamesProto = 112 => display_names_proto : Intl;
        SegmenterConstructor = 113 => segmenter_constructor : Intl;
        SegmenterProto = 114 => segmenter_proto : Intl;
        LocaleConstructor = 115 => locale_constructor : Intl;
        LocaleProto = 116 => locale_proto : Intl;
        DurationFormatConstructor = 117 => duration_format_constructor : Intl;
        DurationFormatProto = 118 => duration_format_proto : Intl;
        // ── 迭代器原型（归 Object 家族） ──
        IteratorProto = 119 => iterator_proto : Object;
        ArrayIteratorProto = 120 => array_iterator_proto : Object;
        MapIteratorProto = 121 => map_iterator_proto : Object;
        SetIteratorProto = 122 => set_iterator_proto : Object;
        StringIteratorProto = 123 => string_iterator_proto : Object;
        RegExpStringIteratorProto = 124 => regexp_string_iterator_proto : Object;
        IteratorHelperProto = 125 => iterator_helper_proto : Object;
        DisposableStackProto = 126 => disposable_stack_proto : Object;
        AsyncDisposableStackProto = 127 => async_disposable_stack_proto : Object;
        TypedArrayConstructor = 128 => typed_array_constructor : TypedArrayFamily;
        );
    };
}

/// 脏家族表：每对「家族名, `BuiltinDirtySet` 字段名」，顺序即家族下标。
/// global 不在表内（无对应 P 字段），由 session 单独判脏。接收吞噬器路径，
/// 把全部家族对内联成一次吞噬器调用。
#[macro_export]
macro_rules! builtin_families {
    ($eat:ident) => {
        $eat!(@p ()
        (Object, object),
        (Array, array),
        (Function, function),
        (String, string),
        (Number, number),
        (Boolean, boolean),
        (ErrorFamily, error_family),
        (SymbolFamily, symbol_family),
        (Math, math),
        (Json, json),
        (Date, date),
        (Set, set),
        (Map, map),
        (Regexp, regexp),
        (ArrayBuffer, array_buffer),
        (SharedArrayBuffer, shared_array_buffer),
        (Atomics, atomics),
        (DataView, data_view),
        (TypedArrayFamily, typed_array_family),
        (Temporal, temporal),
        (Stubs, stubs),
        (Console, console),
        (MessageChannel, message_channel),
        (BroadcastChannel, broadcast_channel),
        (Event, event),
        (Intl, intl),
        );
    };
}

/// 家族表生成器：吃掉 `builtin_families` 的家族对，生成 `BuiltinFamily`、
/// `NUM_BUILTIN_FAMILIES` 与 `BuiltinDirtySet` 及其构造/查询方法。
macro_rules! builtin_family_rows {
    (@p () $( ( $fam:ident , $field:ident ) , )+ ) => {
        /// 内置对象脏家族：`BuiltinDirtySet` 各 builtin 位的判别值，下标即
        /// `from_family_flags` 的数组下标。
        #[repr(u8)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum BuiltinFamily {
            $( $fam , )+
        }

        /// 脏家族数（`BuiltinDirtySet` 的 builtin 位数，不含 global）。
        pub const NUM_BUILTIN_FAMILIES: usize = [ $( stringify!($fam) ),+ ].len();

        /// 按 builtin 家族划分的脏标记位集合：运行期哪些内置对象被用户代码修改过。
        ///
        /// `any_builtin_dirty` 只关注 builtin world 内部对象，`any` 额外包含 global object。
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct BuiltinDirtySet {
            $( pub $field : bool , )+
            pub global : bool,
        }

        impl BuiltinDirtySet {
            /// 由家族脏位数组构造；global 不在表内，置 false 后由调用方单独赋值。
            pub const fn from_family_flags(flags: [bool; NUM_BUILTIN_FAMILIES]) -> Self {
                Self {
                    $( $field : flags[BuiltinFamily::$fam as usize] , )+
                    global : false,
                }
            }

            /// 全部家族位与 global 均置脏的集合。
            ///
            /// wrapper 本体被写无法按世代定位到具体家族（写的是 wrapper 自身而非所属
            /// P 对象），脏检测收缩为全量重建，保证全部复用键都经过失效流程、无旧
            /// wrapper 被复用回新原型。
            pub fn all_dirty() -> Self {
                Self {
                    $( $field : true , )+
                    global : true,
                }
            }

            /// 是否存在任何 builtin world 内部对象被污染（不含 global object）。
            pub fn any_builtin_dirty(&self) -> bool {
                $( self.$field || )+ false
            }

            /// 是否存在任何污染（builtin world 或 global object）。
            pub fn any(&self) -> bool {
                self.any_builtin_dirty() || self.global
            }

            /// 按家族查脏位：对 [`BuiltinFamily`] 穷尽匹配，家族表加行自动覆盖。
            pub const fn is_dirty(&self, fam: BuiltinFamily) -> bool {
                match fam {
                    $( BuiltinFamily::$fam => self.$field, )+
                }
            }
        }
    };
}

/// 单表展开入口：`builtin_rows!(kernel)` 在 kernel 模块生成 `BuiltinId`、
/// `NUM_BUILTINS`、`ALL`、`family()` 与家族表产物；`builtin_rows!(world)` 在
/// builtin world 模块生成 `BuiltinWorld` 的 P 字段、`get_by_id` 与
/// `all_p_fields`。两处共用 `builtin_table!` 的同一份行。
#[macro_export]
macro_rules! builtin_rows {
    (kernel) => {
        $crate::builtin_table!(builtin_rows_eat(kernel));
    };
    (world) => {
        $crate::builtin_table!(builtin_rows_eat(world));
    };
}

/// 表行吞噬器：把 `builtin_table!()` 的行收进累加器，收完后按选择子（kernel
/// 或 world）展开对应产物。
#[macro_export]
macro_rules! builtin_rows_eat {
    (@p (kernel) $( $name:ident = $val:literal => $field:ident : $fam:ident ; )+ ) => {
        /// 内置对象枚举 id，与 `BuiltinWorld` 中的存储槽一一对应。
        ///
        /// 覆盖各构造器/原型、Error 家族（含 SuppressedError 原型）、集合类型与
        /// TypedArray 家族；`repr(u8)` 使其可直接作为数组下标（`u8` 值即下标）。
        #[repr(u8)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum BuiltinId {
            $( $name = $val , )+
        }

        impl BuiltinId {
            /// 全部内置对象的 id 常量表，供快照/脏检查按序遍历。
            /// 顺序必须与枚举判别值一致（`ALL[i]` 的 `u8` 值 == `i`）：
            /// 快照数组按下标填充，脏检查按下标回读，错位会误判 builtin 家族永久脏。
            pub const ALL: [BuiltinId; NUM_BUILTINS] = [ $( BuiltinId::$name ),+ ];

            /// 该 id 所属的脏家族（`BuiltinDirtySet` 的位）。
            pub const fn family(self) -> BuiltinFamily {
                match self {
                    $( BuiltinId::$name => BuiltinFamily::$fam , )+
                }
            }
        }

        /// 内置对象槽数。新增内置对象只需在 `builtin_table` 加一行。
        pub const NUM_BUILTINS: usize = [ $( stringify!($name) ),+ ].len();

        builtin_families!(builtin_family_rows);
    };
    (@p (world) $( $name:ident = $val:literal => $field:ident : $fam:ident ; )+ ) => {
        /// 全部内置对象（原型、构造器、全局单例 Math/JSON 与 stub 对象）的持有者。
        ///
        /// 每个 session 独立持有自己的 `BuiltinWorld`，保证 session 间内置对象隔离；
        /// 由 [`BuiltinWorld::new`] 全量构造，或 [`BuiltinWorld::rebuild_with_dirty`] 按脏标记部分重建。
        pub struct BuiltinWorld {
            $( pub $field : P<JsObject> , )+
            /// `String.prototype[@@iterator]` 默认迭代器函数对象的裸指针，绑定层安装方法时
            /// 捕获写入。wrapper 本体归 `leaked_objects` 释放登记表所有，session 收尾统一释放。
            ///
            /// 字符串迭代器协议判定（判断某函数是否就是该默认迭代器）按指针与
            /// 本值比较：默认迭代器正是 @@iterator 槽存储的值本身（槽值与迭代器函数
            /// 同一对象），无法像集合迭代器那样复用"与迭代器原型槽比较"的判法，
            /// 故独立存一份指针。`Cell` 供绑定层经 `&Arc<BuiltinWorld>` 共享引用写入。
            pub string_default_iterator : std::cell::Cell<*const JsObject>,
            /// `%ThrowTypeError%` 函数对象裸指针：Function.prototype 的 caller/arguments
            /// 受限访问器与 unmapped arguments.callee 访问器共享同一对象（跨形态恒等）。
            /// 绑定层安装访问器时写入，运行期创建 arguments 对象时读取；wrapper 本体归
            /// `leaked_objects` 释放登记表所有，session 收尾统一释放。
            pub throw_type_error : std::cell::Cell<*const JsObject>,
            pub stub_objects : Vec<P<JsObject>>,
            /// 释放登记表（`Box::into_raw` 对象的清单，session 收尾统一释放，非内存泄漏）：
            /// 绑定层经 `Box::into_raw` 持有的函数/宿主对象（方法 wrapper、访问器、
            /// 错误构造器、Reflect/Iterator、内建原型构造器、`$262` 宿主等）。
            /// 这些对象本体在堆上、不属任何 arena，session 收尾时按表统一释放
            /// （属性区 + 本体）；选择性重建替换 world 时本表整体并入新 world
            /// （`inherit_leaked_objects`），仍由 session 收尾统一释放，不悬垂、不双放。
            ///
            /// 可复用 native 函数 wrapper 带复用键（[`FnWrapperKey`]）：选择性重建
            /// 重绑按键命中旧 wrapper，迁移到重建 P 对象槽位，登记表跨重建不增长。
            ///
            /// 每条目另记洁净世代基线：wrapper 本体被用户写会递增其世代（写的是
            /// wrapper 自身而非所属 P 对象），基线偏离即视为污染，选择性重建据此
            /// 失效复用键、强制新建 wrapper。
            pub(crate) leaked_objects : std::cell::RefCell<Vec<LeakedSlot>>,
        }

        impl BuiltinWorld {
            /// 枚举本 world 全部固定 P 对象字段（判别值序，跨重建不变）。
            ///
            /// # 注意事项
            /// session 收尾（`teardown_heap_data`）与选择性重建收尾（`retire_replaced`）
            /// 的 P 字段枚举唯一入口，`wrapper_family_of` 的家族下标亦按此序：
            /// 表加行即自动覆盖，无需在此同步。
            pub(crate) fn all_p_fields(&self) -> [&P<JsObject>; NUM_BUILTINS] {
                [ $( &self.$field ),+ ]
            }

            /// 按 [`BuiltinId`] 取对应内置对象的指针引用。
            pub fn get_by_id(&self, id: BuiltinId) -> &P<JsObject> {
                match id {
                    $( BuiltinId::$name => &self.$field , )+
                }
            }
        }
    };
}

// 编译期自检：ALL 必须与判别值 0..NUM_BUILTINS 严格同序（无换序、无重复、无遗漏）；
// 错位即快照/脏检查按下标误读，const 求值使错位直接成为编译错误。
const _: () = {
    let mut i = 0;
    while i < BuiltinId::ALL.len() {
        if BuiltinId::ALL[i] as usize != i {
            panic!("BuiltinId::ALL 顺序与判别值不一致");
        }
        i += 1;
    }
};

/// 供 reset 脏检查用的世代快照。
///
/// 维护注意：新增内置对象在 `builtin_table` 加行后，快照数组随 `NUM_BUILTINS`
/// 自动扩维；`KernelSession::dirty_since_snapshot()` 按家族列派生分组。
#[derive(Clone, Debug)]
pub struct BuiltinSnapshot {
    pub generations: [u32; NUM_BUILTINS],
    pub global_object_generation: u32,
    pub stub_objects_len: usize,
    pub stub_object_generations: Vec<u32>,
}

impl BuiltinSnapshot {
    pub(crate) fn gen(obj: &P<JsObject>) -> u32 {
        obj.generation()
    }

    /// 对给定 builtin world 与 global object 采集一份世代快照。
    pub fn new(world: &BuiltinWorld, global_object: &P<JsObject>) -> Self {
        let mut generations = [0u32; NUM_BUILTINS];
        for (i, id) in BuiltinId::ALL.iter().enumerate() {
            generations[i] = Self::gen(world.get_by_id(*id));
        }
        debug_assert_eq!(generations.len(), NUM_BUILTINS);
        Self {
            generations,
            global_object_generation: Self::gen(global_object),
            stub_objects_len: world.stub_objects.len(),
            stub_object_generations: world.stub_objects.iter().map(Self::gen).collect(),
        }
    }
}

builtin_rows!(kernel);

#[cfg(test)]
mod tests {
    use super::*;

    /// 槽对齐面：ALL 表与判别值 0..128 严格同序，快照数组随 NUM_BUILTINS
    /// 自动扩维、逐槽对齐。
    #[test]
    fn builtin_snapshot_all_slots_aligned() {
        assert_eq!(NUM_BUILTINS, 129);
        assert_eq!(BuiltinId::ALL.len(), NUM_BUILTINS);
        for i in 0..128usize {
            assert_eq!(BuiltinId::ALL[i] as usize, i);
        }
        assert_eq!(BuiltinId::ALL[81], BuiltinId::SharedArrayBufferProto);
        assert_eq!(BuiltinId::ALL[82], BuiltinId::SharedArrayBufferConstructor);
        assert_eq!(BuiltinId::ALL[83], BuiltinId::AtomicsObject);
        assert_eq!(BuiltinId::ALL[84], BuiltinId::AsyncIteratorProto);
        assert_eq!(BuiltinId::ALL[85], BuiltinId::MessagePortProto);
        assert_eq!(BuiltinId::ALL[86], BuiltinId::MessageChannelCtor);
        assert_eq!(BuiltinId::ALL[87], BuiltinId::BroadcastChannelProto);
        assert_eq!(BuiltinId::ALL[88], BuiltinId::BroadcastChannelCtor);
        assert_eq!(BuiltinId::ALL[89], BuiltinId::EventProto);
        assert_eq!(BuiltinId::ALL[90], BuiltinId::EventCtor);
        assert_eq!(BuiltinId::ALL[91], BuiltinId::MessageEventProto);
        assert_eq!(BuiltinId::ALL[92], BuiltinId::MessageEventCtor);
        assert_eq!(BuiltinId::ALL[93], BuiltinId::ErrorEventProto);
        assert_eq!(BuiltinId::ALL[94], BuiltinId::ErrorEventCtor);
        assert_eq!(BuiltinId::ALL[95], BuiltinId::CustomEventProto);
        assert_eq!(BuiltinId::ALL[96], BuiltinId::CustomEventCtor);
        assert_eq!(BuiltinId::ALL[97], BuiltinId::EventTargetProto);
        assert_eq!(BuiltinId::ALL[119], BuiltinId::IteratorProto);
        assert_eq!(BuiltinId::ALL[120], BuiltinId::ArrayIteratorProto);
        assert_eq!(BuiltinId::ALL[126], BuiltinId::DisposableStackProto);
        assert_eq!(BuiltinId::ALL[127], BuiltinId::AsyncDisposableStackProto);
        assert_eq!(BuiltinId::ALL[128], BuiltinId::TypedArrayConstructor);

        // 快照经 session 全量构造路径采集，generations 数组维度 = 槽数。
        use crate::kernel::KernelSession;
        use oxide_forge::{KernelConfig, KernelCore};
        let core = KernelCore::new(KernelConfig::minimal());
        let session = KernelSession::new(&core);
        assert_eq!(session.builtin_snapshot.generations.len(), NUM_BUILTINS);
    }
}
