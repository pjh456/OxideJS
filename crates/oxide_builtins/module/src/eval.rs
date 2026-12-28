//! eval 全局函数：非字符串原样返回；字符串按脚本模式动态编译执行。
//!
//! # 契约
//! - 非字符串实参**不** ToString（`eval(new String("1+1"))` 返回对象本身）。
//! - 字符串经动态编译同步调用：直接调用形态以调用方上下文的 this 为帧 this
//!   （模块顶层为 undefined，严格 eval 的 `this` 随调用方形态）；间接调用以
//!   global 为 this。编译失败 → SyntaxError；运行异常 → 优先重抛原始异常值
//!   （`take_uncaught_value`，`eval("throw 1")` 捕获到 `1`）。
//! - 脚本模式：完成值保留（`eval("1+2")` → 3）；var/函数声明落全局对象；let/const 词法隔离。
//! - 直接调用（callee 就是内置 eval 本体）严格性随调用方上下文传播：编译器在实参末尾
//!   追加环境、with 链与 meta 三个寄存器，运行期据此把严格标志传给动态编译入口。间接
//!   调用（取值后调用、可选链、构造）不带：严格性恒为 false，源码自带 `"use strict"`
//!   指令时由编译器自行判定。
//! - 直接调用的三个隐藏寄存器是环境、with 链与 meta：调用点把本帧可见绑定物化为环境
//!   对象、把 with 栈各层域对象打包成数组，再把 marker/lex/nodel/const/overlay 打包进
//!   meta 数组（marker 占第 0 位），运行期剥出后经隐藏实参通道传给动态编译入口，eval
//!   帧头从 meta 按位解包进辅助寄存器。本入口只转存，接收与读取语义均已接入。

use oxide_runtime_api::{EvalCallForm, NativeResult, VmHost};
use oxide_types::object::JsObject;
use oxide_types::value::JsValue;

use oxide_runtime_api::error;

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
    eval_with_form(
        vm,
        EvalCallForm::Indirect,
        &args[1..],
        JsValue::undefined(),
        JsValue::undefined(),
        JsValue::undefined(),
        JsValue::undefined(),
    )
}

/// 按显式调用形态执行 eval：绑定表与转调路径直接指定形态，不读标记寄存器。
/// args 为纯实参域（不含 receiver）。直接调用形态的实参域末尾是编译器追加的
/// 环境、with 链与 meta 三个寄存器，调用方已剥除；`caller_env` 是调用点物化的
/// 调用方词法环境对象（间接调用恒为 undefined），`with_chain` 是调用点 with 栈
/// 打包的域对象数组（间接调用与栈空时恒为 undefined），`meta` 是调用点打包的
/// `[marker, lex, nodel, const, overlay]` 数组（间接调用恒为 undefined）；三个值
/// 转传动态编译入口的隐藏实参通道，eval 帧头按位解包 meta 进辅助寄存器；
/// `caller_this` 是调用方上下文的 this（仅直接调用形态消费：作 eval 帧 this，
/// 间接调用恒 global）。
pub fn eval_with_form<H: VmHost>(
    vm: &mut H, form: EvalCallForm, args: &[u8], caller_env: JsValue, with_chain: JsValue, meta: JsValue,
    caller_this: JsValue,
) -> NativeResult {
    let arg = if !args.is_empty() { vm.reg(args[0]) } else { JsValue::undefined() };
    if !arg.is_string() {
        return NativeResult::Ok(arg);
    }
    let units = match oxide_runtime_api::to_units_full(arg, vm) {
        Ok(u) => u,
        Err(e) => return NativeResult::Err(error::create_from_text(vm, &e.to_string())),
    };
    let code = oxide_kernel::string_forge::source_escape(&units);
    match vm.create_dynamic_script(&code, form, caller_env, with_chain) {
        Ok(func) => {
            let global = JsValue::from_js_object(vm.global_object().as_ptr() as *mut JsObject);
            // 直接调用的 eval 帧 this = 调用方上下文的 this（规范 EvalCallBody 以
            // 调用方 this 作新执行上下文 this：模块顶层为 undefined，方法调用随
            // receiver）；间接调用恒 global 对象。
            let this_val = match form {
                EvalCallForm::Direct => caller_this,
                _ => global,
            };
            // 三个隐藏值经实参域按位置传入：动态脚本的 n_args=3，压帧实参拷贝把
            // 环境对象写入 1 号合成形参、链数组 2 号、meta 数组 3 号（0 号是调用
            // 结果槽）。eval 帧头从 meta 解包 lex/nodel/const/overlay 进 4-7 号辅助
            // 寄存器。间接调用形态三者恒 undefined，实参域传 undefined 与既有形参
            // 补位语义一致。
            let call_args: [JsValue; 3] = [caller_env, with_chain, meta];
            match vm.call_function_sync(func, this_val, &call_args) {
                Ok(val) => NativeResult::Ok(val),
                Err(e) => NativeResult::Err(
                    vm.take_uncaught_value()
                        .unwrap_or_else(|| error::create_from_text(vm, &e.to_string())),
                ),
            }
        }
        Err(e) => NativeResult::Err(error::create_syntax_error(vm, &e.to_string())),
    }
}
