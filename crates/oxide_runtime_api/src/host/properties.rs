//! 属性解析、访问、代理 trap、原型与属性定义子 trait。

use oxide_types::error::VmError;
use oxide_types::object::{JsObject, PropAttributes};
use oxide_types::value::JsValue;

/// 属性解析 / 属性访问 / 原型与扩展性 / 属性定义。
pub trait HostProperties {
    fn property_key_si(&mut self, val: JsValue) -> u32;
    /// ToPropertyKey 完整路径：键值 → 内部属性键 si。对象经 ToPrimitive(string
    /// hint)，转换异常以 `Err` 返回（调用方须取 `take_uncaught_value` 传播原异常）。
    /// 与 `property_key_si` 的区别：后者对转换失败退化为空键，不传播异常。
    fn to_property_key_si(&mut self, val: JsValue) -> Result<u32, VmError>;
    /// 字符串→键规范化：规范数字串（`"5"`）映射整数键，其余文本以 `encode_key`
    /// 形态入键空间（无 FFFD 的良形文本恒等，含 FFFD 与运行时单元路径同形态，
    /// 见 `string_key_units`）。
    /// 供建键入口（fromEntries/json/rest excluded）与 `property_key_si` 的字符串分支统一口径。
    fn string_key_si(&mut self, s: &str) -> u32;
    fn resolve_property(&self, obj: &JsObject, prop_name_si: u32) -> Option<JsValue>;
    /// 存在性判定（规范 HasProperty）：自身与原型链任一层 P 为自有属性即存在；
    /// 数组元素区 hole 视同缺失，TypedArray 整数索引按视图长度判在界。
    ///
    /// deferred namespace 目标先触发 `EnsureDeferredNamespaceEvaluation`（cyclic
    /// 守卫抛 TypeError / 失败缓存原值重抛），触发失败以 `Err` 返回。
    fn has_property(&mut self, obj: &JsObject, prop_name_si: u32) -> Result<bool, VmError>;
    fn get_own_property_slot(&self, obj: &JsObject, prop_name_si: u32) -> Option<u32>;
    /// 判定 mapped arguments 映射是否存活：创建帧仍在帧栈上且帧身份匹配。
    ///
    /// # 边界与前提
    /// - `state` 为 arguments 对象 `native_data` 中的同步状态盒；`frame_depth`
    ///   为创建帧下标，帧弹出后映射失效。
    fn arguments_mapping_alive(&self, state: &oxide_types::arguments_map::ArgumentsMapState) -> bool;
    /// 判定帧栈下标 `frame_depth` 处的帧是否为顶帧（当前帧）。
    ///
    /// # 边界与前提
    /// - `frame_depth` 为创建帧在帧栈中的下标；帧弹出后下标越界返回 `false`。
    fn is_top_frame(&self, frame_depth: u32) -> bool;

    fn ordinary_get(&mut self, obj: &JsObject, prop_name_si: u32, receiver: JsValue) -> Result<JsValue, VmError>;
    /// `strict` 为写方严格模式：写失败时严格抛错，sloppy 静默 no-op。内置调用方
    /// 一律传 true（内置写语义恒抛错，与调用上下文模式无关）。
    fn ordinary_set(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, receiver: JsValue, strict: bool,
    ) -> Result<(), VmError>;
    /// `[[Set]]` 的 receiver 数据分支 consult（OrdinarySetWithOwnDescriptor 步
    /// 2.c–h）：receiver 为代理时经 gOPD trap 判既有描述符——缺失走
    /// CreateDataProperty（defineProperty trap 携完整描述符），可写数据走
    /// Receiver[[DefineOwnProperty]](P, {value: V})（部分描述符），访问器 /
    /// 不可写数据使 `[[Set]]` 返 false。
    ///
    /// # 返回值
    /// - `Ok(true)` 成功；`Ok(false)` `[[Set]]` 应返 false（sloppy 静默）；
    ///   `Err` 为 TypeError（trap 调用失败或不变量检查不符）。
    ///
    /// # 边界与前提
    /// - `receiver` 须为带状态盒的 Proxy 对象（调用方以 `is_proxy_obj` 保证入口）。
    ///
    /// # 副作用
    /// - 可能执行用户 trap 代码（gOPD / defineProperty，含分配与 GC）；可能写
    ///   receiver 的 target 属性存储。
    fn proxy_set_via_receiver(&mut self, receiver: &JsObject, prop_name_si: u32, val: JsValue)
        -> Result<bool, VmError>;

    /// Proxy trap 调用：从 handler 读 trap 值并同步调用（this 为 handler）。
    ///
    /// # 边界与前提
    /// - `proxy` 须为带状态盒的 Proxy 对象（调用方以 `is_proxy_obj` 保证入口）。
    ///
    /// # 副作用
    /// - 执行用户 trap 代码（含分配与 GC）；trap 值 undefined/null 返 `None`
    ///   （落穿普通行为），revoked 抛 TypeError。
    fn proxy_call_trap(
        &mut self, proxy: &JsObject, trap_name_si: u32, args: &[JsValue],
    ) -> Result<Option<JsValue>, VmError>;
    /// Proxy trap 返回值布尔投影：非布尔返回抛 TypeError。
    fn proxy_trap_bool_result(&self, result: JsValue, trap_name: &str) -> Result<bool, VmError>;

    /// `[[GetPrototypeOf]]`：返回对象的 prototype（对象或 null）；代理经
    /// getPrototypeOf trap 路由——缺失落穿 target 的 `[[GetPrototypeOf]]`，
    /// trap 返值须为对象或 null，否则抛 TypeError；target 不可扩展时 trap
    /// 结果须与 target 原型 SameValue，否则抛 TypeError。
    ///
    /// # 边界与前提
    /// - `obj` 须为存活对象；代理的 target 由构造器校验为非空对象指针。
    ///
    /// # 副作用
    /// - 可能执行用户 trap 代码（含分配与 GC）；revoked 抛 TypeError。
    fn get_prototype_of(&mut self, obj: &JsObject) -> Result<JsValue, VmError>;
    /// `[[SetPrototypeOf]]`：设置 prototype（对象或 null）。
    ///
    /// # 返回值
    /// - `Ok(true)` 设置成功；`Ok(false)` 未设置（不可扩展且新旧原型不同，
    ///   或新原型已在原型链上构成环）；`Err` 为 TypeError（trap 报告与
    ///   target 实际状态不一致等）。
    ///
    /// # 边界与前提
    /// - `proto` 须为对象或 null（调用方入口校验）。
    ///
    /// # 副作用
    /// - 可能执行用户 trap 代码（含分配与 GC）；revoked 抛 TypeError。
    fn set_prototype_of(&mut self, obj: &mut JsObject, proto: JsValue) -> Result<bool, VmError>;
    /// `[[IsExtensible]]`：返回可扩展标志；代理经 isExtensible trap 路由
    /// （结果经布尔投影，报告须与 target 实际可扩展状态一致，不一致抛
    /// TypeError），trap 缺失落穿 target。
    ///
    /// # 副作用
    /// - 可能执行用户 trap 代码（含分配与 GC）；revoked 抛 TypeError。
    fn is_extensible(&mut self, obj: &JsObject) -> Result<bool, VmError>;
    /// `[[PreventExtensions]]`：置不可扩展标志并返回状态（普通对象恒 true；
    /// 代理经 preventExtensions trap 路由，结果经布尔投影，trap 报 true 而
    /// target 可扩展时抛 TypeError），trap 缺失落穿 target 的普通
    /// preventExtensions。
    ///
    /// # 返回值
    /// - `Ok(true)` 成功置不可扩展；`Ok(false)` 代理 trap 报 false（未置位）；
    ///   `Err` 为 TypeError 或 trap 异常。
    ///
    /// # 副作用
    /// - 可能执行用户 trap 代码（含分配与 GC）；revoked 抛 TypeError。
    fn prevent_extensions(&mut self, obj: &mut JsObject) -> Result<bool, VmError>;
    /// `[[OwnPropertyKeys]]`：返回自身属性键列表（JS 可见键值，整数键升序
    /// 在前、字符串键插入序、Symbol 键插入序）；代理经 ownKeys trap 路由
    /// （缺失落穿 target 自身键，重复键与不可配置键做不变量检查）。
    ///
    /// # 副作用
    /// - 可能执行用户 trap 代码（含分配与 GC）；revoked 抛 TypeError。
    fn own_keys(&mut self, obj: &JsObject) -> Result<Vec<JsValue>, VmError>;
    /// `[[GetOwnProperty]]`：返回自身属性描述符对象（JS 可见形态）；缺失
    /// 返回 `Ok(None)`；代理经 getOwnPropertyDescriptor trap 路由（缺失
    /// 落穿 target 自身描述符，undefined 与对象返值做不变量交叉检查）。
    ///
    /// # 副作用
    /// - 可能执行用户 trap 代码（含分配与 GC）；revoked 抛 TypeError。
    fn get_own_property_desc(&mut self, obj: &JsObject, key_si: u32) -> Result<Option<JsValue>, VmError>;
    /// `[[Delete]]`：删除自身属性并投影为布尔（成功 true、不可配置 false）；
    /// 代理经 deleteProperty trap 路由（缺失落穿 target 普通删除，报 true
    /// 时 target 自身属性不可配置或 target 不可扩展抛 TypeError）。
    ///
    /// # 副作用
    /// - 可能执行用户 trap 代码（含分配与 GC）；revoked 抛 TypeError。
    fn delete_own(&mut self, obj: &mut JsObject, key_si: u32) -> Result<bool, VmError>;

    fn define_data_property(
        &mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue, attributes: PropAttributes,
    ) -> Result<(), VmError>;
    fn define_accessor_property(
        &mut self, obj: &mut JsObject, prop_name_si: u32, get: JsValue, set: JsValue, attributes: PropAttributes,
    ) -> Result<(), VmError>;
    fn set_or_create_prop_value(&mut self, obj: &mut JsObject, prop_name_si: u32, val: JsValue);
    /// 全局 builtin 属性 A 侧写/删成功后，把当前帧对应镜像槽反向同步为 `val`
    ///（维护"槽 = A 侧原始存储"不变式）。
    ///
    /// # 边界与前提
    /// - `obj` 非会话全局对象时立即 no-op（接收者指针判等，热路径零额外成本）。
    /// - 键未登记在活动模块 builtin 镜像名集时无槽可写，no-op。
    /// # 副作用
    /// - 写当前帧寄存器文件的镜像槽。
    fn sync_global_builtin_mirror(&mut self, obj: &JsObject, key_si: u32, val: JsValue);
}
