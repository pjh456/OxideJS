//! 调用基础设施子 trait：函数调用、构造调用、模块求值与异常槽协议。

use oxide_types::error::VmError;
use oxide_types::object::JsObject;
use oxide_types::value::JsValue;

use super::{ModuleEvalState, ModuleRecord, ModuleStatus};

/// 调用基础设施：调用、构造、模块求值、异常槽。
pub trait HostCalls {
    fn call_function_sync(&mut self, callee: JsValue, receiver: JsValue, args: &[JsValue]) -> Result<JsValue, VmError>;
    /// 异步模块求值驱动：同步执行模块函数到静止并取结算命名空间。
    ///
    /// # 步骤
    /// 1. `call_function_sync(callee)`：TLA 模块返 capability promise（body 同步
    ///    执行到首个 AWAIT），同步模块返命名空间。
    /// 2. 返值为 promise 时单次 `drain_microtasks` 排空到静止，取结算值；
    ///    返值为命名空间时原样返回。
    ///
    /// # 边界与前提
    /// - 返值为 promise 且 drain 后仍 pending（宏任务挂起）时返该 promise
    ///   （不阻塞）；rejected 时取拒绝原因经 `Err` 上交。
    ///
    /// # 副作用
    /// - 可能执行用户模块代码（含分配与 GC）；drain 排空微任务队列。
    fn evaluate_module_async(&mut self, callee: JsValue) -> Result<JsValue, VmError>;
    /// 是否原生 Promise 对象（capability promise 判定）。
    fn is_promise_value(&self, v: JsValue) -> bool;
    /// 取 promise 结算值：`Some((is_fulfilled, value))`，pending 返 `None`。
    fn promise_settled_value(&self, promise: JsValue) -> Option<(bool, JsValue)>;
    /// 读 per-module 求值状态（键 = 模块规范路径）：`None` 未求值。
    fn get_module_eval_state(&self, path: &str) -> Option<ModuleEvalState>;
    /// 置 per-module 求值状态（键 = 模块规范路径）：`evaluated` 为真时
    /// `namespace` 为命名空间，为假时 `namespace` 承载 capability promise。
    fn set_module_eval_state(&mut self, path: &str, evaluated: bool, namespace: JsValue);
    /// 读模块记录（键 = 模块规范路径）：`None` 表示本 VM 尚未登记该模块。
    fn get_module_record(&self, path: &str) -> Option<ModuleRecord>;
    /// 写模块记录（键 = 模块规范路径），整体替换命名空间、错误值、导出名快照与状态。
    fn set_module_record(&mut self, path: &str, record: ModuleRecord);
    /// 只改模块记录状态；记录不存在时以空命名空间与空导出名创建。
    fn set_module_record_status(&mut self, path: &str, status: ModuleStatus);
    /// deferred namespace 求值触发（`EnsureDeferredNamespaceEvaluation`）：
    /// 对 deferred 且未求值的 module namespace 同步执行依赖模块函数，缓存结果
    /// 命名空间或失败错误对象。
    ///
    /// # 步骤
    /// 1. 非 module namespace / 非 deferred / 无状态盒 → no-op（`Ok`）。
    /// 2. symbol-like 键（Symbol 或 deferred 的 `"then"`）→ no-op（走 Ordinary* 路径）。
    /// 3. 已求值：失败缓存原值重抛（`Err`），成功 no-op。
    /// 4. cyclic 守卫：`[[Module]]` 为 undefined 哨兵且标记在场 → TypeError；
    ///    标记等于 `[[Module]]` 函数（自求值中）→ TypeError。
    /// 5. 求值：`call_function_sync([[Module]])`，成功缓存 `[[Namespace]]`，
    ///    失败缓存原错误值（还原 uncaught 侧通道供调用方原值重抛）。
    ///
    /// # 边界与前提
    /// - `key_si` 为 `None` 表示 `[[OwnPropertyKeys]]` 触发（无键，恒触发）。
    ///
    /// # 副作用
    /// - 写状态盒 `[[Evaluated]]` / `[[Namespace]]` / 失败错误缓存；可能执行用户
    ///   模块代码（含分配与 GC）。
    fn ensure_deferred_ns_evaluation(&mut self, obj: &JsObject, key_si: Option<u32>) -> Result<(), VmError>;
    /// 读「正在求值模块」cyclic 守卫标记（`None` = 无模块求值中）。
    fn evaluating_module(&self) -> Option<JsValue>;
    /// 置「正在求值模块」cyclic 守卫标记（save/restore 由调用方负责）。
    fn set_evaluating_module(&mut self, val: Option<JsValue>);
    /// 读 deferred 同步求值标志（`ensure_deferred_ns_evaluation` 的 EvaluateSync 期间为真）。
    fn deferred_sync_eval(&self) -> bool;
    /// 置 deferred 同步求值标志。
    fn set_deferred_sync_eval(&mut self, val: bool);
    /// 构造调用（Construct(C, args)）：native 构造器以新对象为 receiver 值传递调用，
    /// bytecode 构造器压构造帧执行（含 derived 构造器 super() 语义与 new.target
    /// 传播），返回值非对象时回退到新对象。
    ///
    /// # 边界与前提
    /// - `ctor` 必须为可构造值（箭头 / 非构造 native / 普通值在入口处拒绝，
    ///   返回 `Err`）；`args` 为完整实参列表。
    ///
    /// # 副作用
    /// - bytecode 构造器压帧内嵌 dispatch：调用方执行状态在帧边界保存/恢复
    ///   （寄存器窗口 / 表代际 / spill）。
    /// - 失败时已消费 `last_uncaught_value`，`Err` 直接携带原始抛出值
    ///   （保原值身份，不做文本降级）；调用方不得再取槽。
    fn construct_ctor(&mut self, ctor: JsValue, args: &[JsValue]) -> Result<JsValue, JsValue>;
    /// 带 newTarget 覆写的构造调用（Construct(C, args, newTarget)）：this 与
    /// new.target 均按 `new_target` 推导；不覆写时调用方传构造器本身（与
    /// `construct_ctor` 逐位等价）。
    ///
    /// # 边界与前提
    /// - `ctor` 必须为可构造值（入口拒绝，返回 `Err`）；`new_target` 的可构造性
    ///   由调用方入口校验；`args` 为完整实参列表。
    ///
    /// # 副作用
    /// - 同 `construct_ctor`：bytecode 构造器压帧内嵌 dispatch，失败时消费
    ///   `last_uncaught_value`，`Err` 直接携带原始抛出值（保原值身份，不做
    ///   文本降级）；调用方不得再取槽。
    fn construct_ctor_nt(&mut self, ctor: JsValue, new_target: JsValue, args: &[JsValue]) -> Result<JsValue, JsValue>;
    /// 取回在 String 展平调用边界上保留下来的原始抛出 JsValue，
    /// 使迭代器包装器能重新抛出原错误而非二次包装。
    fn take_uncaught_value(&mut self) -> Option<JsValue>;
    /// 恢复被忽略调用暂存的原始抛出值（与 [`Self::take_uncaught_value`] 配对）。
    ///
    /// # 注意事项
    /// 忽略调用（如 IteratorClose 的 `return()`）抛错时不得让自身值覆盖槽——
    /// 调用前暂存、调用后恢复，保证在途异常值跨忽略调用存活。
    fn restore_uncaught_value(&mut self, value: Option<JsValue>);
    /// 取回数组 length define 强转期用户代码抛出的原始异常。
    ///
    /// # 注意事项
    /// - 与 [`Self::take_uncaught_value`] 分离：后者可能残留其它操作忽略调用时
    ///   写入的值，本槽仅由 length 强转失败写入，入口据此区分「强转异常」与
    ///   「描述符收敛失败」。
    fn take_pending_length_exception(&mut self) -> Option<JsValue>;
    /// 清空 uncaught 槽。define 通道强转入口先清后转：强转失败后槽内值必为
    /// 本次强转产生的原值，先前操作的残留不得被误转存为本次原值（与 length
    /// 路径同纪律）。
    fn clear_uncaught_value(&mut self);
    /// 把 uncaught 槽移入 define 专用槽（强转期用户回调抛出的原值）：
    /// Object/Reflect define 入口失败时先取专用槽原值重抛，不投影为 false
    /// 或改写成引擎错误。
    fn move_uncaught_to_pending_length(&mut self);
}
