//! 异步在途状态：for-await-of 逃出关闭与 `await using` 释放的挂起快照类型。

use oxide_types::value::JsValue;

use crate::frames::{Completion, TryHandler};

/// 逃出 for-await-of 的异步关闭在途状态：return() 的 promise 挂起等待结算，
/// 结算闭包（微任务）恢复挂起帧后继续关闭剩余条目并执行完成。
#[derive(Debug)]
pub struct PendingAsyncEscape {
    /// 正在等待的 return() promise（结算闭包陈旧防御校验用）。
    pub close_promise: JsValue,
    /// 悬挂的完成（Break/Continue/Return），结算后执行。
    pub completion: Completion,
    /// 剩余待关闭的异步迭代器（LIFO 序，前元素先关）。单层路径恒空，多层路径填充。
    pub remaining: Vec<JsValue>,
}

/// `await using` 资源释放的异步挂起在途状态：释放方法的 promise 挂起等待结算，
/// 结算闭包（微任务）恢复挂起帧后继续释放剩余条目并执行完成。
#[derive(Debug)]
pub struct PendingAsyncDispose {
    /// 正在等待的释放方法 promise（结算闭包陈旧防御校验用）。
    pub dispose_promise: JsValue,
    /// 作用域水位：恢复后继续释放水位以上条目（LIFO）。
    pub mark: usize,
    /// 在途合并错误（SuppressedError 链跨挂起累积）。
    pub completion: Option<JsValue>,
    /// 释放循环结束后的恢复动作类别。
    pub kind: DisposeResumeKind,
}

/// 释放循环结束后的恢复动作类别（三穿越点）。
#[derive(Debug, Clone, Copy)]
pub enum DisposeResumeKind {
    /// 作用域出口正常完成：有合并错误则展开，否则续行。
    Pop,
    /// 异常穿越：handler 已弹出，恢复时重压后再入 unwind。
    Unwind(Option<TryHandler>),
    /// return/break/continue 穿越：有合并错误则丢弃完成值并展开，否则执行完成。
    Escape(Completion),
}
