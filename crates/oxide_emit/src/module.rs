//! 模块编译：import/export 解析、依赖加载（递归）、快照式链接与命名空间。
//!
//! 普通依赖的导入绑定在 prelude 链接：依赖含可重赋导出时顶层读点经
//! `__moduleGet` 活读，其余退化为快照；被闭包捕获的导出挂共享 cell，闭包内写
//! 随活读可见。自导入（`import ... from 自身`）的局部名解析为本模块源绑定的活
//! 别名，TDZ/提升/活值/不可变四语义全部委托源绑定。`export` 语句就地注册导出值。
//! defer 导入（`import defer * as ns`）的依赖不求值：编译入子模块树并发
//! `__moduleDeferObject` 构造 deferred namespace 对象（逐名预注册静态导出名），
//! 绑定该对象；自导入/祖先 defer 回边发哨兵形态（不递归、不编译）。
//! source-phase 导入（`import source x from`）的局部名绑定目标模块的 ModuleSource
//! 对象（宿主内建），再导出链按 `~source~` 来源身份转发。
//! 未支持：嵌套闭包内读 import 名（仍为链接期快照）；
//! star 转发与经再导出链的活值仍为快照。
//! 循环导入：环回祖先不编译嵌套副本，求值期经 `__moduleNsByPath` 取祖先进行中的
//! 命名空间；环模块强制 live、预注册与导出声明表提前到依赖求值前，回边绑定登记
//! 活读保 TDZ，再导出经声明表链解析（环回即 SyntaxError）。

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::capture::{
    collect_captured_bindings, collect_eval_prescan, collect_fn_scope_names, merge_injected_capture_names,
    own_layer_from_envs, CaptureEnv,
};
use crate::compile_ctx::StringMap;
use crate::expr::call::pack_arg_regs;
use crate::shared::env_record::EnvKind;
use crate::{CompileCtx, Emitter};
use oxc_allocator::Box;
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_ir::{IRFunction, ParamLayout};
use oxide_parser::{
    ArrayExpressionElement, AssignmentTarget, AssignmentTargetMaybeDefault, AssignmentTargetProperty, BindingPattern,
    ChainElement, Declaration, ExportDefaultDeclarationKind, Expression, ForStatementInit, ForStatementLeft,
    ImportAttributeKey, ImportDeclarationSpecifier, ImportPhase, ModuleExportName, ObjectPropertyKind,
    SimpleAssignmentTarget, Statement, VariableDeclarationKind, WithClause,
};
use oxide_types::{MODULE_NAMESPACE_BINDING, MODULE_SOURCE_BINDING};

/// 记录协议双分支开关：真时模块工厂入口物化规范路径寄存器并发 `__moduleBegin`，
/// 导出注册走 `__moduleReg*` 族，封冻后发 `__moduleEnd` 写 Evaluated 记录；
/// 假时回退旧 `__moduleSet*` 路径，无记录写入。C4/C5 回归稳定后删除旧路径与本开关。
pub const MODULE_RECORD_PROTOCOL: bool = true;

/// 数据模块种类（非 JS 源码模块）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleKind {
    Js,
    Json,
    Text,
    Bytes,
}

/// 已解析的依赖模块。
pub struct ResolvedModule {
    /// 模块源码（JS / 数据内容）。
    pub source: String,
    /// 模块规范路径（用于自身导入识别与循环检测）。
    pub path: String,
    /// 模块种类。
    pub kind: ModuleKind,
}

/// 单个依赖 spec 的 phase 跟踪：eager/defer 双标志与首次出现的导入属性。
///
/// `eager` 为真表示该 spec 被任一非 defer 语句（导入或再导出）引用；
/// `defer` 为真表示被任一 `import defer * as` 引用。两标志可并存（mixed 依赖）。
struct DepPhase {
    eager: bool,
    defer: bool,
    attrs: Vec<(String, String)>,
}

/// 依赖图节点：模块的依赖路径集（源序）、自身 TLA 标志、提升求值用 IR 副本。
///
/// `ir` 仅对含顶层 `await` 的模块（TLA 边界）回填其完整 `IRFunction`：提升求值时
/// 入口模块须在自己的 `ctx.nested` 持有该模块 IR 才能发 `CREATE_CLOSURE`——传递
/// TLA 依赖编译在中间模块的 `ctx.nested`，入口侧无直接引用，故按 path 键缓存 IR。
struct DepNode {
    deps: Vec<String>,
    has_tla: bool,
    ir: Option<IRFunction>,
    parent: Option<String>,
    seq: usize,
}

/// 编译期依赖图：`GatherAsynchronousTransitiveDependencies` 的 DFS 游走载体。
///
/// 键 = 模块规范路径（与加载器 `resolve` 回填口径一致），值 = 依赖路径集
/// （源序）+ 自身 TLA 标志 + 嵌套 IR 下标。递归编译期间逐模块登记，defer 依赖
/// 的 TLA 传递依赖据此按发现序收集并提升求值。
struct ModuleDepGraph {
    nodes: HashMap<String, DepNode>,
    next_seq: usize,
}

impl ModuleDepGraph {
    fn new() -> Self {
        Self {
            nodes: HashMap::new(),
            next_seq: 0,
        }
    }

    /// 登记模块节点：依赖路径集按源序、`has_tla` 为模块自身顶层 `await` 标志。
    /// `parent` 取首次登记的编译父模块，`seq` 取首次登记序（环根判定用）。
    fn record_module(&mut self, path: &str, deps: Vec<String>, has_tla: bool, parent: Option<String>) {
        let (seq, parent) = match self.nodes.get(path) {
            Some(n) => (n.seq, n.parent.clone().or(parent)),
            None => (self.next_seq, parent),
        };
        self.next_seq += 1;
        self.nodes.insert(
            path.to_string(),
            DepNode {
                deps,
                has_tla,
                ir: None,
                parent,
                seq,
            },
        );
    }

    /// 环根（规范 11.c.iv.1 的 AsyncEvaluationOrder 首遇模块）：从 `path` 的编译父链
    /// 向上，首个与 `path` 互相可达（同一环）的祖先。无环返 `None`。
    fn cycle_root(&self, path: &str) -> Option<String> {
        let mut cur = self.nodes.get(path).and_then(|n| n.parent.clone());
        let mut guard = 0;
        while let Some(a) = cur {
            if self.reaches(&a, path) && self.reaches(path, &a) {
                return Some(a);
            }
            cur = self.nodes.get(&a).and_then(|n| n.parent.clone());
            guard += 1;
            if guard > 100000 {
                break;
            }
        }
        None
    }

    /// `from` 沿依赖边是否可达 `target`。
    fn reaches(&self, from: &str, target: &str) -> bool {
        let mut seen: HashSet<String> = HashSet::new();
        let mut stack = vec![from.to_string()];
        while let Some(p) = stack.pop() {
            if p == target {
                return true;
            }
            if !seen.insert(p.clone()) {
                continue;
            }
            if let Some(node) = self.nodes.get(&p) {
                for d in &node.deps {
                    stack.push(d.clone());
                }
            }
        }
        false
    }

    /// 回填 TLA 模块的完整 IR（`compile_js_dep` 组装 IR 后调用，仅 `has_tla` 模块）。
    fn set_ir(&mut self, path: &str, ir: IRFunction) {
        if let Some(node) = self.nodes.get_mut(path) {
            node.ir = Some(ir);
        }
    }

    /// 取 TLA 模块的完整 IR（非 TLA 或未登记时为 `None`）。
    fn ir(&self, path: &str) -> Option<IRFunction> {
        self.nodes.get(path).and_then(|n| n.ir.clone())
    }

    /// `GatherAsynchronousTransitiveDependencies` 编译期等价：DFS 游走依赖图，
    /// 按发现序收集 TLA 边界模块（自身含顶层 `await` 的模块；命中即停，不递归）。
    fn gather_tla(&self, root: &str) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        self.gather_dfs(root, &mut seen, &mut result);
        result
    }

    fn gather_dfs(&self, path: &str, seen: &mut HashSet<String>, result: &mut Vec<String>) {
        if !seen.insert(path.to_string()) {
            return;
        }
        let Some(node) = self.nodes.get(path) else {
            return;
        };
        if node.has_tla {
            result.push(path.to_string());
            // TLA 模块在环中：其 promise 须代表整个环结算。继续游走依赖收齐环上
            // 其余 TLA 模块（环根），导入方 gate 等待到环根完成（规范 11.c.iv.1）。
            for dep in &node.deps {
                self.gather_dfs(dep, seen, result);
            }
            return;
        }
        for dep in &node.deps {
            self.gather_dfs(dep, seen, result);
        }
    }
}

/// 模块加载器：由调用方（test262 runner / CLI）提供文件解析。
pub trait ModuleSourceLoader {
    /// 解析依赖模块：按 `base_dir` 与 `specifier` 定位模块源码，`attributes` 为
    /// with 子句的导入属性键值对。
    fn resolve(
        &mut self, base_dir: &str, specifier: &str, attributes: &[(&str, &str)],
    ) -> Result<ResolvedModule, CompileError>;
}

/// `export default` 的默认导出名，也是匿名默认导出函数/类的隐式 `name`。
const DEFAULT_EXPORT_NAME: &str = "default";

/// 剥离可能的多层括号表达式，供隐式名分派判定内层函数/类形态。
fn strip_parens<'a, 'b>(expr: &'b Expression<'a>) -> &'b Expression<'a> {
    let mut cur = expr;
    while let Expression::ParenthesizedExpression(p) = cur {
        cur = &p.expression;
    }
    cur
}

/// 把隐式名写到刚发射的匿名函数子模块。
///
/// # 副作用
/// - 修改 `ctx.nested` 末项的 `function_name`；已有名（具名函数）不覆盖。
///
/// # 注意事项
/// - 仅用于函数/箭头/生成器：它们在发射期只 push 一个子模块，末项即目标。
///   类在构造器之后还会 push 方法子模块，末项不是构造器，类名必须经
///   `emit_class_with_binding` 的 `implicit_name` 参数落名。
fn set_implicit_name_of_last_nested(ctx: &mut CompileCtx, name: &str) {
    if let Some(m) = ctx.nested.last_mut() {
        if m.function_name.is_none() {
            m.function_name = Some(name.to_string());
        }
    }
}

/// 把 `ModuleExportName`（标识符名 / 标识符引用 / 字符串字面量）统一转为字符串导出名。
fn module_export_name_str(m: &ModuleExportName) -> String {
    match m {
        ModuleExportName::IdentifierName(i) => i.name.to_string(),
        ModuleExportName::IdentifierReference(i) => i.name.to_string(),
        ModuleExportName::StringLiteral(s) => s.value.to_string(),
    }
}

/// 从 with 子句提取导入属性键值对（键取标识符或字符串字面量，值取字符串字面量）。
fn module_attributes(with_clause: &Option<Box<'_, WithClause<'_>>>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(wc) = with_clause {
        for attr in &wc.with_entries {
            let key = match &attr.key {
                ImportAttributeKey::Identifier(id) => id.name.to_string(),
                ImportAttributeKey::StringLiteral(s) => s.value.to_string(),
            };
            out.push((key, attr.value.value.to_string()));
        }
    }
    out
}

/// 收集模块自身直接导出的名称集合（含字符串导出名与 default）：
/// 供 self-import 链接期校验（自引用导入不存在的导出 → 编译期错误）。
fn module_own_export_names(body: &[Statement]) -> HashSet<String> {
    let mut names = HashSet::new();
    for stmt in body {
        match stmt {
            Statement::ExportNamedDeclaration(exp) => {
                if let Some(decl) = &exp.declaration {
                    match decl {
                        Declaration::VariableDeclaration(vd) => {
                            for d in &vd.declarations {
                                if let BindingPattern::BindingIdentifier(bi) = &d.id {
                                    names.insert(bi.name.to_string());
                                }
                            }
                        }
                        Declaration::FunctionDeclaration(fd) => {
                            if let Some(id) = &fd.id {
                                names.insert(id.name.to_string());
                            }
                        }
                        Declaration::ClassDeclaration(cl) => {
                            if let Some(id) = &cl.id {
                                names.insert(id.name.to_string());
                            }
                        }
                        _ => {}
                    }
                } else {
                    for spec in &exp.specifiers {
                        names.insert(module_export_name_str(&spec.exported));
                    }
                }
            }
            Statement::ExportDefaultDeclaration(_) => {
                names.insert(DEFAULT_EXPORT_NAME.to_string());
            }
            Statement::ExportAllDeclaration(exp) => {
                if let Some(exported) = &exp.exported {
                    names.insert(module_export_name_str(exported));
                }
            }
            _ => {}
        }
    }
    names
}

/// 收集模块实例化期即初始化为 undefined 的导出名（VarScopedDeclarations）：
/// `export var`、`export function`、`export default function`（具名与匿名）以及
/// 经 `export { x }` 本地再导出、底层绑定为 var/function 的导出名。
///
/// # 边界与前提
/// - lexical（let/const/class）与跨模块再导出（`export { x } from`）不在集合内，
///   其命名空间条目保持未初始化（TDZ）。
/// - `export { x as y }` 只认本模块顶层直接声明的 var/function；自导入别名等
///   间接名不判真（按 TDZ 处理）。
/// - 匿名 `export default function` 的导出名是 `default`，按 HoistableDeclaration
///   预初始化。
fn module_var_scoped_export_names(body: &[Statement]) -> HashSet<String> {
    let mut var_locals: HashSet<String> = HashSet::new();
    for stmt in body {
        match stmt {
            Statement::VariableDeclaration(vd) => {
                if matches!(vd.kind, VariableDeclarationKind::Var) {
                    for d in &vd.declarations {
                        if let BindingPattern::BindingIdentifier(bi) = &d.id {
                            var_locals.insert(bi.name.to_string());
                        }
                    }
                }
            }
            Statement::FunctionDeclaration(fd) => {
                if let Some(id) = &fd.id {
                    var_locals.insert(id.name.to_string());
                }
            }
            Statement::ExportNamedDeclaration(exp) => {
                if let Some(decl) = &exp.declaration {
                    match decl {
                        Declaration::VariableDeclaration(vd) => {
                            if matches!(vd.kind, VariableDeclarationKind::Var) {
                                for d in &vd.declarations {
                                    if let BindingPattern::BindingIdentifier(bi) = &d.id {
                                        var_locals.insert(bi.name.to_string());
                                    }
                                }
                            }
                        }
                        Declaration::FunctionDeclaration(fd) => {
                            if let Some(id) = &fd.id {
                                var_locals.insert(id.name.to_string());
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    let mut names = HashSet::new();
    for stmt in body {
        match stmt {
            Statement::ExportNamedDeclaration(exp) => {
                if let Some(decl) = &exp.declaration {
                    match decl {
                        Declaration::VariableDeclaration(vd) => {
                            if matches!(vd.kind, VariableDeclarationKind::Var) {
                                for d in &vd.declarations {
                                    if let BindingPattern::BindingIdentifier(bi) = &d.id {
                                        names.insert(bi.name.to_string());
                                    }
                                }
                            }
                        }
                        Declaration::FunctionDeclaration(fd) => {
                            if let Some(id) = &fd.id {
                                names.insert(id.name.to_string());
                            }
                        }
                        _ => {}
                    }
                } else if exp.source.is_none() {
                    for spec in &exp.specifiers {
                        if var_locals.contains(module_export_name_str(&spec.local).as_str()) {
                            names.insert(module_export_name_str(&spec.exported));
                        }
                    }
                }
            }
            Statement::ExportDefaultDeclaration(exp) => {
                if matches!(&exp.declaration, ExportDefaultDeclarationKind::FunctionDeclaration(_)) {
                    names.insert(DEFAULT_EXPORT_NAME.to_string());
                }
            }
            _ => {}
        }
    }
    names
}

/// 判断模块是否含可重赋导出：导出源绑定既非顶层 const 也非导入本地名时为真。
///
/// # 边界与前提
/// - 依据 `module_export_name_map`（导出名 → 源绑定名）与顶层 const 绑定名集合：
///   var/let/function/class 与 default（含合成 `*default*`）均判真，const-only 判假。
/// - 经导入本地名再导出（`export { x }` 底层为 import 绑定）不判真：源绑定不可重赋，
///   其可变性归来源模块。star 转发名不在映射表内，天然不参与判定。
///
/// # 注意事项
/// - 保守超集：`export default 42` 之类不可重赋值也判真，仅使该依赖多一次预注册，
///   导入方读值等价。
fn module_has_reassignable_export(body: &[Statement], export_name_map: &StringMap) -> bool {
    let mut const_names = HashSet::new();
    let mut import_names = HashSet::new();
    for stmt in body {
        match stmt {
            Statement::VariableDeclaration(vd) => {
                if matches!(vd.kind, VariableDeclarationKind::Const) {
                    for d in &vd.declarations {
                        if let BindingPattern::BindingIdentifier(bi) = &d.id {
                            const_names.insert(bi.name.to_string());
                        }
                    }
                }
            }
            Statement::ExportNamedDeclaration(exp) => {
                if let Some(Declaration::VariableDeclaration(vd)) = &exp.declaration {
                    if matches!(vd.kind, VariableDeclarationKind::Const) {
                        for d in &vd.declarations {
                            if let BindingPattern::BindingIdentifier(bi) = &d.id {
                                const_names.insert(bi.name.to_string());
                            }
                        }
                    }
                }
            }
            Statement::ImportDeclaration(imp) => {
                if let Some(specifiers) = &imp.specifiers {
                    for sp in specifiers {
                        let local = match sp {
                            ImportDeclarationSpecifier::ImportSpecifier(s) => &s.local.name,
                            ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => &s.local.name,
                            ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => &s.local.name,
                        };
                        import_names.insert(local.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    export_name_map
        .values()
        .any(|source| !const_names.contains(source) && !import_names.contains(source))
}

/// 判断语句是否为提升的函数声明（含 export 包装的函数声明）。
fn is_hoisted_function_decl(stmt: &Statement) -> bool {
    match stmt {
        Statement::FunctionDeclaration(_) => true,
        Statement::ExportNamedDeclaration(exp) => {
            matches!(&exp.declaration, Some(Declaration::FunctionDeclaration(_)))
        }
        Statement::ExportDefaultDeclaration(exp) => {
            matches!(&exp.declaration, ExportDefaultDeclarationKind::FunctionDeclaration(_))
        }
        _ => false,
    }
}

/// 判断模块体是否含顶层 `await`（top-level await，模块自身 `[[HasTLA]]` 标志）。
///
/// # 边界与前提
/// - 递归进入语句与表达式容器；不进入函数体（函数声明、函数表达式、箭头函数、
///   类方法）——函数体内的 `await` 属函数自身异步语义，不使模块变异步。
/// - `for await…of` 在模块代码使模块异步（规范强制），其 `await` 关键字与
///   左值、右值、体一并判定。
///
/// # 注意事项
/// - 取向宁假阳勿假阴：漏判会使模块按同步编译、运行期 `AWAIT` 守卫硬拒，红色不静默；
///   误判仅使模块多走异步编译路径，语义不变。
fn module_has_top_level_await(body: &[Statement]) -> bool {
    body.iter().any(|stmt| stmt_has_top_level_await(stmt))
}

/// 语句级顶层 `await` 游走：进入子语句与子表达式，函数/类声明体不进入。
fn stmt_has_top_level_await(stmt: &Statement) -> bool {
    match stmt {
        Statement::BlockStatement(block) => block.body.iter().any(|s| stmt_has_top_level_await(s)),
        Statement::IfStatement(if_stmt) => {
            expr_has_top_level_await(&if_stmt.test)
                || stmt_has_top_level_await(&if_stmt.consequent)
                || if_stmt.alternate.as_ref().is_some_and(|alt| stmt_has_top_level_await(alt))
        }
        Statement::ForStatement(for_stmt) => {
            for_stmt.init.as_ref().is_some_and(|init| match init {
                ForStatementInit::VariableDeclaration(vd) => vd
                    .declarations
                    .iter()
                    .any(|d| d.init.as_ref().is_some_and(|i| expr_has_top_level_await(i))),
                _ => init.as_expression().is_some_and(expr_has_top_level_await),
            }) || for_stmt.test.as_ref().is_some_and(|t| expr_has_top_level_await(t))
                || for_stmt.update.as_ref().is_some_and(|u| expr_has_top_level_await(u))
                || stmt_has_top_level_await(&for_stmt.body)
        }
        Statement::ForInStatement(for_in) => {
            for_left_has_top_level_await(&for_in.left)
                || expr_has_top_level_await(&for_in.right)
                || stmt_has_top_level_await(&for_in.body)
        }
        Statement::ForOfStatement(for_of) => {
            // `for await…of` 在模块代码使模块按异步求值（规范强制模块异步；
            // `await` 关键字本身非 AwaitExpression，但语句整体触发 [[HasTLA]]）。
            // 左值、右值与体照常游走。
            for_of.r#await
                || for_left_has_top_level_await(&for_of.left)
                || expr_has_top_level_await(&for_of.right)
                || stmt_has_top_level_await(&for_of.body)
        }
        Statement::WhileStatement(while_stmt) => {
            expr_has_top_level_await(&while_stmt.test) || stmt_has_top_level_await(&while_stmt.body)
        }
        Statement::DoWhileStatement(do_while) => {
            expr_has_top_level_await(&do_while.test) || stmt_has_top_level_await(&do_while.body)
        }
        Statement::SwitchStatement(switch_stmt) => {
            expr_has_top_level_await(&switch_stmt.discriminant)
                || switch_stmt.cases.iter().any(|c| {
                    c.test.as_ref().is_some_and(|t| expr_has_top_level_await(t))
                        || c.consequent.iter().any(|s| stmt_has_top_level_await(s))
                })
        }
        Statement::TryStatement(try_stmt) => {
            try_stmt.block.body.iter().any(|s| stmt_has_top_level_await(s))
                || try_stmt
                    .handler
                    .as_ref()
                    .is_some_and(|h| h.body.body.iter().any(|s| stmt_has_top_level_await(s)))
                || try_stmt
                    .finalizer
                    .as_ref()
                    .is_some_and(|f| f.body.iter().any(|s| stmt_has_top_level_await(s)))
        }
        Statement::LabeledStatement(labeled) => stmt_has_top_level_await(&labeled.body),
        Statement::WithStatement(with_stmt) => {
            expr_has_top_level_await(&with_stmt.object) || stmt_has_top_level_await(&with_stmt.body)
        }
        Statement::ExpressionStatement(expr_stmt) => expr_has_top_level_await(&expr_stmt.expression),
        Statement::ReturnStatement(ret) => ret.argument.as_ref().is_some_and(|a| expr_has_top_level_await(a)),
        Statement::ThrowStatement(throw) => expr_has_top_level_await(&throw.argument),
        Statement::VariableDeclaration(vd) => vd
            .declarations
            .iter()
            .any(|d| d.init.as_ref().is_some_and(|i| expr_has_top_level_await(i))),
        // 函数声明：体不进入（函数体是独立异步语义边界）。
        Statement::FunctionDeclaration(_) => false,
        // 类声明：类体不进入（独立异步语义边界），extends 表达式是顶层 await
        // （如 `export class A extends (await x) {}`）。
        Statement::ClassDeclaration(cls) => cls.super_class.as_ref().is_some_and(expr_has_top_level_await),
        // `export const/let/var x = await ...` 是顶层 await；
        // 函数/类声明形态不进入（体是独立异步语义边界，与裸声明臂同口径），
        // 但类声明的 extends 表达式照常游走。
        Statement::ExportNamedDeclaration(exp) => exp.declaration.as_ref().is_some_and(|decl| match decl {
            Declaration::VariableDeclaration(vd) => vd
                .declarations
                .iter()
                .any(|d| d.init.as_ref().is_some_and(|i| expr_has_top_level_await(i))),
            Declaration::ClassDeclaration(cls) => cls.super_class.as_ref().is_some_and(expr_has_top_level_await),
            _ => false,
        }),
        // `export default await ...` 是顶层 await；函数/类声明形态体不进入（同口径），
        // 但类声明的 extends 表达式照常游走。
        Statement::ExportDefaultDeclaration(exp) => match &exp.declaration {
            ExportDefaultDeclarationKind::ClassDeclaration(cls) => {
                cls.super_class.as_ref().is_some_and(expr_has_top_level_await)
            }
            _ => exp.declaration.as_expression().is_some_and(expr_has_top_level_await),
        },
        // import、`export *`、`export { x }`（无声明）与无子表达式的语句
        // （break/continue/debugger/empty）不含顶层 await。
        _ => false,
    }
}

/// `for-in`/`for-of` 左值顶层 `await` 游走：变量声明形态游走初始化器，
/// 其余形态（绑定目标）经 `target_has_top_level_await` 游走。
fn for_left_has_top_level_await(left: &ForStatementLeft) -> bool {
    match left {
        ForStatementLeft::VariableDeclaration(vd) => vd
            .declarations
            .iter()
            .any(|d| d.init.as_ref().is_some_and(|i| expr_has_top_level_await(i))),
        _ => left.as_assignment_target().is_some_and(target_has_top_level_await),
    }
}

/// 赋值目标顶层 `await` 游走：模式目标递归进元素/属性，简单目标（标识符、
/// 成员、TS 包装）经 `simple_target_has_top_level_await` 游走。
fn target_has_top_level_await(target: &AssignmentTarget) -> bool {
    match target {
        AssignmentTarget::ArrayAssignmentTarget(arr) => {
            arr.elements
                .iter()
                .flatten()
                .any(|e| target_maybe_default_has_top_level_await(e))
                || arr.rest.as_ref().is_some_and(|r| target_has_top_level_await(&r.target))
        }
        AssignmentTarget::ObjectAssignmentTarget(obj) => {
            obj.properties.iter().any(|p| match p {
                AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(id) => {
                    id.init.as_ref().is_some_and(|i| expr_has_top_level_await(i))
                }
                AssignmentTargetProperty::AssignmentTargetPropertyProperty(prop) => {
                    prop.name.as_expression().is_some_and(expr_has_top_level_await)
                        || target_maybe_default_has_top_level_await(&prop.binding)
                }
            }) || obj.rest.as_ref().is_some_and(|r| target_has_top_level_await(&r.target))
        }
        _ => target
            .as_simple_assignment_target()
            .is_some_and(simple_target_has_top_level_await),
    }
}

/// 简单赋值目标顶层 `await` 游走：计算成员键是可求值子表达式，TS 包装进入内层，
/// 纯标识符无子表达式。
fn simple_target_has_top_level_await(t: &SimpleAssignmentTarget) -> bool {
    match t {
        SimpleAssignmentTarget::ComputedMemberExpression(m) => {
            expr_has_top_level_await(&m.object) || expr_has_top_level_await(&m.expression)
        }
        SimpleAssignmentTarget::StaticMemberExpression(m) => expr_has_top_level_await(&m.object),
        SimpleAssignmentTarget::PrivateFieldExpression(m) => expr_has_top_level_await(&m.object),
        SimpleAssignmentTarget::TSAsExpression(e) => expr_has_top_level_await(&e.expression),
        SimpleAssignmentTarget::TSSatisfiesExpression(e) => expr_has_top_level_await(&e.expression),
        SimpleAssignmentTarget::TSNonNullExpression(e) => expr_has_top_level_await(&e.expression),
        SimpleAssignmentTarget::TSTypeAssertion(e) => expr_has_top_level_await(&e.expression),
        SimpleAssignmentTarget::AssignmentTargetIdentifier(_) => false,
    }
}

/// 带默认值的赋值目标顶层 `await` 游走：默认值是可求值子表达式，
/// 绑定目标本身递归进 `target_has_top_level_await`。
fn target_maybe_default_has_top_level_await(t: &AssignmentTargetMaybeDefault) -> bool {
    match t {
        AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(d) => {
            target_has_top_level_await(&d.binding) || expr_has_top_level_await(&d.init)
        }
        _ => t.as_assignment_target().is_some_and(target_has_top_level_await),
    }
}

/// 表达式级顶层 `await` 游走：命中 `AwaitExpression` 即真；进入子表达式容器，
/// 函数表达式/箭头/类表达式体不进入。
fn expr_has_top_level_await(expr: &Expression) -> bool {
    match expr {
        Expression::AwaitExpression(_) => true,
        Expression::BinaryExpression(bin) => {
            expr_has_top_level_await(&bin.left) || expr_has_top_level_await(&bin.right)
        }
        Expression::LogicalExpression(logic) => {
            expr_has_top_level_await(&logic.left) || expr_has_top_level_await(&logic.right)
        }
        Expression::ConditionalExpression(cond) => {
            expr_has_top_level_await(&cond.test)
                || expr_has_top_level_await(&cond.consequent)
                || expr_has_top_level_await(&cond.alternate)
        }
        Expression::CallExpression(call) => {
            expr_has_top_level_await(&call.callee)
                || call
                    .arguments
                    .iter()
                    .any(|a| a.as_expression().is_some_and(expr_has_top_level_await))
        }
        Expression::NewExpression(new_expr) => {
            expr_has_top_level_await(&new_expr.callee)
                || new_expr
                    .arguments
                    .iter()
                    .any(|a| a.as_expression().is_some_and(expr_has_top_level_await))
        }
        Expression::ComputedMemberExpression(m) => {
            expr_has_top_level_await(&m.object) || expr_has_top_level_await(&m.expression)
        }
        Expression::StaticMemberExpression(m) => expr_has_top_level_await(&m.object),
        Expression::PrivateFieldExpression(m) => expr_has_top_level_await(&m.object),
        Expression::ChainExpression(chain) => chain_element_has_top_level_await(&chain.expression),
        Expression::ArrayExpression(arr) => arr.elements.iter().any(|e| match e {
            ArrayExpressionElement::SpreadElement(spread) => expr_has_top_level_await(&spread.argument),
            _ => e.as_expression().is_some_and(expr_has_top_level_await),
        }),
        Expression::ObjectExpression(obj) => obj.properties.iter().any(|p| match p {
            ObjectPropertyKind::ObjectProperty(prop) => {
                (prop.computed && prop.key.as_expression().is_some_and(expr_has_top_level_await))
                    || expr_has_top_level_await(&prop.value)
            }
            ObjectPropertyKind::SpreadProperty(spread) => expr_has_top_level_await(&spread.argument),
        }),
        Expression::SequenceExpression(seq) => seq.expressions.iter().any(|e| expr_has_top_level_await(e)),
        Expression::TemplateLiteral(tmpl) => tmpl.expressions.iter().any(|e| expr_has_top_level_await(e)),
        Expression::TaggedTemplateExpression(tagged) => {
            expr_has_top_level_await(&tagged.tag)
                || tagged.quasi.expressions.iter().any(|e| expr_has_top_level_await(e))
        }
        // 赋值左值是绑定目标（计算成员键可含可求值子表达式），右值与左值目标都游走。
        Expression::AssignmentExpression(assign) => {
            target_has_top_level_await(&assign.left) || expr_has_top_level_await(&assign.right)
        }
        Expression::UpdateExpression(update) => simple_target_has_top_level_await(&update.argument),
        Expression::UnaryExpression(unary) => expr_has_top_level_await(&unary.argument),
        Expression::ParenthesizedExpression(paren) => expr_has_top_level_await(&paren.expression),
        Expression::YieldExpression(yield_expr) => {
            yield_expr.argument.as_ref().is_some_and(|a| expr_has_top_level_await(a))
        }
        Expression::PrivateInExpression(private_in) => expr_has_top_level_await(&private_in.right),
        Expression::ImportExpression(import_expr) => {
            expr_has_top_level_await(&import_expr.source)
                || import_expr.options.as_ref().is_some_and(|o| expr_has_top_level_await(o))
        }
        // 函数体：独立异步语义边界，不进入。
        Expression::FunctionExpression(_) | Expression::ArrowFunctionExpression(_) | Expression::ClassExpression(_) => {
            false
        }
        // 字面量/标识符/this/super/meta 等无子表达式。
        _ => false,
    }
}

/// 可选链元素顶层 `await` 游走：链元素是成员/调用/TS 非空形态，逐一进入子表达式。
fn chain_element_has_top_level_await(element: &ChainElement) -> bool {
    match element {
        ChainElement::CallExpression(call) => {
            expr_has_top_level_await(&call.callee)
                || call
                    .arguments
                    .iter()
                    .any(|a| a.as_expression().is_some_and(expr_has_top_level_await))
        }
        ChainElement::TSNonNullExpression(non_null) => expr_has_top_level_await(&non_null.expression),
        ChainElement::ComputedMemberExpression(computed) => {
            expr_has_top_level_await(&computed.object) || expr_has_top_level_await(&computed.expression)
        }
        ChainElement::StaticMemberExpression(static_member) => expr_has_top_level_await(&static_member.object),
        ChainElement::PrivateFieldExpression(private_field) => expr_has_top_level_await(&private_field.object),
    }
}

/// 合成默认导出的源绑定名（匿名 default 函数/类与 default 表达式共用）。
/// 含 `*`，与任何用户标识符都不可能重名。
pub(crate) const SYNTHETIC_DEFAULT_BINDING: &str = "*default*";

/// 收集模块自身导出名 → 源绑定名映射：把 self-import 的局部名别名到该映射给出的
/// 源绑定，使别名读/写/TDZ/const 全部经源绑定通道自然成立。
///
/// # 边界与前提
/// - 带声明的导出：var/fn/class 的每个绑定名 → 自身名。
/// - 无 source 再导出 `export { x as y }`：`y → x`。
/// - self source 再导出 `export { local as indirect } from './self'`：`indirect → local`。
/// - 非 self source 再导出与 star 转发不入表（跨模块面由运行期刷新承载），
///   映射缺失时调用方回退非别名路径。
/// - `export default`：具名 fn/class → 具名 id；匿名 fn/class 与表达式 → 合成 `*default*`。
///
/// # 注意事项
/// - 须在依赖收集循环之后构建（self 再导出判定读 `module_self_import_specs`）。
fn module_export_name_map(body: &[Statement], self_specs: &HashSet<String>) -> StringMap {
    let mut map = HashMap::new();
    for stmt in body {
        match stmt {
            Statement::ExportNamedDeclaration(exp) => {
                if let Some(decl) = &exp.declaration {
                    match decl {
                        Declaration::VariableDeclaration(vd) => {
                            for d in &vd.declarations {
                                if let BindingPattern::BindingIdentifier(bi) = &d.id {
                                    let name = bi.name.to_string();
                                    map.insert(name.clone(), name);
                                }
                            }
                        }
                        Declaration::FunctionDeclaration(fd) => {
                            if let Some(id) = &fd.id {
                                let name = id.name.to_string();
                                map.insert(name.clone(), name);
                            }
                        }
                        Declaration::ClassDeclaration(cl) => {
                            if let Some(id) = &cl.id {
                                let name = id.name.to_string();
                                map.insert(name.clone(), name);
                            }
                        }
                        _ => {}
                    }
                } else if let Some(src) = &exp.source {
                    // self 再导出：导出名解析到本模块的本地名，本模块体执行中
                    // 该本地名（可能是 import 名或本地声明）对别名可见。
                    if self_specs.contains(src.value.as_str()) {
                        for spec in &exp.specifiers {
                            map.insert(module_export_name_str(&spec.exported), module_export_name_str(&spec.local));
                        }
                    }
                } else {
                    // 无 source 再导出：导出名直接映射到本地声明名。
                    for spec in &exp.specifiers {
                        map.insert(module_export_name_str(&spec.exported), module_export_name_str(&spec.local));
                    }
                }
            }
            Statement::ExportDefaultDeclaration(exp) => {
                let source = match &exp.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(fd) => {
                        fd.id.as_ref().map(|id| id.name.to_string())
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(cl) => cl.id.as_ref().map(|id| id.name.to_string()),
                    _ => None,
                };
                map.insert(
                    DEFAULT_EXPORT_NAME.to_string(),
                    source.unwrap_or_else(|| SYNTHETIC_DEFAULT_BINDING.to_string()),
                );
            }
            _ => {}
        }
    }
    map
}

impl Emitter {
    /// 编译 ES module：顶层 body + 递归依赖。
    /// `module_path` 为模块文件路径；入口即归一为规范绝对路径（依赖解析基准 =
    /// 其父目录），与加载器 resolve 的绝对规范口径对齐，使自导入身份比较稳定。
    pub fn emit_program_module(
        &self, program: &oxide_parser::Program, module_path: &str, loader: &mut dyn ModuleSourceLoader,
    ) -> Result<IRFunction, CompileError> {
        emit_debug!("emit_program_module: {} stmts", program.body.len());
        // 顶层模块路径归一为规范绝对路径：自导入身份比较（resolved.path ==
        // module_path）与 base_dir 需与加载器 resolve 的 canonicalize 绝对口径
        // 一致——若保留相对发现路径，自导入比较恒 false、自导入被当外部依赖
        // 重编译。文件不存在（虚拟/内存模块）时 canonicalize 失败，保留原路径。
        let canonical = std::fs::canonicalize(module_path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| module_path.to_string());
        let module_path = canonical.as_str();
        let mut ctx = CompileCtx::new();
        // 模块顶层 var/function 不写全局对象（模块作用域绑定）。
        ctx.is_global_scope = false;
        // ES module 顶层恒严格模式（模块代码是严格模式代码，嵌套函数经父 ctx 继承）。
        ctx.is_strict = true;
        let mut path_stack = vec![module_path.to_string()];
        let mut graph = ModuleDepGraph::new();
        self.emit_module_into_ctx(program, module_path, loader, &mut path_stack, &mut ctx, true, &mut graph)?;
        Ok(ctx.assemble_ir(ParamLayout { base: 0, count: 0 }, None))
    }

    /// 模块体 emit（顶层与依赖模块共用入口）。
    ///
    /// `top_level` 区分收尾返回口径：顶层模块求值完成值按规范为空记录
    /// （对外 undefined），依赖模块经 `__moduleEval` 以返回值作命名空间对象。
    #[allow(clippy::too_many_arguments)]
    fn emit_module_into_ctx(
        &self, program: &oxide_parser::Program, module_path: &str, loader: &mut dyn ModuleSourceLoader,
        path_stack: &mut Vec<String>, ctx: &mut CompileCtx, top_level: bool, graph: &mut ModuleDepGraph,
    ) -> Result<(), CompileError> {
        // 深循环依赖深度上限：path_stack 逐层递归编译嵌套副本，超限报错防栈溢出。
        const MAX_PATH_DEPTH: usize = 64;
        if path_stack.len() > MAX_PATH_DEPTH {
            return Err(CompileError::Unsupported {
                detail: format!("module import depth limit exceeded: {}", path_stack.len()),
            });
        }
        let body = &program.body;

        // 模块作用域六个名字面单趟收集（模块顶层无形参，param_names 传空）：
        // builtin 排除 / own 绑定 / 入口 var 与词法实例化各调用点共用此结果。
        // 模块帧的顶层绑定归模块环境。
        let scope_names = collect_fn_scope_names(&[], body, EnvKind::Module);

        // —— 预声明（镜像 emit_program；import/export 包装的声明也计入 hoisting）——
        self.predeclare_function_declarations(body, ctx);
        // 模块顶层词法声明名排除镜像登记（词法绑定遮蔽同名全局属性，同 program.rs）。
        let lexical_excluded = scope_names.direct_lexical_names.clone();
        self.pre_register_builtin_references(body, &lexical_excluded, ctx);
        self.predeclare_var_declarations(body, ctx);
        // 模块 lexical 声明入模块环境（非全局对象），不做受限全局名检查。
        let _ = self.predeclare_lexical_declarations(body, ctx);

        // 闭包捕获分析（import 绑定名纳入 own_bindings，供嵌套函数 cell 捕获）。
        ctx.bindings.own_bindings = scope_names.own_binding_names.clone();
        // 捕获扫描环境上下文：模块帧归模块环境，父链读编译上下文环境描述。
        let capture_env = CaptureEnv::from_ctx(ctx, EnvKind::Module);
        let captured = collect_captured_bindings(&capture_env, body, &[], &ctx.bindings.own_bindings);
        // eval 可见名注入：嵌套直接 eval 点可见的模块顶层名并入捕获集（eval
        // 字符串对 AST 分析不透明，仅被 eval 引用的名字不进静态捕获集）。模块帧
        // 为它们建 cell，嵌套函数帧经 upvalue 持有，eval 物化点读 upvalue 而非
        // 继承拷贝的死寄存器。块级声明名一并纳入自身层（与函数帧同规则）。
        // 自身层按环境描述构造：模块环境绑定携带环境归属，块级名补块环境种类。
        let eval_own_layer = own_layer_from_envs(&ctx.bindings.own_bindings, &scope_names, capture_env.frame);
        let eval_prescan = collect_eval_prescan(capture_env, &eval_own_layer, body);
        ctx.set_captured_bindings(merge_injected_capture_names(captured, &eval_prescan.own_at_nested));
        // 模块顶层函数级绑定 cell 索引回填：预声明已完成，绑定已齐。
        ctx.backfill_captured_cell_idxs();
        // 帧入口预置 eval overlay cell：含直接 eval 调用点的模块帧在体语句发射前
        // 把空 overlay 对象放进保留 cell，消费端不受调用点被分支跳转跳过的影响。
        if !eval_prescan.site_decls.is_empty() {
            self.emit_eval_overlay_cell_init(ctx);
        }

        // —— 模块规范路径进编译上下文：`import.meta` 发射与嵌套函数继承据此。
        ctx.module_path = Some(module_path.to_string());

        // —— 模块命名空间对象 ——
        let ns_reg = self.emit_module_call(ctx, "__moduleObject", &[])?;
        ctx.module_ns_reg = Some(ns_reg);

        // —— 记录协议入口：物化规范路径寄存器并写 Linking 记录。顶层模块经
        // `vm.run` 直跑时由此登记；依赖模块与 `__moduleEval` 写的 Linking 记录
        // 同值，重复写入幂等。——
        if MODULE_RECORD_PROTOCOL {
            let path_reg = self.load_string_const(module_path, ctx);
            ctx.module_path_reg = Some(path_reg);
            self.emit_module_call(ctx, "__moduleBegin", &[path_reg, ns_reg])?;
        }

        // —— 依赖收集（import + re-export/star 的 source，按首次出现去重，记 phase）——
        // eager_order 为各 spec 首个 eager 语句的出现序（编译序）；defer_order 为各
        // spec 首次出现序（求值发射序，evaluationList 序）。无 defer 的模块两序与
        // 首次出现序恒等，发射产物与现态逐字节一致。
        let base_dir = Path::new(module_path)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut phase_map: HashMap<String, DepPhase> = HashMap::new();
        let mut eager_order: Vec<String> = Vec::new();
        let mut defer_order: Vec<String> = Vec::new();
        // 语句源序（spec, 是否 defer）：evaluationList 求值发射序的权威口径——
        // 每条语句按源位贡献（defer 语句贡献其 TLA 传递依赖、eager 语句贡献模块
        // 本体），mixed 依赖的求值点落在其 eager 语句位（非首次出现位）。
        let mut stmt_order: Vec<(String, bool)> = Vec::new();
        for stmt in body {
            let (spec, attrs, is_defer) = match stmt {
                Statement::ImportDeclaration(imp) => {
                    let is_defer = imp.phase == Some(ImportPhase::Defer);
                    (imp.source.value.to_string(), module_attributes(&imp.with_clause), is_defer)
                }
                Statement::ExportNamedDeclaration(exp) => {
                    if let Some(src) = &exp.source {
                        (src.value.to_string(), module_attributes(&exp.with_clause), false)
                    } else {
                        continue;
                    }
                }
                Statement::ExportAllDeclaration(exp) => {
                    (exp.source.value.to_string(), module_attributes(&exp.with_clause), false)
                }
                _ => continue,
            };
            stmt_order.push((spec.clone(), is_defer));
            let is_new = !phase_map.contains_key(&spec);
            let entry = phase_map.entry(spec.clone()).or_insert_with(|| DepPhase {
                eager: false,
                defer: false,
                attrs,
            });
            if is_new {
                defer_order.push(spec.clone());
            }
            if !is_defer && !entry.eager {
                entry.eager = true;
                eager_order.push(spec.clone());
            }
            if is_defer {
                entry.defer = true;
            }
        }

        // 本模块自身导出名与 var 作用域导出名：自导入 mixed 的 defer 预注册复用，
        // 亦供下方绑定循环与 live 预注册消费。
        let own_export_names = module_own_export_names(body);
        let var_scoped_export_names = module_var_scoped_export_names(body);

        // 本模块自身顶层 `await` 标志（`[[HasTLA]]`）：决定本模块是否按异步求值编译。
        let own_tla = module_has_top_level_await(body);
        // 异步 eager 依赖的 (spec, `__moduleEval` 返回的 promise 寄存器)：prelude
        // 聚合 gate 消费。defer-only 依赖不求值、不产生 promise，不入此集。
        let mut async_dep_promises: Vec<(String, u32)> = Vec::new();
        let mut hoisted_tla_promises: Vec<u32> = Vec::new();
        let mut cycle_roots_hoisted: HashSet<String> = HashSet::new();

        // 逐依赖发射数据：编译期（旧序）记录闭包寄存器与求值信息，求值期
        // （evaluationList 序）消费。
        #[derive(Clone)]
        struct DepEmitData {
            fn_reg: Option<u32>,
            own_names: HashSet<String>,
            var_scoped: HashSet<String>,
            eval_async: bool,
            path: String,
            is_self: bool,
            is_defer: bool,
            /// 环回祖先路径：依赖在编译 path_stack 上（祖先模块），不编译嵌套
            /// 副本，求值期经 `__moduleNsByPath` 取祖先进行中的命名空间。
            cycle_path: Option<String>,
            /// 依赖静态导出声明表四元组：导入方在依赖求值前发射，链接检查
            /// （再导出链接、导入绑定解析）先于依赖本体见导出条目。
            triples: Vec<(String, String, String, String)>,
        }
        let mut dep_data: HashMap<String, DepEmitData> = HashMap::new();
        // spec → 依赖规范路径（阶段一解析回填，声明表发射消费）。
        let mut dep_path_by_spec: HashMap<String, String> = HashMap::new();

        // —— 阶段一：编译依赖（旧序：eager 组按 eager 语句序、defer-only 组随后），
        // 发 CREATE_CLOSURE 并登记子模块树；求值发射推迟到阶段二（evaluationList 序）。——
        for spec in eager_order {
            let phase = &phase_map[&spec];
            let attr_refs: Vec<(&str, &str)> = phase.attrs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            let resolved = loader.resolve(&base_dir, &spec, &attr_refs)?;
            dep_path_by_spec.insert(spec.clone(), resolved.path.clone());
            let is_self = resolved.path == module_path;
            let is_cycle = !is_self && path_stack.contains(&resolved.path);
            let (fn_reg, dep_eval_async, dep_own_names, dep_var_scoped, dep_triples) = if is_self {
                // 自导入：读自身命名空间（依赖即本模块，勿递归）。
                (None, false, own_export_names.clone(), var_scoped_export_names.clone(), Vec::new())
            } else if is_cycle {
                // 环回祖先：不编译嵌套副本，求值期经 `__moduleNsByPath` 取祖先
                // 进行中的命名空间；导入方强制 live，预注册提前到依赖求值前。
                (None, false, HashSet::new(), HashSet::new(), Vec::new())
            } else {
                path_stack.push(resolved.path.clone());
                let (dep_ir, dep_reassignable, dep_own_names, dep_var_scoped, dep_eval_async, dep_triples) =
                    match resolved.kind {
                        ModuleKind::Js => self.compile_js_dep(&resolved, loader, path_stack, graph)?,
                        ModuleKind::Json => (
                            self.compile_data_dep("json", &resolved.source)?,
                            false,
                            HashSet::from([DEFAULT_EXPORT_NAME.to_string()]),
                            HashSet::from([DEFAULT_EXPORT_NAME.to_string()]),
                            false,
                            Vec::new(),
                        ),
                        ModuleKind::Text => (
                            self.compile_data_dep("text", &resolved.source)?,
                            false,
                            HashSet::from([DEFAULT_EXPORT_NAME.to_string()]),
                            HashSet::from([DEFAULT_EXPORT_NAME.to_string()]),
                            false,
                            Vec::new(),
                        ),
                        ModuleKind::Bytes => (
                            self.compile_data_dep("bytes", &resolved.source)?,
                            false,
                            HashSet::from([DEFAULT_EXPORT_NAME.to_string()]),
                            HashSet::from([DEFAULT_EXPORT_NAME.to_string()]),
                            false,
                            Vec::new(),
                        ),
                    };
                path_stack.pop();
                let dep_has_reexport = dep_ir
                    .builtin_reg_map
                    .iter()
                    .any(|(n, _)| matches!(n.as_str(), "__moduleRegSetReexport" | "__moduleStar" | "__moduleNsByPath"));
                ctx.nested.push(dep_ir);
                ctx.module_dep_reassignable.insert(spec.clone(), dep_reassignable);
                ctx.module_dep_has_reexport.insert(spec.clone(), dep_has_reexport);
                let fn_reg = ctx.alloc_reg();
                ctx.inst(Inst::create_closure(Operand::Reg(fn_reg), ctx.nested.len() as u16));
                (Some(fn_reg), dep_eval_async, dep_own_names, dep_var_scoped, dep_triples)
            };
            dep_data.insert(
                spec.clone(),
                DepEmitData {
                    fn_reg,
                    own_names: dep_own_names,
                    var_scoped: dep_var_scoped,
                    eval_async: dep_eval_async,
                    path: resolved.path,
                    is_self: is_self || is_cycle,
                    is_defer: phase.defer,
                    cycle_path: is_cycle.then(|| dep_path_by_spec[&spec].clone()),
                    triples: dep_triples,
                },
            );
        }

        // defer-only 组（eager == false 的 spec，按 defer_order）：编译入子模块树、
        // 发 CREATE_CLOSURE，求值发射推迟到阶段二。
        for spec in &defer_order {
            let phase = &phase_map[spec];
            if phase.eager {
                continue;
            }
            let attr_refs: Vec<(&str, &str)> = phase.attrs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            let resolved = loader.resolve(&base_dir, spec, &attr_refs)?;
            let is_ancestor = resolved.path == module_path || path_stack.contains(&resolved.path);
            if is_ancestor {
                // 哨兵：模块函数在导入方 prelude 期不可得（自导入是自身、祖先是
                // 父链），defer 回边在导入图上成环，编译期不得报循环。
                dep_data.insert(
                    spec.clone(),
                    DepEmitData {
                        fn_reg: None,
                        own_names: HashSet::new(),
                        var_scoped: HashSet::new(),
                        eval_async: false,
                        path: resolved.path,
                        is_self: true,
                        is_defer: true,
                        cycle_path: None,
                        triples: Vec::new(),
                    },
                );
            } else {
                path_stack.push(resolved.path.clone());
                let (dep_ir, _dep_reassignable, dep_own_names, dep_var_scoped, _dep_eval_async, dep_triples) =
                    match resolved.kind {
                        ModuleKind::Js => self.compile_js_dep(&resolved, loader, path_stack, graph)?,
                        ModuleKind::Json => (
                            self.compile_data_dep("json", &resolved.source)?,
                            false,
                            HashSet::from([DEFAULT_EXPORT_NAME.to_string()]),
                            HashSet::from([DEFAULT_EXPORT_NAME.to_string()]),
                            false,
                            Vec::new(),
                        ),
                        ModuleKind::Text => (
                            self.compile_data_dep("text", &resolved.source)?,
                            false,
                            HashSet::from([DEFAULT_EXPORT_NAME.to_string()]),
                            HashSet::from([DEFAULT_EXPORT_NAME.to_string()]),
                            false,
                            Vec::new(),
                        ),
                        ModuleKind::Bytes => (
                            self.compile_data_dep("bytes", &resolved.source)?,
                            false,
                            HashSet::from([DEFAULT_EXPORT_NAME.to_string()]),
                            HashSet::from([DEFAULT_EXPORT_NAME.to_string()]),
                            false,
                            Vec::new(),
                        ),
                    };
                path_stack.pop();
                ctx.nested.push(dep_ir);
                let fn_reg = ctx.alloc_reg();
                ctx.inst(Inst::create_closure(Operand::Reg(fn_reg), ctx.nested.len() as u16));
                dep_data.insert(
                    spec.clone(),
                    DepEmitData {
                        fn_reg: Some(fn_reg),
                        own_names: dep_own_names,
                        var_scoped: dep_var_scoped,
                        eval_async: false,
                        path: resolved.path,
                        is_self: false,
                        is_defer: true,
                        cycle_path: None,
                        triples: dep_triples,
                    },
                );
            }
        }

        // —— 循环模块：导出声明表全模块发射，预注册提前到依赖求值前 ——
        // 环回导入方经 `__modulePreregPath` 按祖先声明表预注册祖先导出（幂等），
        // 祖先可以不是环模块，声明表须全模块可用。环回模块自身预注册同样提前：
        // 环回绑定与 star 复制在依赖求值期即读祖先条目。非循环模块仅多一条
        // 声明表调用，行为不变。
        let has_cycle = dep_data.values().any(|d| d.cycle_path.is_some());
        if MODULE_RECORD_PROTOCOL {
            // source-phase 导入的局部名先登记来源身份（`~source~` 哨兵），供下方
            // `export { local }` 声明表把该局部名解析到来源模块，使同名异源经星号
            // 汇合时身份可比（source-phase 两导入指向同一 ModuleSource 即不歧义）。
            for stmt in body {
                if let Statement::ImportDeclaration(imp) = stmt {
                    if imp.phase == Some(ImportPhase::Source) {
                        let dp = dep_path_by_spec.get(imp.source.value.as_str()).cloned().unwrap_or_default();
                        if let Some(specs) = &imp.specifiers {
                            for sp in specs {
                                let local = match sp {
                                    ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                                        Some(s.local.name.to_string())
                                    }
                                    ImportDeclarationSpecifier::ImportSpecifier(s) => Some(s.local.name.to_string()),
                                    _ => None,
                                };
                                if let Some(l) = local {
                                    ctx.module_import_origins
                                        .insert(l, (dp.clone(), MODULE_SOURCE_BINDING.to_string()));
                                }
                            }
                        }
                    }
                }
            }
            // 导出声明表：源序四元组（导出名, 来源路径, 来源绑定, varlike）。
            let mut triples: Vec<(String, String, String, String)> = Vec::new();
            for stmt in body {
                match stmt {
                    Statement::ExportNamedDeclaration(exp) => {
                        if let Some(decl) = &exp.declaration {
                            match decl {
                                Declaration::VariableDeclaration(vd) => {
                                    for d in &vd.declarations {
                                        if let BindingPattern::BindingIdentifier(bi) = &d.id {
                                            let name = bi.name.as_str();
                                            let varlike = var_scoped_export_names.contains(name);
                                            triples.push((
                                                name.to_string(),
                                                String::new(),
                                                name.to_string(),
                                                varlike.to_string(),
                                            ));
                                        }
                                    }
                                }
                                Declaration::FunctionDeclaration(fd) => {
                                    if let Some(id) = &fd.id {
                                        let name = id.name.as_str();
                                        triples.push((name.to_string(), String::new(), name.to_string(), "1".into()));
                                    }
                                }
                                Declaration::ClassDeclaration(cl) => {
                                    if let Some(id) = &cl.id {
                                        let name = id.name.as_str();
                                        triples.push((name.to_string(), String::new(), name.to_string(), "0".into()));
                                    }
                                }
                                _ => {}
                            }
                        } else if let Some(src) = &exp.source {
                            let dep_path = dep_path_by_spec.get(src.value.as_str()).cloned().unwrap_or_default();
                            for spec in &exp.specifiers {
                                let exported = module_export_name_str(&spec.exported);
                                let local = module_export_name_str(&spec.local);
                                triples.push((exported, dep_path.clone(), local, "0".into()));
                            }
                        } else {
                            for spec in &exp.specifiers {
                                let exported = module_export_name_str(&spec.exported);
                                let local = module_export_name_str(&spec.local);
                                // source-phase 导入局部名再导出：声明表解析到来源模块
                                // 的 `~source~` 绑定（与星号汇合的身份比较一致）。
                                let (tsource, timported, tvarlike) = match ctx.module_import_origins.get(&local) {
                                    Some((p, b)) => (p.clone(), b.clone(), "0".to_string()),
                                    None => (
                                        String::new(),
                                        local.clone(),
                                        var_scoped_export_names.contains(&local).to_string(),
                                    ),
                                };
                                triples.push((exported, tsource, timported, tvarlike));
                            }
                        }
                    }
                    Statement::ExportDefaultDeclaration(_) => {
                        triples.push((
                            DEFAULT_EXPORT_NAME.to_string(),
                            String::new(),
                            DEFAULT_EXPORT_NAME.to_string(),
                            "0".into(),
                        ));
                    }
                    Statement::ExportAllDeclaration(exp) => {
                        let dep_path = dep_path_by_spec.get(exp.source.value.as_str()).cloned().unwrap_or_default();
                        match &exp.exported {
                            Some(exported) => triples.push((
                                module_export_name_str(exported),
                                dep_path,
                                MODULE_NAMESPACE_BINDING.to_string(),
                                "0".into(),
                            )),
                            None => triples.push(("*".to_string(), dep_path, "*".to_string(), "0".into())),
                        }
                    }
                    _ => {}
                }
            }
            let path_reg = ctx.module_path_reg.expect("循环模块必有路径寄存器");
            let mut args = vec![path_reg];
            for (exported, source, imported, varlike) in &triples {
                args.push(self.load_string_const(exported, ctx));
                args.push(self.load_string_const(source, ctx));
                args.push(self.load_string_const(imported, ctx));
                args.push(self.load_string_const(varlike, ctx));
            }
            self.emit_module_call(ctx, "__moduleDeclareExports", &args)?;
            ctx.module_declared_triples = triples;
            // 预注册提前（仅环回模块）：依赖求值前按名序注册全部本地导出名，
            // var/函数类已初始化，lexical/class 保持 TDZ。
            if has_cycle {
                let mut export_names: Vec<String> = own_export_names.iter().cloned().collect();
                export_names.sort();
                for name in &export_names {
                    let name_reg = self.load_string_const(name, ctx);
                    let var_like_reg = self.load_bool_const(var_scoped_export_names.contains(name), ctx);
                    self.emit_module_call(ctx, "__modulePreRegister", &[ns_reg, name_reg, var_like_reg])?;
                }
            }
        }

        // 循环模块提前铺垫：函数声明闭包、捕获 cell 与活读映射须在依赖求值前就绪。
        // 环回依赖在自身求值期即调用本模块提升函数（规范在实例化期初始化函数绑定），
        // 环回绑定与 star 复制在依赖求值期读捕获 cell 与命名空间条目。live 模块
        // （含可重赋导出或环回）一律提前：物化闭包写入 cell/ns，活读登记置于
        // PRE-HOIST 前使函数体走活读。非 live 模块（const-only）不发射，IR 不变。
        let export_name_map_early = module_export_name_map(body, &ctx.module_self_import_specs);
        // 提前铺垫触发：环回模块，或存在非自身依赖（依赖在依赖求值期即可能回调本
        // 模块导出/捕获 cell）。仅自依赖（self-import）的模块无需提前，走依赖求值后
        // 的常规铺垫（导入绑定已声明，函数体可解析导入名）。
        let has_nonself_dep = dep_data.values().any(|d| !d.is_self);
        let live_active_early = (module_has_reassignable_export(body, &export_name_map_early) || has_cycle)
            && (has_cycle || has_nonself_dep);
        if live_active_early {
            ctx.module_live_ns_active = true;
            // 活读映射登记（编译期，与导入绑定初始化幂等）：全部导入名登记活读，
            // 同名并入环回活读集合，嵌套函数帧继承活读。提前物化的 hoisted 函数
            // 在依赖求值期读导入名（含 const 非环依赖）不落全局读。dep_ns 槽寄存器
            // 在路径活读面不使用（传本模块 ns 占位）。source 相位的全部局部名绑定
            // 来源模块的 ModuleSource 对象，按 `~source~` 哨兵登记，不按导出名。
            for stmt in body {
                if let Statement::ImportDeclaration(imp) = stmt {
                    let source_phase = imp.phase == Some(ImportPhase::Source);
                    let dep_spec = imp.source.value.to_string();
                    let dep_path = dep_path_by_spec.get(&dep_spec).cloned().unwrap_or_default();
                    let has_reexport = ctx.module_dep_has_reexport.get(dep_spec.as_str()).copied().unwrap_or(false);
                    if let Some(specifiers) = &imp.specifiers {
                        for sp in specifiers {
                            let (local, imported) = match sp {
                                ImportDeclarationSpecifier::ImportSpecifier(s) => {
                                    (s.local.name.to_string(), module_export_name_str(&s.imported))
                                }
                                ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                                    (s.local.name.to_string(), DEFAULT_EXPORT_NAME.to_string())
                                }
                                _ => continue,
                            };
                            let imported = if source_phase { MODULE_SOURCE_BINDING.to_string() } else { imported };
                            ctx.module_live_imports.insert(local.clone(), (ns_reg, imported.clone()));
                            ctx.module_live_import_paths.insert(local.clone(), dep_path.clone());
                            ctx.module_cycle_live_names.insert(local.clone());
                            if has_reexport {
                                ctx.module_reexport_live_names.insert(local);
                            }
                        }
                    }
                }
            }
            // 导出声明表反演：循环模块恒 live；self-import spec 在导入绑定初始化后
            // 由下方非循环臂细化，此处按现有 spec 集构建。
            let mut pairs_early: Vec<(&String, &String)> = export_name_map_early
                .iter()
                .map(|(exported, source)| (source, exported))
                .collect();
            pairs_early.sort();
            for (source, exported) in pairs_early {
                let Some(reg) = ctx.scopes.symbols.lookup_any(source) else {
                    continue;
                };
                ctx.module_local_export_regs.entry(reg).or_default().push(exported.clone());
            }
            // live 模块导出预注册提前到依赖求值前：环回依赖在依赖求值期读命名空间槽，
            // 槽须先存在。var/函数类初始化为 undefined，lexical/class 保持 TDZ。
            // 幂等：环回预注册臂（上方）可能已注册同名条目。
            {
                let mut export_names_early: Vec<String> = own_export_names.iter().cloned().collect();
                export_names_early.sort();
                for name in &export_names_early {
                    let name_reg = self.load_string_const(name, ctx);
                    let var_like_reg = self.load_bool_const(var_scoped_export_names.contains(name), ctx);
                    self.emit_module_call(ctx, "__modulePreRegister", &[ns_reg, name_reg, var_like_reg])?;
                }
            }
            // 捕获 cell 占位 + 别名归并提前：环回依赖在依赖求值期读捕获 cell。
            self.reconcile_alias_captures(ctx);
            {
                let mut var_names: Vec<String> = scope_names
                    .var_binding_names
                    .iter()
                    .filter(|n| !ctx.param_names.contains(n.as_str()))
                    .filter(|n| ctx.bindings.captured_bindings.contains_key(n.as_str()))
                    .cloned()
                    .collect();
                var_names.sort();
                if !var_names.is_empty() {
                    let undef_reg = self.emit_undefined(ctx);
                    for name in var_names {
                        if let Some(&cell_idx) = ctx.bindings.captured_bindings.get(&name) {
                            ctx.inst(Inst::new(
                                OpCode::MAKE_CELL,
                                Operand::Reg(undef_reg),
                                Operand::Imm(cell_idx as u16),
                                Operand::None,
                            ));
                        }
                    }
                }
                let mut lex_names: Vec<String> = scope_names
                    .direct_lexical_names
                    .iter()
                    .filter(|n| !ctx.param_names.contains(n.as_str()))
                    .filter(|n| ctx.bindings.captured_bindings.contains_key(n.as_str()))
                    .cloned()
                    .collect();
                lex_names.sort();
                if !lex_names.is_empty() {
                    let undef_reg = self.emit_undefined(ctx);
                    for name in lex_names {
                        if let Some(&cell_idx) = ctx.bindings.captured_bindings.get(&name) {
                            ctx.inst(Inst::new(
                                OpCode::MAKE_CELL,
                                Operand::Reg(undef_reg),
                                Operand::Imm(cell_idx as u16 | 0x0100),
                                Operand::None,
                            ));
                        }
                    }
                }
            }
            // 提升的函数声明提前物化：闭包写入 cell/ns，环回依赖求值期即可调用。
            for stmt in body {
                if is_hoisted_function_decl(stmt) {
                    self.emit_statement(stmt, ctx)?;
                }
            }
        }

        // —— 阶段二：按 evaluationList 序（语句源位交错）发射求值——每条语句按源位
        // 贡献：defer 语句提升其 TLA 传递依赖、eager 语句求值模块本体（去重，mixed
        // 依赖的求值点落在其 eager 语句位而非首次出现位）。——
        let mut evaluated_specs: HashSet<String> = HashSet::new();
        let mut hoisted_tla: HashSet<String> = HashSet::new();
        // 依赖静态声明表全量提前发射：链接检查（再导出链接、导入绑定解析、
        // star 链解析）在任一依赖求值前须见全部依赖导出条目。
        {
            let mut dep_specs: Vec<&String> = dep_data.keys().collect();
            dep_specs.sort();
            for spec in dep_specs {
                let data = &dep_data[spec];
                // triples 为空的依赖也要落记录：动态导入按路径查在途记录轮询，
                // 缺记录会触发独立重编译（模块实例分裂，绑定身份错乱）。
                if data.path.is_empty() {
                    continue;
                }
                let dargs = {
                    let mut a = vec![self.load_string_const(&data.path, ctx)];
                    for (exported, source, imported, varlike) in &data.triples {
                        a.push(self.load_string_const(exported, ctx));
                        a.push(self.load_string_const(source, ctx));
                        a.push(self.load_string_const(imported, ctx));
                        a.push(self.load_string_const(varlike, ctx));
                    }
                    a
                };
                self.emit_module_call(ctx, "__moduleDeclareExports", &dargs)?;
            }
        }
        // 环回依赖就绪预检：deferred 同步求值（EnsureDeferredNamespaceEvaluation）在
        // 求值任何依赖前对环回目标做 ReadyForSyncExecution 检查（目标仍在求值即抛
        // cyclic TypeError）。置于依赖求值循环前，确保 dep-3 等同步依赖不被提前求值。
        for (spec, _) in &stmt_order {
            if let Some(cyc) = dep_data.get(spec).and_then(|d| d.cycle_path.clone()) {
                let cyc_reg = self.load_string_const(&cyc, ctx);
                self.emit_module_call(ctx, "__moduleNsByPath", &[cyc_reg])?;
            }
        }
        for (spec, is_defer) in &stmt_order {
            let phase = &phase_map[spec];
            let data = dep_data.get(spec).cloned().unwrap_or_else(|| DepEmitData {
                fn_reg: None,
                own_names: HashSet::new(),
                var_scoped: HashSet::new(),
                eval_async: false,
                path: String::new(),
                is_self: false,
                is_defer: false,
                cycle_path: None,
                triples: Vec::new(),
            });
            if *is_defer {
                // defer 语句：提升本模块的 TLA 传递依赖（去重，已提升者不重发）。
                // 提升模块在导入方 prelude 期启动（TLA 模块挂起返 promise），其
                // promise 登记进聚合 gate；deferred 模块 prelude 再求值时经
                // per-module 状态取缓存命名空间，防双求值。
                //
                // 传递 TLA 依赖编译在中间模块的 `ctx.nested`，入口侧无直接引用：
                // 按 path 取图缓存的完整 IR，push 进入口自己的 `ctx.nested` 再发
                // `CREATE_CLOSURE`（下标为 push 后的 `ctx.nested.len()`）。
                let tla_modules = graph.gather_tla(&data.path);
                // deferred 模块自身即 TLA（在 gather_tla 首项）时，提升副本闭包即其求值
                // 入口：deferred 对象复用同一闭包，触发求值与提升求值共享 per-module 状态，
                // 不再各持一份副本（双求值）。
                let mut defer_self_fn: Option<u32> = None;
                for tla_path in tla_modules {
                    if !hoisted_tla.insert(tla_path.clone()) {
                        continue;
                    }
                    let Some(tla_ir) = graph.ir(&tla_path) else {
                        continue;
                    };
                    ctx.nested.push(tla_ir);
                    let tla_fn_reg = ctx.alloc_reg();
                    ctx.inst(Inst::create_closure(Operand::Reg(tla_fn_reg), ctx.nested.len() as u16));
                    let tla_path_reg = self.load_string_const(&tla_path, ctx);
                    let tla_promise = self.emit_module_call(ctx, "__moduleEval", &[tla_fn_reg, tla_path_reg])?;
                    hoisted_tla_promises.push(tla_promise);
                    if tla_path == data.path {
                        defer_self_fn = Some(tla_fn_reg);
                    }
                }
                if !phase.eager {
                    // defer-only：deferred 模块本身不求值，发 deferred 对象。
                    // path 槽供求值触发点查 per-module 状态（防提升求值后的双求值）。
                    if data.is_self {
                        // 哨兵：模块函数在导入方 prelude 期不可得。
                        let undef = self.emit_undefined(ctx);
                        let path_reg = self.load_string_const(&data.path, ctx);
                        let defer_ns = self.emit_module_call(ctx, "__moduleDeferObject", &[undef, undef, path_reg])?;
                        ctx.module_dep_ns_regs.insert(spec.clone(), defer_ns);
                        ctx.module_defer_ns_regs.insert(spec.clone(), defer_ns);
                        ctx.module_dep_paths.insert(spec.clone(), data.path.clone());
                    } else {
                        // deferred 模块自身 TLA 时复用提升副本闭包，否则用阶段一编译的闭包。
                        let fn_reg = defer_self_fn.or(data.fn_reg).expect("非祖先 defer-only 依赖必有闭包寄存器");
                        let undef = self.emit_undefined(ctx);
                        let path_reg = self.load_string_const(&data.path, ctx);
                        let defer_ns = self.emit_module_call(ctx, "__moduleDeferObject", &[fn_reg, undef, path_reg])?;
                        ctx.module_dep_ns_regs.insert(spec.clone(), defer_ns);
                        ctx.module_defer_ns_regs.insert(spec.clone(), defer_ns);
                        ctx.module_dep_paths.insert(spec.clone(), data.path.clone());
                        self.emit_defer_pre_register(ctx, defer_ns, &data.own_names, &data.var_scoped)?;
                    }
                }
                // mixed defer 语句：模块本体在其 eager 语句位求值、deferred 对象亦在
                // eager 语句位发（承载已求值态），此处仅提升 TLA 传递依赖。
            } else {
                // eager 语句：求值模块本体（去重，mixed 依赖仅在其 eager 语句位求值一次）。
                if !evaluated_specs.contains(spec) {
                    let (dep_ns_reg, fn_reg) = if let Some(cyc) = data.cycle_path.clone() {
                        // 环回祖先：取祖先进行中的命名空间（`__moduleBegin` 已登记）。
                        let cyc_reg = self.load_string_const(&cyc, ctx);
                        (self.emit_module_call(ctx, "__moduleNsByPath", &[cyc_reg])?, None)
                    } else if data.is_self {
                        // 自导入：读自身命名空间（依赖即本模块，勿递归）。
                        (ns_reg, None)
                    } else {
                        let fn_reg = data.fn_reg.expect("非自导入 eager 依赖必有闭包寄存器");
                        let path_reg = self.load_string_const(&data.path, ctx);
                        let real_ns = self.emit_module_call(ctx, "__moduleEval", &[fn_reg, path_reg])?;
                        // 异步依赖：`__moduleEval` 返回 capability promise（非命名空间），
                        // 登记进聚合 gate；命名空间在 gate 后从 promise 结算值提取。
                        if data.eval_async {
                            async_dep_promises.push((spec.clone(), real_ns));
                            // 环叶导入方等环根完成（规范 11.c.iv.1）：依赖在环中且环根
                            // 非自身时，提升环根的进行中 promise 入聚合 gate，使本模块体
                            // 排在环根结算之后。环根已提升者不重发。
                            if let Some(root) = graph.cycle_root(&data.path) {
                                if root != data.path && cycle_roots_hoisted.insert(root.clone()) {
                                    if let Some(root_ir) = graph.ir(&root) {
                                        ctx.nested.push(root_ir);
                                        let root_fn_reg = ctx.alloc_reg();
                                        ctx.inst(Inst::create_closure(
                                            Operand::Reg(root_fn_reg),
                                            ctx.nested.len() as u16,
                                        ));
                                        let root_path_reg = self.load_string_const(&root, ctx);
                                        let root_promise =
                                            self.emit_module_call(ctx, "__moduleEval", &[root_fn_reg, root_path_reg])?;
                                        hoisted_tla_promises.push(root_promise);
                                    }
                                }
                            }
                        }
                        (real_ns, Some(fn_reg))
                    };
                    ctx.module_dep_ns_regs.insert(spec.clone(), dep_ns_reg);
                    ctx.module_dep_paths.insert(spec.clone(), data.path.clone());
                    if data.cycle_path.is_some() {
                        ctx.module_cycle_dep_specs.insert(spec.clone());
                    }
                    if data.is_self {
                        // 自导入：绑定走别名语义（源导出在 body 执行中才就绪），
                        // 不能像普通依赖那样链接期快照。
                        ctx.module_self_import_specs.insert(spec.clone());
                    }
                    evaluated_specs.insert(spec.clone());
                    if data.is_defer {
                        // mixed 依赖：模块已急切求值，deferred 对象承载已求值态
                        // （[[Evaluated]]=true、[[Namespace]]=真实 ns）。
                        let fn_or_sentinel = if data.is_self {
                            // 自导入 mixed：模块函数在导入方 prelude 期不可得，发哨兵形态。
                            self.emit_undefined(ctx)
                        } else {
                            fn_reg.expect("非自导入 eager 依赖必有闭包寄存器")
                        };
                        let path_reg = self.load_string_const(&data.path, ctx);
                        let defer_ns =
                            self.emit_module_call(ctx, "__moduleDeferObject", &[fn_or_sentinel, dep_ns_reg, path_reg])?;
                        ctx.module_defer_ns_regs.insert(spec.clone(), defer_ns);
                        self.emit_defer_pre_register(ctx, defer_ns, &data.own_names, &data.var_scoped)?;
                    }
                }
            }
        }

        // 登记本模块图节点：依赖路径集按源序（defer_order）、has_tla 为自身顶层
        // `await` 标志。
        let dep_paths_in_source_order: Vec<String> = defer_order
            .iter()
            .filter_map(|s| dep_data.get(s).map(|d| d.path.clone()))
            .collect();
        let parent_of_module = path_stack.len().checked_sub(2).map(|i| path_stack[i].clone());
        graph.record_module(module_path, dep_paths_in_source_order, own_tla, parent_of_module);

        // 本模块异步求值标志：自身含顶层 `await`，或任一 eager 依赖按异步求值
        // （传递异步经 `dep_eval_async` 递归回传），或存在提升的 TLA 传递依赖
        // （其 promise 须由聚合 gate 等待）。模块体按合成异步函数编译
        // （`assemble_ir` 据此回写 IR 的 `is_async`）。非 TLA 模块恒 false，零 diff。
        ctx.is_async = own_tla || !async_dep_promises.is_empty() || !hoisted_tla_promises.is_empty();

        // —— 聚合 gate：异步依赖与提升 TLA 模块的 `__moduleEval` 返回 capability
        // promise（非命名空间），其命名空间在 gate 后从结算值提取（仅直接依赖）。
        // 单 AWAIT 挂起模块体直至全部 promise 结算（由 drain 微任务释放），
        // 非 TLA 模块此集为空、零 IR 变化。——
        let all_promises: Vec<u32> = async_dep_promises
            .iter()
            .map(|(_, r)| *r)
            .chain(hoisted_tla_promises.iter().copied())
            .collect();
        if !all_promises.is_empty() {
            let gate_reg = self.emit_module_call(ctx, "__moduleWaitAll", &all_promises)?;
            ctx.inst(Inst::await_expr(Operand::Reg(gate_reg)));
            // promise settle 后恢复值（结算值数组）经 reg 0 交付（与 YIELD/CALL 同协议）。
            let settled_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(settled_reg), Operand::None, Operand::None));
            // 逐直接依赖从结算数组提取命名空间，覆盖链接寄存器（原为 promise）；
            // 提升 TLA 模块非直接依赖，不提取（其命名空间由 per-module 状态承载）。
            for (i, (spec, _)) in async_dep_promises.iter().enumerate() {
                let idx_reg = self.load_string_const(&i.to_string(), ctx);
                let ns_reg = ctx.alloc_reg();
                ctx.inst(Inst::new(
                    OpCode::GET_PROP_DYNAMIC,
                    Operand::Reg(settled_reg),
                    Operand::Reg(idx_reg),
                    Operand::Reg(ns_reg),
                ));
                ctx.module_dep_ns_regs.insert(spec.clone(), ns_reg);
            }
        }

        // —— 导入绑定初始化（普通依赖为链接期快照；命名空间绑定直接引用 ns 对象；
        // defer 命名空间绑定引用 deferred 对象；自导入绑定解析为本模块源绑定的活别名）——
        // 无命名 `export * from 'x'` 会把依赖的全部导出转发给自身；自导入名可能来自
        // star 再导出，编译期无法静态判定该名是否存在于自身导出，故链接校验放宽。
        let has_unnamed_star = body
            .iter()
            .any(|s| matches!(s, Statement::ExportAllDeclaration(e) if e.exported.is_none()));
        // 导出名 → 本模块源绑定名：self-import 的局部名别名到该源绑定。star 转发的
        // 自导入名不在表内（退化为下方非别名占位路径）。
        let export_name_map = module_export_name_map(body, &ctx.module_self_import_specs);
        // 可重赋导出标志：入口模块同样参与判定（动态 import 把模块编译为根，
        // 其命名空间被外部当依赖观测，需 live 写穿与预注册；纯导出入口的
        // 预注册与写穿对依赖语义无副作用）。循环模块恒 live：环回绑定须活读
        // 保 TDZ，外部依赖方读环模块命名空间也须活值。
        ctx.module_live_dep = module_has_reassignable_export(body, &export_name_map) || has_cycle;
        // live 命名空间门控：仅自导入 `import * as ns from './self'` 的模块需要预注册
        // 真实导出槽，其余模块（含普通外部命名空间导入）编译产物逐字节不变。
        let mut has_self_ns_import = false;
        for stmt in body {
            if let Statement::ImportDeclaration(imp) = stmt {
                let dep_spec = imp.source.value.to_string();
                let dep_ns_reg = *ctx.module_dep_ns_regs.get(&dep_spec).ok_or_else(|| CompileError::Unsupported {
                    detail: format!("module dependency missing: {dep_spec}"),
                })?;
                let is_self = ctx.module_self_import_specs.contains(&dep_spec);
                // 再导出重分类依据：非自导入局部名 → (依赖路径, 导入名)。
                let dep_path = ctx.module_dep_paths.get(&dep_spec).cloned().unwrap_or_default();
                // 环回依赖：编译栈上的非自身祖先，命名空间经 `__moduleNsByPath` 取得。
                let is_cycle_dep = dep_path != module_path && path_stack.contains(&dep_path);
                if let Some(specifiers) = &imp.specifiers {
                    for sp in specifiers {
                        match sp {
                            ImportDeclarationSpecifier::ImportSpecifier(s) => {
                                let imported = module_export_name_str(&s.imported);
                                // source 相位命名导入：活读与环回按 `~source~` 哨兵登记
                                // （与提前铺垫同款）；环回预注册与链接快照仍用导出名，
                                // 非 live 模块保持导出名，产物逐字节一致。
                                let source_phase = imp.phase == Some(ImportPhase::Source);
                                let live_imported = if source_phase && (ctx.module_live_ns_active || is_cycle_dep) {
                                    MODULE_SOURCE_BINDING.to_string()
                                } else {
                                    imported.clone()
                                };
                                if is_cycle_dep {
                                    // 环回绑定：先按祖先声明表预注册该导出（幂等；祖先
                                    // 可以不是环模块，其预注册晚于依赖求值），再链接期
                                    // 快照祖先命名空间条目 + 登记活读。
                                    ctx.module_import_origins
                                        .insert(s.local.name.to_string(), (dep_path.clone(), live_imported.clone()));
                                    let pp_reg = self.load_string_const(&dep_path, ctx);
                                    let pn_reg = self.load_string_const(&imported, ctx);
                                    self.emit_module_call(ctx, "__modulePreregPath", &[pp_reg, pn_reg])?;
                                    let name_reg = self.load_string_const(&imported, ctx);
                                    let lpg_path_reg = self.load_string_const(&dep_path, ctx);
                                    let val_reg = self.emit_module_call(
                                        ctx,
                                        "__moduleLinkGet",
                                        &[dep_ns_reg, name_reg, lpg_path_reg],
                                    )?;
                                    self.emit_bind_target(
                                        s.local.name.as_str(),
                                        val_reg,
                                        VariableDeclarationKind::Const,
                                        false,
                                        ctx,
                                    )?;
                                    // 祖先导出可能未初始化（lexical TDZ）：顶层读点
                                    // 走 `__moduleGet` 活读，未初始化抛 ReferenceError。
                                    ctx.module_live_imports
                                        .insert(s.local.name.to_string(), (dep_ns_reg, live_imported.clone()));
                                    ctx.module_live_import_paths.insert(s.local.name.to_string(), dep_path.clone());
                                    ctx.module_cycle_live_names.insert(s.local.name.to_string());
                                    continue;
                                }
                                if !is_self {
                                    ctx.module_import_origins
                                        .insert(s.local.name.to_string(), (dep_path.clone(), live_imported.clone()));
                                }
                                let alias_source = is_self.then(|| export_name_map.get(&imported)).flatten();
                                if is_self && !own_export_names.contains(&imported) && !has_unnamed_star {
                                    return Err(CompileError::Unsupported {
                                        detail: format!("requested module export is not exported: {imported}"),
                                    });
                                }
                                if let Some(source) = alias_source {
                                    // 导出名可静态解析到本模块源绑定：局部名注册为
                                    // 源绑定的活别名（源不存在时回退占位路径）。
                                    if ctx.add_alias(s.local.name.as_str(), source).is_ok() {
                                        ctx.module_alias_pairs.push((s.local.name.to_string(), source.to_string()));
                                        continue;
                                    }
                                }
                                if is_self {
                                    let alias_reg = self.emit_self_alias_placeholder(s.local.name.as_str(), ctx)?;
                                    ctx.module_self_aliases.entry(imported).or_default().push(alias_reg);
                                } else {
                                    let name_reg = self.load_string_const(&imported, ctx);
                                    let lpg_path_reg = self.load_string_const(&dep_path, ctx);
                                    let val_reg = self.emit_module_call(
                                        ctx,
                                        "__moduleLinkGet",
                                        &[dep_ns_reg, name_reg, lpg_path_reg],
                                    )?;
                                    self.emit_bind_target(
                                        s.local.name.as_str(),
                                        val_reg,
                                        VariableDeclarationKind::Const,
                                        false,
                                        ctx,
                                    )?;
                                    // 依赖含可重赋导出：登记活读映射，顶层读点改走
                                    // `__moduleGet`，快照绑定仅服务嵌套闭包读。
                                    if ctx.module_dep_reassignable.get(&dep_spec).copied().unwrap_or(false)
                                        || ctx.module_dep_has_reexport.get(dep_spec.as_str()).copied().unwrap_or(false)
                                    {
                                        ctx.module_live_imports
                                            .insert(s.local.name.to_string(), (dep_ns_reg, live_imported.clone()));
                                        ctx.module_live_import_paths.insert(s.local.name.to_string(), dep_path.clone());
                                        // 再导出链绑定：嵌套闭包读继承活读（链上 TDZ）。
                                        if ctx.module_dep_has_reexport.get(dep_spec.as_str()).copied().unwrap_or(false)
                                        {
                                            ctx.module_reexport_live_names.insert(s.local.name.to_string());
                                        }
                                    }
                                }
                            }
                            ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                                if imp.phase == Some(ImportPhase::Source) {
                                    // source-phase 导入：局部名绑定目标模块的 ModuleSource
                                    // 对象（宿主提供的 %AbstractModuleSource% 实例），
                                    // 非默认导出。再导出链的来源身份按 `~source~` 哨兵
                                    // 登记，使同名异源经 star 转发时身份可比。
                                    ctx.module_import_origins.insert(
                                        s.local.name.to_string(),
                                        (dep_path.clone(), MODULE_SOURCE_BINDING.to_string()),
                                    );
                                    let val_reg = self.emit_module_call(ctx, "__moduleSourceObject", &[])?;
                                    self.emit_bind_target(
                                        s.local.name.as_str(),
                                        val_reg,
                                        VariableDeclarationKind::Const,
                                        false,
                                        ctx,
                                    )?;
                                    continue;
                                }
                                if is_cycle_dep {
                                    // 环回默认绑定：预注册 + 链接期快照 + 活读登记同命名导入。
                                    ctx.module_import_origins.insert(
                                        s.local.name.to_string(),
                                        (dep_path.clone(), DEFAULT_EXPORT_NAME.to_string()),
                                    );
                                    let pp_reg = self.load_string_const(&dep_path, ctx);
                                    let pn_reg = self.load_string_const(DEFAULT_EXPORT_NAME, ctx);
                                    self.emit_module_call(ctx, "__modulePreregPath", &[pp_reg, pn_reg])?;
                                    let name_reg = self.load_string_const(DEFAULT_EXPORT_NAME, ctx);
                                    let lpg_path_reg = self.load_string_const(&dep_path, ctx);
                                    let val_reg = self.emit_module_call(
                                        ctx,
                                        "__moduleLinkGet",
                                        &[dep_ns_reg, name_reg, lpg_path_reg],
                                    )?;
                                    self.emit_bind_target(
                                        s.local.name.as_str(),
                                        val_reg,
                                        VariableDeclarationKind::Const,
                                        false,
                                        ctx,
                                    )?;
                                    ctx.module_live_imports.insert(
                                        s.local.name.to_string(),
                                        (dep_ns_reg, DEFAULT_EXPORT_NAME.to_string()),
                                    );
                                    ctx.module_live_import_paths.insert(s.local.name.to_string(), dep_path.clone());
                                    ctx.module_cycle_live_names.insert(s.local.name.to_string());
                                    continue;
                                }
                                if !is_self {
                                    ctx.module_import_origins.insert(
                                        s.local.name.to_string(),
                                        (dep_path.clone(), DEFAULT_EXPORT_NAME.to_string()),
                                    );
                                }
                                let alias_source =
                                    is_self.then(|| export_name_map.get(DEFAULT_EXPORT_NAME)).flatten().cloned();
                                if is_self && !own_export_names.contains(DEFAULT_EXPORT_NAME) {
                                    return Err(CompileError::Unsupported {
                                        detail: "requested module export is not exported: default".into(),
                                    });
                                }
                                if let Some(source) = alias_source {
                                    // 匿名 default 函数/类与 default 表达式无本地声明名，
                                    // 源绑定须惰性建：只在此处存在 self-import default 时
                                    // 建立，保证无 self-import 的模块零 IR 变化。
                                    if source == SYNTHETIC_DEFAULT_BINDING
                                        && ctx.scopes.symbols.lookup_any(&source).is_none()
                                    {
                                        let reg = ctx.alloc_reg();
                                        ctx.declare_predeclared(&source, reg, VariableDeclarationKind::Let)?;
                                        // 表达式形态 TDZ 保持；函数声明形态由提升臂在求值
                                        // 前初始化，此处不做初始化。
                                    }
                                    if ctx.add_alias(s.local.name.as_str(), &source).is_ok() {
                                        ctx.module_alias_pairs.push((s.local.name.to_string(), source.clone()));
                                        continue;
                                    }
                                }
                                if is_self {
                                    let alias_reg = self.emit_self_alias_placeholder(s.local.name.as_str(), ctx)?;
                                    ctx.module_self_aliases
                                        .entry(DEFAULT_EXPORT_NAME.to_string())
                                        .or_default()
                                        .push(alias_reg);
                                } else {
                                    let name_reg = self.load_string_const(DEFAULT_EXPORT_NAME, ctx);
                                    let lpg_path_reg = self.load_string_const(&dep_path, ctx);
                                    let val_reg = self.emit_module_call(
                                        ctx,
                                        "__moduleLinkGet",
                                        &[dep_ns_reg, name_reg, lpg_path_reg],
                                    )?;
                                    self.emit_bind_target(
                                        s.local.name.as_str(),
                                        val_reg,
                                        VariableDeclarationKind::Const,
                                        false,
                                        ctx,
                                    )?;
                                    // 默认导入同命名导入：可重赋依赖的 default 导出活读。
                                    if ctx.module_dep_reassignable.get(&dep_spec).copied().unwrap_or(false)
                                        || ctx.module_dep_has_reexport.get(dep_spec.as_str()).copied().unwrap_or(false)
                                    {
                                        ctx.module_live_imports.insert(
                                            s.local.name.to_string(),
                                            (dep_ns_reg, DEFAULT_EXPORT_NAME.to_string()),
                                        );
                                        ctx.module_live_import_paths.insert(s.local.name.to_string(), dep_path.clone());
                                        if ctx.module_dep_has_reexport.get(dep_spec.as_str()).copied().unwrap_or(false)
                                        {
                                            ctx.module_reexport_live_names.insert(s.local.name.to_string());
                                        }
                                    }
                                }
                            }
                            ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                                let is_defer = imp.phase == Some(ImportPhase::Defer);
                                // 命名空间绑定引用 ns 对象本身：自导入时同一对象，
                                // body 执行后导出自然可见；defer 绑定 deferred 对象。
                                // defer 自导入不得激活 live ns（不置 has_self_ns_import）。
                                if is_self && !is_defer {
                                    has_self_ns_import = true;
                                } else if !is_self {
                                    ctx.module_import_origins.insert(
                                        s.local.name.to_string(),
                                        (dep_path.clone(), MODULE_NAMESPACE_BINDING.to_string()),
                                    );
                                }
                                let bind_reg = if is_defer {
                                    *ctx.module_defer_ns_regs.get(&dep_spec).ok_or_else(|| {
                                        CompileError::Unsupported {
                                            detail: format!("module dependency missing: {dep_spec}"),
                                        }
                                    })?
                                } else {
                                    dep_ns_reg
                                };
                                self.emit_bind_target(
                                    s.local.name.as_str(),
                                    bind_reg,
                                    VariableDeclarationKind::Const,
                                    false,
                                    ctx,
                                )?;
                            }
                        }
                    }
                }
            }
        }

        // live 命名空间激活：自导入 ns（本模块自身观测 ns）或本模块含可重赋导出
        // （外部导入方需活读）。非 live 模块写穿与预注册均不发射，IR 逐字节不变。
        let live_active = has_self_ns_import || ctx.module_live_dep;
        ctx.module_live_ns_active = live_active;

        // —— 写穿反演：源绑定槽寄存器 → 导出名集合。仅 live 模块填充：
        // 非 live 模块不激活写穿，编译产物逐字节零 IR 变化。以槽位为键使块级/catch
        // 同名遮蔽解析到内层槽时不命中；按名排序保证多导出名映射到同一源绑定的
        // 发射顺序确定。live_active_early 已在依赖求值前构建（提前铺垫臂），此处
        // 仅对提前臂未覆盖的模块补建，避免重复 push。——
        if live_active && !live_active_early {
            let mut pairs: Vec<(&String, &String)> =
                export_name_map.iter().map(|(exported, source)| (source, exported)).collect();
            pairs.sort();
            for (source, exported) in pairs {
                let Some(reg) = ctx.scopes.symbols.lookup_any(source) else {
                    continue;
                };
                ctx.module_local_export_regs.entry(reg).or_default().push(exported.clone());
            }
        }

        // —— live 命名空间预注册：早于 hoisted 函数声明的 __moduleSet 与 body 求值，
        // 按名序预注册全部本地导出名，使自导入 ns 在读点先观察到未初始化状态。
        // var/函数类导出（VarScopedDeclarations）在实例化期即初始化为 undefined，
        // lexical/class 保持未初始化（TDZ）。循环模块已在依赖求值前预注册，此处跳过；
        // 提前铺垫臂（live_active_early）已预注册的模块亦跳过。——
        if live_active && !has_cycle && !live_active_early {
            let mut export_names: Vec<String> = own_export_names.into_iter().collect();
            export_names.sort();
            for name in export_names {
                let name_reg = self.load_string_const(&name, ctx);
                let var_like_reg = self.load_bool_const(var_scoped_export_names.contains(&name), ctx);
                self.emit_module_call(ctx, "__modulePreRegister", &[ns_reg, name_reg, var_like_reg])?;
            }
        }

        // —— 别名捕获后处理：源绑定被嵌套函数捕获时，别名必须落到同一 cell，
        // 否则两处各持一份值。无捕获时别名读经源寄存器天然活。此后源被捕获的
        // var 名在模块入口统一 MAKE_CELL(undefined)，与脚本顶层实例化同语义。
        // 提前铺垫臂（live_active_early）已在依赖求值前处理捕获 cell，此处仅对
        // 未提前处理的模块执行。——
        if !has_cycle && !live_active_early {
            self.reconcile_alias_captures(ctx);
            {
                let mut var_names: Vec<String> = scope_names
                    .var_binding_names
                    .iter()
                    .filter(|n| !ctx.param_names.contains(n.as_str()))
                    .filter(|n| ctx.bindings.captured_bindings.contains_key(n.as_str()))
                    .cloned()
                    .collect();
                var_names.sort();
                if !var_names.is_empty() {
                    let undef_reg = self.emit_undefined(ctx);
                    for name in var_names {
                        if let Some(&cell_idx) = ctx.bindings.captured_bindings.get(&name) {
                            ctx.inst(Inst::new(
                                OpCode::MAKE_CELL,
                                Operand::Reg(undef_reg),
                                Operand::Imm(cell_idx as u16),
                                Operand::None,
                            ));
                        }
                    }
                }
                // 被捕获模块词法（let/const/class）入口 TDZ 占位 cell：模块词法导出
                // 既有预注册保持未初始化 TDZ（命名空间对象面，按导出名），入口 cell
                // 只覆盖被嵌套函数捕获的名（按捕获名），两面名集独立。声明语句的
                // MAKE_CELL 按占位更新语义原位翻转；直接子级 only，块级名不提升。
                let mut lex_names: Vec<String> = scope_names
                    .direct_lexical_names
                    .iter()
                    .filter(|n| !ctx.param_names.contains(n.as_str()))
                    .filter(|n| ctx.bindings.captured_bindings.contains_key(n.as_str()))
                    .cloned()
                    .collect();
                lex_names.sort();
                if !lex_names.is_empty() {
                    let undef_reg = self.emit_undefined(ctx);
                    for name in lex_names {
                        if let Some(&cell_idx) = ctx.bindings.captured_bindings.get(&name) {
                            // 未初始化标志折入 16 位立即数高字节（0x0100），dispatch 侧
                            // 按字节拆回两字段。
                            ctx.inst(Inst::new(
                                OpCode::MAKE_CELL,
                                Operand::Reg(undef_reg),
                                Operand::Imm(cell_idx as u16 | 0x0100),
                                Operand::None,
                            ));
                        }
                    }
                }
            }
        }

        // —— re-export（export { x } from 'mod'）链接检查：实例化期解析，须先于
        // body 求值。$DONOTEVALUATE 是 test262 测试框架的断言工具，断言链接错误先于
        // body 求值抛出，故链接检查必须先于 body 发射。——
        for stmt in body {
            if let Statement::ExportNamedDeclaration(exp) = stmt {
                if exp.declaration.is_some() {
                    continue;
                }
                if let Some(src) = &exp.source {
                    let dep_spec = src.value.to_string();
                    let dep_path_chk = ctx.module_dep_paths.get(&dep_spec).cloned().unwrap_or_default();
                    let is_cycle_dep = dep_path_chk != module_path && path_stack.contains(&dep_path_chk);
                    if is_cycle_dep {
                        // 环回再导出：声明表链解析，环回、歧义或无命中即 SyntaxError。
                        for spec in &exp.specifiers {
                            let local_name = module_export_name_str(&spec.local);
                            let path_reg = self.load_string_const(&dep_path_chk, ctx);
                            let name_reg = self.load_string_const(&local_name, ctx);
                            self.emit_module_call(ctx, "__moduleResolveExport", &[path_reg, name_reg])?;
                        }
                        continue;
                    }
                    if ctx.module_self_import_specs.contains(&dep_spec) {
                        continue; // 自身导出未就绪，body 执行中再解析
                    }
                    if let Some(&dep_ns_reg) = ctx.module_dep_ns_regs.get(&dep_spec) {
                        for spec in &exp.specifiers {
                            let local_name = module_export_name_str(&spec.local);
                            let name_reg = self.load_string_const(&local_name, ctx);
                            let lpg_path_reg = self.load_string_const(&dep_path_chk, ctx);
                            self.emit_module_call(ctx, "__moduleLinkGet", &[dep_ns_reg, name_reg, lpg_path_reg])?;
                        }
                    }
                }
            }
        }

        // 提升的函数声明提前发射：规范在实例化期初始化函数绑定，环回导入方与
        // 依赖求值期闭包可在本体求值前调用。提前铺垫臂（live_active_early）已在
        // 依赖求值前物化；此处仅对未提前处理的非循环模块执行，置于导入绑定初始化、
        // 捕获 cell 占位与别名归并之后、body 其余语句之前。
        if !has_cycle && !live_active_early {
            for stmt in body {
                if is_hoisted_function_decl(stmt) {
                    self.emit_statement(stmt, ctx)?;
                }
            }
        }

        // —— body（函数声明 hoisting 先发，随后其余；import 已由 prelude 处理）——
        // directive 序言是 AST 独立字段（顶格字符串字面量，不在 body）：纯字符串
        // 无副作用，按源序先于 body 发射，与脚本 emit_program 的发射口径一致。
        for dir in &program.directives {
            self.emit_string_literal_expression(&dir.expression, ctx)?;
        }
        // hoisted 函数声明已由 PRE-HOIST 发射，body 不重复（避免第二份闭包与平铺下标错位）。
        for stmt in body {
            if is_hoisted_function_decl(stmt) {
                continue;
            }
            if matches!(stmt, Statement::ImportDeclaration(_)) {
                continue;
            }
            self.emit_statement(stmt, ctx)?;
        }

        // —— 自别名收尾刷新：star 复制等跨模块注册路径后占位槽可能仍为旧值，
        // 封冻命名空间前统一从命名空间非抛出回读兜底。 ——
        self.emit_self_alias_refresh(ctx, ns_reg)?;

        // —— 收尾：封冻命名空间并返回（顶层 RETURN 亦终止 run）——
        self.emit_module_call(ctx, "__moduleSeal", &[ns_reg])?;
        // —— 记录协议收尾：封冻后写 Evaluated 记录（导出名快照取条目表）。
        // 顶层 body 中途抛异常时本调用不执行，记录停在 Linking（Error 状态留给
        // 后续状态机处理）。——
        if MODULE_RECORD_PROTOCOL {
            if let Some(path_reg) = ctx.module_path_reg {
                self.emit_module_call(ctx, "__moduleEnd", &[path_reg, ns_reg])?;
            }
        }
        if top_level {
            // 顶层模块求值完成值为空记录（对外表现 undefined）；依赖模块求值必须返回
            // 命名空间对象（`__moduleEval` 以依赖返回值作命名空间）——两条路径的返回
            // 值契约不同，顶层路径不得复用依赖路径的返回值。
            let undef_idx = ctx.add_constant(Constant::Undefined);
            let r = ctx.alloc_reg();
            ctx.inst(Inst::load_const(Operand::Reg(r), undef_idx));
            ctx.inst(Inst::ret(Operand::Reg(r), 0, 0, 0));
        } else {
            ctx.inst(Inst::ret(Operand::Reg(ns_reg), 0, 0, 0));
        }
        Ok(())
    }

    /// 编译 JS 依赖模块（递归），回传 IR、「是否含可重赋导出」标志、
    /// 自身静态导出名集、var 作用域导出名集与「是否异步求值」标志。
    ///
    /// # 边界与前提
    /// - 可重赋标志取自依赖 ctx 的 `module_live_dep`；入口模块不参与，依赖模块恒按
    ///   `!top_level` 判定，故 const-only 依赖回传 false。
    /// - 导出名集在函数内对解析产物就地计算，供导入方 defer 预注册消费。
    /// - 异步求值标志取自依赖 ctx 的 `is_async`（依赖自身含顶层 `await` 或含异步
    ///   传递依赖时为真），供导入方判定是否需 prelude 聚合 gate。
    ///
    /// # 注意事项
    /// - 导入方据标志决定是否登记活读映射与聚合 gate；标志不改变本模块 IR。
    #[allow(clippy::type_complexity)]
    fn compile_js_dep(
        &self, resolved: &ResolvedModule, loader: &mut dyn ModuleSourceLoader, path_stack: &mut Vec<String>,
        graph: &mut ModuleDepGraph,
    ) -> Result<
        (
            IRFunction,
            bool,
            HashSet<String>,
            HashSet<String>,
            bool,
            Vec<(String, String, String, String)>,
        ),
        CompileError,
    > {
        // 线程本地分配器：依赖模块递归解析共享同一分配器，
        // 重入深度守卫防止嵌套 reset 销毁外层 AST。
        oxide_parser::with_parse_allocator(|alloc| {
            let program =
                oxide_parser::parse_module(alloc, &resolved.source).map_err(|errs| CompileError::Unsupported {
                    detail: format!(
                        "module parse error: {}",
                        errs.first().map(|e| e.message.as_str()).unwrap_or("parse failed")
                    ),
                })?;
            let mut ctx = CompileCtx::new();
            ctx.is_global_scope = false;
            // 依赖模块经 parse_module 解析，顶层恒严格模式。
            ctx.is_strict = true;
            self.emit_module_into_ctx(&program, &resolved.path, loader, path_stack, &mut ctx, false, graph)?;
            let reassignable = ctx.module_live_dep;
            let eval_async = ctx.is_async;
            let own_export_names = module_own_export_names(&program.body);
            let var_scoped = module_var_scoped_export_names(&program.body);
            let ir = ctx.assemble_ir(ParamLayout { base: 0, count: 0 }, None);
            // TLA 模块：缓存完整 IR 供导入方提升求值（入口侧 `ctx.nested` 无直接
            // 引用，须按 path 键取副本）。非 TLA 模块不缓存，零额外开销。
            if module_has_top_level_await(&program.body) {
                graph.set_ir(&resolved.path, ir.clone());
            }
            Ok((
                ir,
                reassignable,
                own_export_names,
                var_scoped,
                eval_async,
                ctx.module_declared_triples.clone(),
            ))
        })
    }

    /// 发 defer 预注册：对 deferred namespace 对象逐名 `__modulePreRegister`，
    /// 名字按字典序排序保证发射序确定。var 作用域导出名（var/function）
    /// 预注册为已初始化（undefined），lexical/class 保持未初始化（TDZ）。
    fn emit_defer_pre_register(
        &self, ctx: &mut CompileCtx, defer_ns_reg: u32, export_names: &HashSet<String>, var_scoped: &HashSet<String>,
    ) -> Result<(), CompileError> {
        let mut names: Vec<&String> = export_names.iter().collect();
        names.sort();
        for name in names {
            let name_reg = self.load_string_const(name, ctx);
            let var_like_reg = self.load_bool_const(var_scoped.contains(name), ctx);
            self.emit_module_call(ctx, "__modulePreRegister", &[defer_ns_reg, name_reg, var_like_reg])?;
        }
        Ok(())
    }

    /// 编译数据模块（json/text/bytes）：body 仅为 __moduleData 调用 + RETURN。
    fn compile_data_dep(&self, kind: &str, content: &str) -> Result<IRFunction, CompileError> {
        let mut ctx = CompileCtx::new();
        let kind_reg = self.load_string_const(kind, &mut ctx);
        let content_reg = self.load_string_const(content, &mut ctx);
        let val_reg = self.emit_module_call(&mut ctx, "__moduleData", &[kind_reg, content_reg])?;
        ctx.inst(Inst::ret(Operand::Reg(val_reg), 0, 0, 0));
        Ok(ctx.assemble_ir(ParamLayout { base: 0, count: 0 }, None))
    }

    /// 内部辅助调用：CALL_NATIVE 到全局 native（__module*），返回结果寄存器。
    pub(crate) fn emit_module_call(
        &self, ctx: &mut CompileCtx, name: &str, arg_regs: &[u32],
    ) -> Result<u32, CompileError> {
        let callee_reg = ctx.lookup_or_builtin(name)?;
        let this_reg = ctx.alloc_reg();
        let undef_idx = ctx.add_constant(Constant::Undefined);
        ctx.inst(Inst::load_const(Operand::Reg(this_reg), undef_idx));
        // CALL_NATIVE 按 regs[first_arg + i] 连续读参数：把非连续虚拟寄存器（vreg，经寄存器
        // 分配后映射为物理号）打包为连续寄存器块。
        let mut packed = arg_regs.to_vec();
        let first_arg_reg = if packed.is_empty() { this_reg } else { pack_arg_regs(&mut packed, ctx) };
        ctx.inst(Inst::call_native(
            Operand::Reg(callee_reg),
            Operand::Reg(this_reg),
            Operand::Reg(first_arg_reg),
            packed.len() as u8,
        ));
        let result_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(result_reg), Operand::None, Operand::None));
        Ok(result_reg)
    }

    pub(crate) fn load_string_const(&self, s: &str, ctx: &mut CompileCtx) -> u32 {
        let idx = ctx.add_constant(Constant::String(s.to_string()));
        let reg = ctx.alloc_reg();
        ctx.inst(Inst::load_const(Operand::Reg(reg), idx));
        reg
    }

    fn load_bool_const(&self, b: bool, ctx: &mut CompileCtx) -> u32 {
        let idx = ctx.add_constant(Constant::Boolean(b));
        let reg = ctx.alloc_reg();
        ctx.inst(Inst::load_const(Operand::Reg(reg), idx));
        reg
    }

    /// 自导入别名回写：导出名若被本模块 self-import 绑定别名引用，
    /// export 语句执行时同步把值写回本地绑定槽。同名多槽（default 双绑定）
    /// 逐槽并列回写。
    fn emit_self_alias_write(&self, ctx: &mut CompileCtx, export_name: &str, value_reg: u32) {
        let regs = ctx.module_self_aliases.get(export_name).cloned().unwrap_or_default();
        for &alias_reg in &regs {
            ctx.inst(Inst::new(
                OpCode::STORE_VAR,
                Operand::Reg(alias_reg),
                Operand::Reg(value_reg),
                Operand::None,
            ));
        }
    }

    /// 自导入别名统一刷新：对每个登记的自导入占位名，从命名空间非抛出读回写
    /// 占位槽（命名空间无该名时保留占位值，不抛错）。star 转发的自导入名在
    /// 导出语句处静态不可知，故每次 star 复制后与 body 收尾各刷新一次；
    /// 名集按字典序排序后发射，保证发射序确定性。
    fn emit_self_alias_refresh(&self, ctx: &mut CompileCtx, ns_reg: u32) -> Result<(), CompileError> {
        if ctx.module_self_aliases.is_empty() {
            return Ok(());
        }
        let mut names: Vec<String> = ctx.module_self_aliases.keys().cloned().collect();
        names.sort();
        for name in names {
            let regs = ctx.module_self_aliases.get(&name).cloned().unwrap_or_default();
            for &alias_reg in &regs {
                let name_reg = self.load_string_const(&name, ctx);
                let cur_reg = ctx.alloc_reg();
                ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(cur_reg), Operand::Reg(alias_reg), Operand::None));
                let r = self.emit_module_call(ctx, "__moduleAlias", &[ns_reg, name_reg, cur_reg])?;
                ctx.inst(Inst::new(OpCode::STORE_VAR, Operand::Reg(alias_reg), Operand::Reg(r), Operand::None));
            }
        }
        Ok(())
    }

    /// 自导入绑定的非别名占位：源绑定无法静态解析（star 转发的自导入名）时，
    /// prelude 把局部名绑成已初始化的 undefined 常量槽并登记回写，由 export
    /// 语句执行时就地刷新，body 收尾再统一从命名空间回读兜底。
    /// 返回该本地绑定槽寄存器。
    fn emit_self_alias_placeholder(&self, local: &str, ctx: &mut CompileCtx) -> Result<u32, CompileError> {
        let undef_idx = ctx.add_constant(Constant::Undefined);
        let undef_reg = ctx.alloc_reg();
        ctx.inst(Inst::load_const(Operand::Reg(undef_reg), undef_idx));
        self.emit_bind_target(local, undef_reg, VariableDeclarationKind::Const, false, ctx)?;
        ctx.lookup(local)
    }

    fn emit_module_set(&self, ctx: &mut CompileCtx, name: &str, value_reg: u32) -> Result<(), CompileError> {
        // 非模块上下文无命名空间对象，静默返回（防御守卫）。
        let Some(ns_reg) = ctx.module_ns_reg else {
            return Ok(());
        };
        let name_reg = self.load_string_const(name, ctx);
        let fname = if MODULE_RECORD_PROTOCOL { "__moduleRegSet" } else { "__moduleSet" };
        self.emit_module_call(ctx, fname, &[ns_reg, name_reg, value_reg])?;
        Ok(())
    }

    /// 发 `__moduleSetCell`：把导出条目挂到源绑定的共享 cell（cell_idx 常量传参）。
    ///
    /// # 边界与前提
    /// - `cell_idx` 来自 `ctx.bindings.captured_bindings`，在同一模块顶层帧的 `cell_stack`
    ///   内由声明点的 MAKE_CELL 建好；导出注册点晚于声明点，故 cell 必已存在。
    ///
    /// # 副作用
    /// - 依赖运行期 `module_frame_cell(cell_idx)` 取当前字节码帧 cell，改命名空间
    ///   条目状态为共享 cell。
    fn emit_module_set_cell(&self, ctx: &mut CompileCtx, export_name: &str, cell_idx: u8) -> Result<(), CompileError> {
        // 非模块上下文无命名空间对象，静默返回（防御守卫）。
        let Some(ns_reg) = ctx.module_ns_reg else {
            return Ok(());
        };
        let name_reg = self.load_string_const(export_name, ctx);
        let idx = ctx.add_constant(Constant::Int(cell_idx as i32));
        let cell_reg = ctx.alloc_reg();
        ctx.inst(Inst::load_const(Operand::Reg(cell_reg), idx));
        let fname = if MODULE_RECORD_PROTOCOL { "__moduleRegSetCell" } else { "__moduleSetCell" };
        self.emit_module_call(ctx, fname, &[ns_reg, name_reg, cell_reg])?;
        Ok(())
    }

    /// 导出注册：被捕获的源绑定在 live 模块挂共享 cell（闭包写随活读可见），
    /// 其余回退快照/写穿路径（`__moduleRegSet`，开关关时为 `__moduleSet`）。
    ///
    /// # 边界与前提
    /// - 仅 `module_live_ns_active` 模块激活；非 live 模块恒回退本地注册，
    ///   编译产物与引入 Cell 前逐字节一致。
    /// - `source_name` 命中 `module_live_imports`（导入快照）时回退：不得把导入
    ///   本地槽误注册为活条目。
    /// - 源绑定须在 `captured_bindings` 内且当前作用域可解析（`visible_binding_reg`
    ///   有值）——块退出后残留的同名 cell 不可见，此时回退快照注册。
    ///
    /// # 副作用
    /// - 命中时发 `__moduleRegSetCell`（条目状态改 Cell）；否则发 `__moduleRegSet`。
    fn emit_export_registration(
        &self, ctx: &mut CompileCtx, exported_name: &str, source_name: &str, value_reg: u32,
    ) -> Result<(), CompileError> {
        if ctx.module_live_ns_active
            && !ctx.module_live_imports.contains_key(source_name)
            && ctx.visible_binding_reg(source_name).is_some()
        {
            if let Some(&cell_idx) = ctx.bindings.captured_bindings.get(source_name) {
                return self.emit_module_set_cell(ctx, exported_name, cell_idx);
            }
        }
        self.emit_module_set(ctx, exported_name, value_reg)
    }

    /// 发 `__moduleSetReexport`：注册带 `(dep_path, imported)` 来源身份的再导出。
    fn emit_module_set_reexport(
        &self, ctx: &mut CompileCtx, export_name: &str, value_reg: u32, dep_path: &str, imported: &str,
    ) -> Result<(), CompileError> {
        // 非模块上下文无命名空间对象，静默返回（防御守卫）。
        let Some(ns_reg) = ctx.module_ns_reg else {
            return Ok(());
        };
        let name_reg = self.load_string_const(export_name, ctx);
        let path_reg = self.load_string_const(dep_path, ctx);
        let imported_reg = self.load_string_const(imported, ctx);
        let fname = if MODULE_RECORD_PROTOCOL {
            "__moduleRegSetReexport"
        } else {
            "__moduleSetReexport"
        };
        self.emit_module_call(ctx, fname, &[ns_reg, name_reg, value_reg, path_reg, imported_reg])?;
        Ok(())
    }

    /// 顶层对导出源绑定的写入同步到命名空间：按反演表把新值写入每个导出名。
    ///
    /// # 边界与前提
    /// - 仅在模块顶层 live 模块激活：`module_local_export_regs` 只由自导入 ns 模块
    ///   填充，嵌套函数 ctx 不继承该表，行为自然为零。
    /// - `name` 按当前作用域解析到绑定槽，槽不在表内（未声明名、块级/catch 同名
    ///   遮蔽等）时直接返回，不误写同名导出。
    /// - 调用方保证 `value_reg` 是写入后的当前值；const 抛错分支不得调用本函数。
    ///
    /// # 副作用
    /// - 每个命中导出名发射一次本地注册调用（`__moduleRegSet`），更新命名空间条目与真实槽值。
    pub(crate) fn emit_module_write_through(
        &self, name: &str, value_reg: u32, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        if ctx.module_ns_reg.is_none() {
            return Ok(());
        }
        let Some((binding, _)) = ctx.scopes.symbols.lookup_any_binding(name) else {
            return Ok(());
        };
        let Some(export_names) = ctx.module_local_export_regs.get(&binding.reg).cloned() else {
            return Ok(());
        };
        for export_name in export_names {
            self.emit_module_set(ctx, &export_name, value_reg)?;
        }
        Ok(())
    }

    /// 别名捕获后处理：把源/别名对合并到同一 cell。
    ///
    /// # 边界与前提
    /// - `captured_bindings` 是名字级索引；源与别名共用寄存器槽，但捕获分析按
    ///   名字给出各自（或仅一方）的 entry。同一源的多个别名须并入同一 cell：
    ///   声明点的 MAKE_CELL 只按源名发射，未被覆盖的别名 cell 会停留未初始化。
    /// - 权威 cell 优先取源名自身的 entry（源被捕获时声明点的 MAKE_CELL 写它）；
    ///   源未被捕获而别名被捕获时取组内别名已分配的 entry，再把源名补进映射。
    /// - 两者都未被捕获时读路径直接读源寄存器，天然活值，无需处理。
    ///
    /// # 副作用
    /// - 修改 `captured_bindings` 映射；每个名字仍占一个 entry，容量口径不变
    ///   （`cells_needed` 按名字集大小取，cell 下标可重复，见 `assemble_ir`）。
    fn reconcile_alias_captures(&self, ctx: &mut CompileCtx) {
        let pairs = std::mem::take(&mut ctx.module_alias_pairs);
        // 以最终基源名为组键统一组内全部名字。逐个 pair 直接覆盖会让同源的多个
        // 别名中后处理者把源改指向新 cell，先处理的别名与源分裂成两个 cell。
        let mut authority: HashMap<String, u8> = HashMap::new();
        for (local, source) in pairs {
            let source = ctx.scopes.symbols.resolve_alias_base(&source).to_string();
            let cell = authority.get(&source).copied().or_else(|| {
                ctx.bindings
                    .captured_bindings
                    .get(source.as_str())
                    .or_else(|| ctx.bindings.captured_bindings.get(local.as_str()))
                    .copied()
            });
            let Some(cell) = cell else { continue };
            authority.insert(source.clone(), cell);
            ctx.bindings.captured_bindings.insert(source, cell);
            ctx.bindings.captured_bindings.insert(local, cell);
        }
        // cell 下标由名字排序分配，可重复使用；容量按名字集大小取，故每个下标
        // 必须落在名字集范围内，否则子函数 upvalue 会索引到未分配的 cell。
        debug_assert!(
            ctx.bindings
                .captured_bindings
                .values()
                .all(|&i| (i as usize) < ctx.bindings.captured_bindings.len()),
            "cell 下标须落在 captured_bindings 名字集范围内"
        );
    }

    fn load_var_reg(&self, name: &str, ctx: &mut CompileCtx) -> Result<u32, CompileError> {
        let var_reg = ctx.lookup(name)?;
        let val_reg = ctx.alloc_reg();
        // 被捕获绑定只更新 cell，寄存器停留在捕获前的旧值；导出注册须经 cell
        // 读取当前值，否则命名空间属性固化声明时的快照。
        if let Some(&cell_idx) = ctx.bindings.captured_bindings.get(name) {
            if ctx.visible_binding_reg(name).is_some() {
                ctx.inst(Inst::new(
                    OpCode::CELL_GET,
                    Operand::Reg(val_reg),
                    Operand::Reg(var_reg),
                    Operand::Imm(cell_idx as u16),
                ));
                return Ok(val_reg);
            }
        }
        ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(val_reg), Operand::Reg(var_reg), Operand::None));
        Ok(val_reg)
    }

    /// export 语句 emit：声明照常 + 导出值就地注册到命名空间。
    pub(crate) fn emit_module_export_domain(
        &self, stmt: &Statement, ctx: &mut CompileCtx,
    ) -> Result<Option<u32>, CompileError> {
        let ns_reg = ctx.module_ns_reg.ok_or_else(|| CompileError::Unsupported {
            detail: "export outside module context".to_string(),
        })?;
        match stmt {
            Statement::ExportNamedDeclaration(exp) => {
                if let Some(decl) = &exp.declaration {
                    match decl {
                        Declaration::VariableDeclaration(vd) => {
                            self.emit_variable_declaration(vd, ctx)?;
                            for d in &vd.declarations {
                                if let BindingPattern::BindingIdentifier(bi) = &d.id {
                                    let name = bi.name.as_str();
                                    let val_reg = self.load_var_reg(name, ctx)?;
                                    self.emit_export_registration(ctx, name, name, val_reg)?;
                                    self.emit_self_alias_write(ctx, name, val_reg);
                                }
                            }
                        }
                        Declaration::FunctionDeclaration(fd) => {
                            self.emit_function_declaration(fd, ctx)?;
                            if let Some(id) = &fd.id {
                                let name = id.name.as_str();
                                let val_reg = self.load_var_reg(name, ctx)?;
                                self.emit_export_registration(ctx, name, name, val_reg)?;
                                self.emit_self_alias_write(ctx, name, val_reg);
                            }
                        }
                        Declaration::ClassDeclaration(cl) => {
                            self.emit_class_declaration(cl, ctx)?;
                            if let Some(id) = &cl.id {
                                let name = id.name.as_str();
                                let val_reg = self.load_var_reg(name, ctx)?;
                                self.emit_export_registration(ctx, name, name, val_reg)?;
                                self.emit_self_alias_write(ctx, name, val_reg);
                            }
                        }
                        _ => {
                            return Err(CompileError::Unsupported {
                                detail: "unsupported export declaration".into(),
                            })
                        }
                    }
                } else {
                    let dep_source = exp.source.as_ref().map(|src| src.value.to_string());
                    for spec in &exp.specifiers {
                        let local_name = module_export_name_str(&spec.local);
                        let exported_name = module_export_name_str(&spec.exported);
                        // 有 source：来源身份为 (依赖模块路径, 导入名)。
                        if let Some(source) = &dep_source {
                            let dep_ns_reg = ctx.module_dep_ns_regs.get(source.as_str()).copied().ok_or_else(|| {
                                CompileError::Unsupported {
                                    detail: format!("export from unknown module: {source}"),
                                }
                            })?;
                            let dep_path = ctx.module_dep_paths.get(source.as_str()).cloned().ok_or_else(|| {
                                CompileError::Unsupported {
                                    detail: format!("export from unknown module: {source}"),
                                }
                            })?;
                            if ctx.module_cycle_dep_specs.contains(source.as_str()) {
                                // 环回再导出：先按祖先声明表预注册来源名（幂等），
                                // 链接读取不依赖祖先自身预注册时序。
                                let pp = self.load_string_const(&dep_path, ctx);
                                let pn = self.load_string_const(&local_name, ctx);
                                self.emit_module_call(ctx, "__modulePreregPath", &[pp, pn])?;
                            }
                            let name_reg = self.load_string_const(&local_name, ctx);
                            let lpg_path_reg = self.load_string_const(&dep_path, ctx);
                            let val_reg =
                                self.emit_module_call(ctx, "__moduleLinkGet", &[dep_ns_reg, name_reg, lpg_path_reg])?;
                            self.emit_module_set_reexport(ctx, &exported_name, val_reg, &dep_path, &local_name)?;
                            // 自导入名可能来自 star 转发（占位路径）：导出语句执行时
                            // 就地刷新本地槽，覆盖同模块 body 内导出后读取的形态。
                            self.emit_self_alias_write(ctx, &exported_name, val_reg);
                            continue;
                        }
                        // 无 source 但局部名是导入绑定：按规范重分类为间接导出，来源为
                        // (依赖模块路径, 导入名)；命名空间导入的导入名为共享哨兵。
                        if let Some((dep_path, imported)) = ctx.module_import_origins.get(&local_name).cloned() {
                            let val_reg = self.load_var_reg(&local_name, ctx)?;
                            self.emit_module_set_reexport(ctx, &exported_name, val_reg, &dep_path, &imported)?;
                            // 自导入名重分类为间接导出时同样就地刷新占位槽。
                            self.emit_self_alias_write(ctx, &exported_name, val_reg);
                            continue;
                        }
                        // 本地导出：来源恒为 Local。
                        let val_reg = self.load_var_reg(&local_name, ctx)?;
                        self.emit_export_registration(ctx, &exported_name, &local_name, val_reg)?;
                    }
                }
            }
            Statement::ExportDefaultDeclaration(exp) => {
                let (val_reg, source_name) = match &exp.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(fd) => {
                        let reg = self.emit_function_expression(fd, ctx)?;
                        // 具名 default 函数绑定自身 id 名；匿名 default 函数绑定合成
                        // `*default*` 源名（仅在该绑定已由 self-import 惰性建立时）。
                        // 声明形态的函数绑定可变（CreateMutableBinding），提升臂已在
                        // 预声明期预初始化，此处是声明点的赋值。
                        let binding = fd.id.as_ref().map(|id| id.name.to_string()).or_else(|| {
                            ctx.scopes
                                .symbols
                                .lookup_any(SYNTHETIC_DEFAULT_BINDING)
                                .map(|_| SYNTHETIC_DEFAULT_BINDING.to_string())
                        });
                        if let Some(name) = &binding {
                            self.emit_bind_target(name, reg, VariableDeclarationKind::Var, false, ctx)?;
                        }
                        if fd.id.is_none() {
                            set_implicit_name_of_last_nested(ctx, DEFAULT_EXPORT_NAME);
                        }
                        // 具名 default 的注册源是该 id 绑定（可重赋），匿名退化为合成名。
                        (reg, binding.unwrap_or_else(|| SYNTHETIC_DEFAULT_BINDING.to_string()))
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(cl) => {
                        let reg = self.emit_class_with_binding(
                            cl,
                            ctx,
                            None,
                            cl.id.is_none().then_some(DEFAULT_EXPORT_NAME),
                        )?;
                        if let Some(id) = &cl.id {
                            self.emit_bind_target(id.name.as_str(), reg, VariableDeclarationKind::Const, false, ctx)?;
                            (reg, id.name.to_string())
                        } else {
                            if ctx.scopes.symbols.lookup_any(SYNTHETIC_DEFAULT_BINDING).is_some() {
                                // 匿名 default 类按规范在求值点初始化合成 `*default*`
                                // 绑定（仅在存在 self-import default 时惰性建立）。
                                self.emit_bind_target(
                                    SYNTHETIC_DEFAULT_BINDING,
                                    reg,
                                    VariableDeclarationKind::Let,
                                    false,
                                    ctx,
                                )?;
                            }
                            (reg, SYNTHETIC_DEFAULT_BINDING.to_string())
                        }
                    }
                    other => {
                        let expr = other.as_expression().ok_or_else(|| CompileError::Unsupported {
                            detail: "unsupported export default declaration".to_string(),
                        })?;
                        let reg = if crate::is_anonymous_function_definition(expr) {
                            match strip_parens(expr) {
                                // 匿名类：构造器落名后还会 push 方法子模块，必须经
                                // implicit_name 写构造器；具名类由 ctor_name 优先。
                                Expression::ClassExpression(cl) => {
                                    self.emit_class_with_binding(cl, ctx, None, Some(DEFAULT_EXPORT_NAME))?
                                }
                                // 函数/生成器/箭头：发射期只 push 一个子模块，末项即目标；
                                // 具名函数表达式已有名，守卫不覆盖。
                                _ => {
                                    let reg = self.emit_expression(expr, ctx)?;
                                    set_implicit_name_of_last_nested(ctx, DEFAULT_EXPORT_NAME);
                                    reg
                                }
                            }
                        } else {
                            self.emit_expression(expr, ctx)?
                        };
                        // default 表达式/匿名类的合成源绑定只在存在 self-import default
                        // 时惰性建立；无 self-import 时保持零 IR 变化（不建绑定、不赋值）。
                        if ctx.scopes.symbols.lookup_any(SYNTHETIC_DEFAULT_BINDING).is_some() {
                            self.emit_bind_target(
                                SYNTHETIC_DEFAULT_BINDING,
                                reg,
                                VariableDeclarationKind::Let,
                                false,
                                ctx,
                            )?;
                        }
                        (reg, SYNTHETIC_DEFAULT_BINDING.to_string())
                    }
                };
                self.emit_export_registration(ctx, DEFAULT_EXPORT_NAME, &source_name, val_reg)?;
                self.emit_self_alias_write(ctx, DEFAULT_EXPORT_NAME, val_reg);
            }
            Statement::ExportAllDeclaration(exp) => {
                let source = exp.source.value.as_str();
                let dep_ns_reg = *ctx.module_dep_ns_regs.get(source).ok_or_else(|| CompileError::Unsupported {
                    detail: format!("export * from unknown module: {source}"),
                })?;
                let dep_path = ctx
                    .module_dep_paths
                    .get(source)
                    .cloned()
                    .ok_or_else(|| CompileError::Unsupported {
                        detail: format!("export * from unknown module: {source}"),
                    })?;
                if let Some(exported) = &exp.exported {
                    // export * as ns from '...'：命名空间再导出，绑定身份用共享哨兵。
                    let exported_name = module_export_name_str(exported);
                    self.emit_module_set_reexport(
                        ctx,
                        &exported_name,
                        dep_ns_reg,
                        &dep_path,
                        MODULE_NAMESPACE_BINDING,
                    )?;
                    // 自导入的 star-as 名走占位路径：就地刷新为命名空间对象。
                    self.emit_self_alias_write(ctx, &exported_name, dep_ns_reg);
                } else {
                    // 来源传播：star 复制按 (dep_path, 绑定) 判同名冲突。
                    if ctx.module_cycle_dep_specs.contains(source) {
                        // 环回 star：先按祖先声明表预注册全部本地导出（幂等），
                        // 复制时祖先条目已就位。
                        let pd = self.load_string_const(&dep_path, ctx);
                        self.emit_module_call(ctx, "__modulePreregDeclared", &[pd])?;
                    }
                    let path_reg = self.load_string_const(&dep_path, ctx);
                    self.emit_module_call(ctx, "__moduleStar", &[ns_reg, dep_ns_reg, path_reg])?;
                    // star 复制后 star 转发的自导入名已就位：就地刷新占位槽，
                    // 覆盖 body 内 star 语句之后立即读取的形态。
                    self.emit_self_alias_refresh(ctx, ns_reg)?;
                }
            }
            _ => {
                return Err(CompileError::Unsupported {
                    detail: "unsupported module export statement".into(),
                })
            }
        }
        Ok(None)
    }
}
