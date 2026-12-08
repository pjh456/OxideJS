//! eval 全局函数：非字符串原样返回；字符串按脚本模式动态编译执行。
//!
//! # 契约
//! - 非字符串实参**不** ToString（`eval(new String("1+1"))` 返回对象本身）。
//! - 字符串经动态编译以 global 为 this 同步调用；编译失败 → SyntaxError；
//!   运行异常 → 优先重抛原始异常值（`take_uncaught_value`，`eval("throw 1")` 捕获到 `1`）。
//! - 脚本模式：完成值保留（`eval("1+2")` → 3）；var/函数声明落全局对象；let/const 词法隔离。
//! - 直接调用（callee 就是内置 eval 本体）严格性随调用方上下文传播：编译器在实参末尾
//!   追加标记寄存器，运行期据此把严格标志传给动态编译入口。间接调用（取值后调用、
//!   可选链、构造）不带标记：严格性恒为 false，源码自带 `"use strict"` 指令时
//!   由编译器自行判定。

use oxide_runtime_api::{EvalCallForm, NativeResult, VmHost};
use oxide_types::object::JsObject;
use oxide_types::value::JsValue;

use crate::error;

/// `eval(x)`：非字符串实参原样返回；字符串按脚本模式编译执行。
///
/// # 步骤
/// 1. 实参非字符串 → 原样返回（规范不 ToString）。
/// 2. 字符串 → 单元序列按源码域转义（`string_forge::source_escape`，孤立
///    surrogate / FFFD 以 `\uXXXX` 转义文本承载，反斜杠为源码语法字符原样
///    透传，可被 oxc 直接词法分析）→ 按间接调用形态动态编译为脚本模块
///    （`create_dynamic_script` 动态路径源契约），以 global 为 this 同步调用。
/// 3. 编译失败 → SyntaxError；运行异常 → 优先重抛原始异常值（`take_uncaught_value`，
///    `eval("throw 1")` 捕获到 `1`）。
///
/// # 边界与前提
/// - 脚本模式：var/函数声明落全局对象，完成值保留，let/const 词法隔离。
/// - 无实参等价于 `eval(undefined)` → undefined。
/// - 本入口是间接调用收口：直接调用形态由运行期标记判定收口后显式指定
///   形态进入 [`eval_with_form`]，不经过本入口。
pub fn eval<H: VmHost>(vm: &mut H, args: &[u8]) -> NativeResult {
    eval_with_form(vm, EvalCallForm::Indirect, &args[1..])
}

/// 按显式调用形态执行 eval：绑定表与转调路径直接指定形态，不读标记寄存器。
/// args 为纯实参域（不含 receiver）。
pub fn eval_with_form<H: VmHost>(vm: &mut H, form: EvalCallForm, args: &[u8]) -> NativeResult {
    let arg = if !args.is_empty() { vm.reg(args[0]) } else { JsValue::undefined() };
    if !arg.is_string() {
        return NativeResult::Ok(arg);
    }
    let units = match oxide_runtime_api::to_units_full(arg, vm) {
        Ok(u) => u,
        Err(e) => return NativeResult::Err(error::create_from_text(vm, &e)),
    };
    let code = oxide_kernel::string_forge::source_escape(&units);
    match vm.create_dynamic_script(&code, form) {
        Ok(func) => {
            let global = JsValue::from_js_object(vm.global_object().as_ptr() as *mut JsObject);
            match vm.call_function_sync(func, global, &[]) {
                Ok(val) => NativeResult::Ok(val),
                Err(e) => {
                    NativeResult::Err(vm.take_uncaught_value().unwrap_or_else(|| error::create_from_text(vm, &e)))
                }
            }
        }
        Err(e) => NativeResult::Err(error::create_syntax_error(vm, &e)),
    }
}
