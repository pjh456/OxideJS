//! `VmHost` 能力门面：builtins 依赖的 `Vm` 能力集合，按域拆分为子 trait，
//! [`VmHost`] 组合它们；trait 面向泛型而非对象安全。

mod atomics;
mod broadcast;
mod calls;
mod coercion;
mod dynamic_compile;
mod errors;
mod kernel;
mod properties;
mod registers;
mod symbols;
mod values;

pub use atomics::HostAtomics;
pub use broadcast::HostBroadcast;
pub use calls::HostCalls;
pub use coercion::HostCoercion;
pub use dynamic_compile::HostDynamicCompile;
pub use errors::HostErrors;
pub use kernel::HostKernel;
pub use properties::HostProperties;
pub use registers::HostRegisters;
pub use symbols::HostSymbols;
pub use values::HostValues;

use oxide_types::value::JsValue;

/// shape 节点只读投影：shape forge 节点字段的中立镜像（免跨 crate 引用具体类型）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeNode {
    /// shape 整数标识。
    pub id: u32,
    /// 本节点新增的属性名（字符串键 si；`u32::MAX` 为哨兵，表示无属性）。
    pub property_name: u32,
    /// 父 shape id（根节点为 `None`）。
    pub parent: Option<u32>,
    /// 根到本 shape 的非哨兵属性数。
    pub depth: u32,
}

/// 模块求值状态（per-module 防双求值）：键 = 模块规范路径。
///
/// `evaluated` 为真时 `namespace` 为已求值命名空间；为假时 `namespace` 承载
/// 启动中的 capability promise（TLA 模块挂起未结算），调用方据结算值取命名空间。
#[derive(Clone, Debug)]
pub struct ModuleEvalState {
    pub evaluated: bool,
    pub namespace: JsValue,
}

/// 模块记录求值状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleStatus {
    Linking,
    Evaluating,
    Evaluated,
    Error,
}

/// 模块记录：按规范路径保存求值结果，供后续导入直接读取。
#[derive(Clone, Debug)]
pub struct ModuleRecord {
    pub namespace: JsValue,
    pub error: Option<JsValue>,
    pub export_names: Vec<String>,
    pub status: ModuleStatus,
    /// `import.meta` 元数据对象：`__moduleMeta` 按路径懒建并写回，同模块恒同
    /// 对象；记录重写时由写入方携带，不随记录替换丢失。
    pub import_meta: Option<JsValue>,
    /// 来源模块的 ModuleSource 对象：`~source~` 哨兵读点按来源路径懒建并写回，
    /// 同一来源多次读取恒同对象；记录重写时由写入方携带，不随记录替换丢失。
    pub source_object: Option<JsValue>,
    /// 导出声明表（循环链接用）：`(导出名, 来源路径, 来源绑定, varlike)` 四元组，源序。
    /// 本地声明来源路径为空；star 来源导出名为 `"*"`；star-as 来源绑定为
    /// 命名空间哨兵；`varlike` 为 `"1"`/`"0"`。`__moduleDeclareExports` 在模块体
    /// 开始前写入，`__moduleResolveExport`、`__modulePreregPath` 与命名空间读取的
    /// 链解析据此游走。
    pub declared_exports: Vec<(String, String, String, String)>,
}

/// 内建对象种类：session builtin world 中 builtins 读取的原型与构造器槽位。
///
/// 变体与 builtin world 字段一一对应，仅覆盖 builtins 实际读取的槽位；
/// 新增内建读取面时在此追加变体（尾操作，零位移）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtoKind {
    // 基础原型
    ObjectProto,
    ArrayProto,
    FunctionProto,
    StringProto,
    NumberProto,
    BooleanProto,
    SymbolProto,
    BigIntProto,
    // 错误族原型
    ErrorProto,
    TypeErrorProto,
    ReferenceErrorProto,
    RangeErrorProto,
    SyntaxErrorProto,
    UriErrorProto,
    EvalErrorProto,
    SuppressedErrorProto,
    // 集合 / 正则 / 日期原型
    DateProto,
    SetProto,
    MapProto,
    RegExpProto,
    // 缓冲与视图原型
    ArrayBufferProto,
    SharedArrayBufferProto,
    DataViewProto,
    TypedArrayProto,
    Int8ArrayProto,
    Uint8ArrayProto,
    Uint8ClampedArrayProto,
    Int16ArrayProto,
    Uint16ArrayProto,
    Int32ArrayProto,
    Uint32ArrayProto,
    Float32ArrayProto,
    Float64ArrayProto,
    BigInt64ArrayProto,
    BigUint64ArrayProto,
    // Temporal 原型
    InstantProto,
    PlainDateProto,
    PlainTimeProto,
    DurationProto,
    ZonedDateTimeProto,
    PlainDateTimeProto,
    PlainMonthDayProto,
    PlainYearMonthProto,
    // 迭代器原型
    IteratorProto,
    ArrayIteratorProto,
    MapIteratorProto,
    SetIteratorProto,
    StringIteratorProto,
    RegExpStringIteratorProto,
    IteratorHelperProto,
    DisposableStackProto,
    AsyncDisposableStackProto,
    // 构造器
    RegExpConstructor,
    ArrayBufferConstructor,
    SharedArrayBufferConstructor,
    Int8ArrayConstructor,
    Uint8ArrayConstructor,
    Uint8ClampedArrayConstructor,
    Int16ArrayConstructor,
    Uint16ArrayConstructor,
    Int32ArrayConstructor,
    Uint32ArrayConstructor,
    Float32ArrayConstructor,
    Float64ArrayConstructor,
    BigInt64ArrayConstructor,
    BigUint64ArrayConstructor,
    // 消息通道原型
    MessagePortProto,
    // 广播通道原型
    BroadcastChannelProto,
    // 事件体系原型（EventTarget 原型不占 ProtoKind：builtins 不读它，
    // 绑定层直接访问 world 的 event_target_proto 槽）
    EventProto,
    MessageEventProto,
    ErrorEventProto,
    CustomEventProto,
    // Intl 十组构造器与原型（Intl 命名空间对象不占 ProtoKind：builtins 不读它，
    // 绑定层直接访问 world 的 intl_object 槽）
    NumberFormatConstructor,
    NumberFormatProto,
    DateTimeFormatConstructor,
    DateTimeFormatProto,
    CollatorConstructor,
    CollatorProto,
    PluralRulesConstructor,
    PluralRulesProto,
    ListFormatConstructor,
    ListFormatProto,
    RelativeTimeFormatConstructor,
    RelativeTimeFormatProto,
    DisplayNamesConstructor,
    DisplayNamesProto,
    SegmenterConstructor,
    SegmenterProto,
    LocaleConstructor,
    LocaleProto,
    DurationFormatConstructor,
    DurationFormatProto,
}

/// 动态编译脚本的调用形态：决定严格性是否随调用方传播，以及调用方词法环境
/// 是否随通道携带。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvalCallForm {
    /// 直接调用：内置 eval 本体被裸标识符直接调用，调用方严格性传播给 eval 代码。
    Direct,
    /// 间接调用：eval 经取值后调用（属性访问、可选链、转调），调用方严格性不传播。
    Indirect,
}

impl EvalCallForm {
    /// 是否随通道携带调用方词法环境：仅直接调用形态携带。
    #[inline]
    pub const fn carries_caller_env(&self) -> bool {
        matches!(self, Self::Direct)
    }
}

/// builtins 依赖的 `Vm` 能力门面：组合各能力子 trait，方法集合与拆分前一致。
///
/// 方法签名是 `Vm` 上同名固有方法的逐字节拷贝；各子 trait 由 `impl Host* for Vm`
/// 委托实现。门面保持 `&mut impl VmHost` 的泛型形态，非对象安全。
///
/// 边界：本门面是单 realm 接口——所有方法只作用于所属 VM 的当前 realm，
/// 不含跨 realm（跨线程）值传递方法。跨 realm 值传递由
/// `oxide_builtins_host::message_value` 的独立函数实现（源 realm 侧 `detach_message`、
/// 目标 realm 侧 `rehydrate_message`，经 `MessageValue` 中间表示），不挂子 trait，
/// 免污染单 realm 接口。门面亦无 realm 查找方法：`HostSymbols::realm_id` 只用于
/// 符号编码（符号身份 = (realm 编号, 局部下标) 的 realm 维度），不用于查找他
/// realm 对象。
pub trait VmHost:
    HostAtomics
    + HostBroadcast
    + HostCalls
    + HostCoercion
    + HostDynamicCompile
    + HostErrors
    + HostKernel
    + HostProperties
    + HostRegisters
    + HostSymbols
    + HostValues
{
}

/// 覆盖实现：实现全部子 trait 的类型自动满足门面，调用方无须手写 `impl VmHost`。
impl<
        T: HostAtomics
            + HostBroadcast
            + HostCalls
            + HostCoercion
            + HostDynamicCompile
            + HostErrors
            + HostKernel
            + HostProperties
            + HostRegisters
            + HostSymbols
            + HostValues,
    > VmHost for T
{
}
