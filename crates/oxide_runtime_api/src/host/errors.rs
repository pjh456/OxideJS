//! 错误处理与执行状态子 trait。

use oxide_types::error::VmError;
use oxide_types::object::{Cell, JsObject};
use oxide_types::value::JsValue;

/// 错误处理 / 执行状态。
pub trait HostErrors {
    fn checked_object_ptr(&mut self, val: JsValue, error_msg: &str) -> Result<Option<*mut JsObject>, VmError>;
    /// 读当前分派指令位置（pc）。供有界强转调用方在强转前后采样：深度 0
    /// 用户回调抛错已就地展开时 pc 必已变化，调用方须立即停止执行后续步骤
    /// （强转结果为残值，继续即假值写或二次抛错）。
    fn pc(&self) -> usize;
    fn raise_type_error(&mut self, msg: &str) -> Result<(), VmError>;
    /// 恢复已捕获的原始异常值（强转失败载荷）并走异常展开，保原值 kind：
    /// 深度 0 置原值入异常通道就地展开到外围 catch；深度 >0 返回 kind 前缀
    /// 文本，由原生调用边界恢复为异常对象。
    ///
    /// # 边界与前提
    /// - `exc` 须为调用方已提取的原始异常值（如经 `take_uncaught_value`）；
    ///   本入口不重取 uncaught 槽。
    ///
    /// # 副作用
    /// - 深度 0 写 `exception_value`/`pending_error_kind`，pc 经展开改写。
    fn raise_captured(&mut self, exc: JsValue) -> Result<(), VmError>;
    fn error_message_text(&self, kind: &str, msg: &str) -> String;
    fn call_stack_function_names(&self) -> Vec<String>;
    /// 函数对象是否为严格模式函数（经子模块 `is_strict` 判定）；native 函数
    /// （无子模块）视为严格。供 caller/arguments 受限访问器按严格性分流抛错。
    fn function_is_strict(&self, obj: &JsObject) -> bool;
    /// caller/arguments 访问是否受限：严格函数对象，或生成器 / 异步 /
    /// 异步生成器函数对象（[[Prototype]] 为三个动态函数原型之一）。
    /// 原型经 [[GetPrototypeOf]] 路由判定（代理函数对象经 getPrototypeOf trap）。
    fn function_is_restricted(&mut self, obj: &JsObject) -> Result<bool, VmError>;
    fn step_rng(&mut self);
    fn math_rng_value(&self) -> f64;
    fn sub_module_function_name(&self, gen: u32, sub_idx: u16) -> String;
    /// 取当前字节码帧 `cell_stack.last()[cell_idx]` 的共享 cell 指针。
    ///
    /// # 边界与前提
    /// - 仅在同一 VM 世代的字节码帧执行期读取：native 调用不压 `cell_stack`，故
    ///   builtin 内读到的是调用方模块帧；`cell_idx` 越界或槽为空返回 `None`。
    fn module_frame_cell(&self, cell_idx: u32) -> Option<*mut Cell>;
}
