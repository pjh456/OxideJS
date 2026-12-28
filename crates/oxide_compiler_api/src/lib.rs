//! 动态编译服务接口：`Vm` 经它把源码编译为 `CompiledModule`，
//! 解耦 `oxide_vm` 对 `oxide_compiler` / `oxide_parser` 的直接依赖。
//!
//! 默认实现 `DefaultCompilerService` 在 `oxide_compiler`；VM 侧
//! （`oxide_async`）只依赖本 crate 的 trait 面。

use oxide_bytecode::module::CompiledModule;
use oxide_diag::CompileError;

/// 已解析模块的种类（与 emit 层 `ModuleKind` 同形态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleKind {
    Js,
    Json,
    Text,
    Bytes,
}

/// 模块源码加载器：按 `base_dir` 与 `specifier` 定位依赖模块源码。
///
/// 供 `compile_module` 解析 ES module 依赖。返回 (源码, 规范路径)。
pub trait ModuleSourceLoader {
    /// 解析依赖模块：返回 (源码, 规范路径)。
    fn resolve(&mut self, base_dir: &str, specifier: &str) -> Result<(String, String), CompileError>;

    /// 解析依赖模块，携带 with 子句导入属性：返回 (源码, 规范路径, 种类)。
    ///
    /// 默认实现忽略属性委托 `resolve`，种类恒为 Js；需要数据模块的加载器
    /// 覆写本方法按属性判种类并回填对应载荷。
    fn resolve_module(
        &mut self, base_dir: &str, specifier: &str, _attributes: &[(&str, &str)],
    ) -> Result<(String, String, ModuleKind), CompileError> {
        let (source, path) = self.resolve(base_dir, specifier)?;
        Ok((source, path, ModuleKind::Js))
    }
}

/// 动态编译服务：`Vm` 经它把源码编译为 `CompiledModule`。
///
/// 无状态实现 `Send + Sync`，`Arc<dyn CompilerService>` 可跨线程共享
/// （worker 调度、多 realm 场景）。trait 对象安全，`Vm` 以
/// `Arc<dyn CompilerService>` 持服务句柄。
pub trait CompilerService: Send + Sync {
    /// 编译普通脚本（source_encoded 形态），返回完整模块树
    /// （根 flat_id=0 + 子模块）。
    ///
    /// 供 `Function` 构造器（wrap 源码）与 `$262.evalScript`（普通脚本）。
    fn compile_script(&self, source: &str) -> Result<CompiledModule, CompileError>;

    /// 编译 eval 脚本（source_encoded + eval_script 形态），返回完整模块树。
    ///
    /// 顶层 var/function 声明落全局属性 configurable:true。
    /// `has_eval_env` 为 true 时声明单个合成形参（`@@env`）承接调用方
    /// 词法环境对象，环境层预置进 with_stack，自由标识符读取经环境对象属性
    /// 优先解析。`with_chain_len` 为调用点 with 栈打包的域对象个数：大于 0 时
    /// 声明链合成形参（`@@with_chain`），预置时逐元素物化进环境 cell 压成
    /// with 层，先于环境层与静态回退参与自由名解析。`chain_inner` 为链内标记：
    /// 真表示调用点 with 栈最内层为帧自有 with 语句，with 对象在调用方帧环境
    /// 之内，环境层压最外（链层最内）；假（继承层）时环境层最内。动态编译入口
    /// 按链数组 0 号槽与环境对象的指针比较判定。`super_derived` 为调用方派生
    /// 构造器 super 上下文：真表示调用方帧是派生构造器（含其实例字段初始化器），
    /// eval 帧编译期放行 super 属性读（运行期 home object 经调用方帧 callee 继承）。
    fn compile_eval_script(
        &self, source: &str, has_eval_env: bool, with_chain_len: usize, chain_inner: bool, super_derived: bool,
    ) -> Result<CompiledModule, CompileError>;

    /// 编译 ES module（含依赖加载），返回完整模块树。
    ///
    /// `module_path` 为模块文件的规范路径（依赖解析基准 = 其父目录），
    /// 依赖经 `loader` 解析。
    fn compile_module(
        &self, source: &str, module_path: &str, loader: &mut dyn ModuleSourceLoader,
    ) -> Result<CompiledModule, CompileError>;
}
