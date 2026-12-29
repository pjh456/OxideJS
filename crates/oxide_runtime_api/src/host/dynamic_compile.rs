//! 动态编译子 trait。

use oxide_types::error::VmError;
use oxide_types::value::JsValue;

use super::EvalCallForm;

/// 动态编译：函数体与脚本。
pub trait HostDynamicCompile {
    /// 动态编译一个函数体（`Function` / `GeneratorFunction` / `AsyncFunction` /
    /// `AsyncGeneratorFunction` 构造器用）：把参数列表与函数体编译为可调用
    /// 函数对象。`is_generator` / `is_async` 决定 wrap 源码的函数形态
    /// （`function` / `function*` / `async function` / `async function*`），
    /// 函数对象原型与 `prototype` 属性面按编译标志自动分流。
    /// 编译或解析失败返回 `Err`，由调用方转为 `SyntaxError`。
    fn create_dynamic_function(
        &mut self, params: &[String], body: &str, is_generator: bool, is_async: bool,
    ) -> Result<JsValue, VmError>;
    /// 动态编译脚本（`eval` 字符串模式）：按脚本模式编译，var/函数声明落全局对象。
    /// `form` 决定严格性路由：`Direct` 时调用方严格性前置为 `"use strict"` 指令，
    /// `Indirect` 时不前置（源码自带指令由编译器自行判定）。
    /// `caller_env` 是调用点物化的调用方词法环境对象（仅 `Direct` 形态非空），
    /// `with_chain` 是调用点 with 栈打包的域对象数组（间接调用与栈空时 undefined），
    /// 两者经隐藏实参通道传到动态编译入口；环境对象与链的接收与读取语义均已接入。
    /// 编译或解析失败返回 `Err`，由调用方转为 `SyntaxError`。
    fn create_dynamic_script(
        &mut self, code: &str, form: EvalCallForm, caller_env: JsValue, with_chain: JsValue,
    ) -> Result<JsValue, VmError>;
    /// 动态 `import()` 表达式入口：解析说明符（相对 base_dir）与 options（phase /
    /// with / assert），读文件、编译 ES module、子树落平表、建工厂函数同步调用并
    /// 复用模块记录缓存，结果包 Promise capability 返回。`phase` 为 `default` /
    /// `source` / `defer`（语法 phase，可被 options.phase 覆盖）。`spec` 为说明符
    /// 原始值，ToString 在本入口完成；强转失败、options 校验失败、加载与编译失败
    /// 均转 Promise 拒绝，恒不抛同步异常。source 阶段返回 ModuleSource 对象（JS
    /// 模块按宿主口径拒绝 SyntaxError），defer 阶段返回 Deferred Namespace（读取再
    /// 求值），数据模块按 type 属性映射 json/text/bytes。
    fn dynamic_import(
        &mut self, spec: JsValue, options: JsValue, phase: &str, base_dir: &str,
    ) -> Result<JsValue, VmError>;
}
