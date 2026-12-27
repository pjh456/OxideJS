//! 微任务队列：FIFO drain 执行。队列值遍历在 oxide_types::promise 的
//! `for_each_job_value`（GC mark/rewrite 用）。

use oxide_types::value::JsValue;

use crate::vm::Vm;

use super::{Microtask, MAX_DRAIN_JOBS};

impl Vm {
    /// drain 微任务队列：FIFO 逐条处理直到清空或达到上限。
    ///
    /// 调用时机：`run()` 末尾与事件循环每个 turn 边界。
    ///
    /// # 副作用
    /// - 任务内调用 JS 回调（`call_function_sync`），可能入队新任务。
    /// - 单任务抛错不中断 drain（未处理拒绝按规范不可见）。
    pub fn drain_microtasks(&mut self) {
        let mut count = 0usize;
        loop {
            // 每轮先结算已到期的 waitAsync waiter（"timed-out"），其反应入队后随本轮处理。
            #[cfg(feature = "host")]
            {
                let this: *mut Vm = self;
                // SAFETY: self 独占借用，expire 期间 Vm 不移动。
                unsafe { (*this).host_waiters.expire(&mut *this) };
            }
            let Some(job) = self.job_queue.pop_front() else { break };
            count += 1;
            if count > MAX_DRAIN_JOBS {
                vm_warn!("drain_microtasks: exceeded {MAX_DRAIN_JOBS} microtasks, aborting");
                break;
            }
            self.run_microtask(job);
        }
    }

    /// 执行单条微任务。
    fn run_microtask(&mut self, job: Microtask) {
        match job {
            Microtask::Reaction {
                is_fulfill,
                handler,
                argument,
                resolve,
                reject,
            } => {
                // 空处理器（undefined/非可调用）→ 值直通：fulfill 调 resolve，reject 调 reject。
                let handler_result = if oxide_runtime_api::is_callable(handler) {
                    self.call_function_sync(handler, JsValue::undefined(), &[argument])
                } else if is_fulfill {
                    Ok(argument)
                } else {
                    let _ = self.call_function_sync(reject, JsValue::undefined(), &[argument]);
                    return;
                };
                match handler_result {
                    Ok(x) => {
                        let _ = self.call_function_sync(resolve, JsValue::undefined(), &[x]);
                    }
                    Err(e) => {
                        let exc = self
                            .last_uncaught_value
                            .take()
                            .unwrap_or_else(|| oxide_runtime_api::error::create_from_text(self, &e.to_string()));
                        let _ = self.call_function_sync(reject, JsValue::undefined(), &[exc]);
                    }
                }
            }
            Microtask::Thenable {
                thenable,
                then,
                resolve,
                reject,
            } => {
                // 委托调用；抛错则拒绝目标 promise。
                match self.call_function_sync(then, thenable, &[resolve, reject]) {
                    Ok(_) => {}
                    Err(e) => {
                        let exc = self
                            .last_uncaught_value
                            .take()
                            .unwrap_or_else(|| oxide_runtime_api::error::create_from_text(self, &e.to_string()));
                        let _ = self.call_function_sync(reject, JsValue::undefined(), &[exc]);
                    }
                }
            }
        }
    }
}
