//! 直接 eval 调用点预扫描：eval 字符串对 AST 分析不透明，仅被 eval 引用的名字
//! 不进静态捕获集，模块帧与函数帧因此不为它们建 cell / upvalue。本预扫描遍历
//! 函数体 AST，各层带环境种类收集每个裸标识符 eval 调用点的可见名集，供三处
//! 注入点使用：模块顶层捕获集（own_at_nested 并入）、函数帧捕获集（own_at_nested
//! 并入）与函数帧 upvalue 追加（site_decls 对继承名集取补）。
//!
//! 语法近似边界：局部 `var eval` 遮蔽时 eval 调用点被误收，后果只是多建 cell，
//! 无害；成员表达式等间接 eval 形态本就不是直接调用，不收集。块级与 for 头声明
//! 不计入层名集（遮蔽判定按函数级近似），with 动态层不参与（归嵌套 eval 任务）。

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::shared::env_record::EnvKind;
use oxide_parser::{ClassBody, ClassElement, Expression, Statement};

use super::collect_fn_param_names_into;
use super::names::collect_own_binding_names_into;
use super::CaptureEnv;

/// 注入名并入捕获集并重编号：cell 索引按名字排序枚举分配，并入新名后整体
/// 重枚举，保持「同一程序重编译得到相同索引」不变量。已在集内的名跳过。
pub(crate) fn merge_injected_capture_names(map: BTreeMap<String, u8>, extra: &HashSet<String>) -> BTreeMap<String, u8> {
    let mut names: Vec<String> = map.keys().cloned().collect();
    for name in extra {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    names.sort();
    names.into_iter().enumerate().map(|(i, n)| (n, i as u8)).collect()
}

/// 预扫描结果：两个可见名集。
///
/// - `own_at_nested`：本帧自身作用域声明、且在某个深度不小于 1 的 eval 点可见
///   （未被路径上任何嵌套环境层的同名声明遮蔽）的名字。并入本帧捕获集后本帧
///   为它们建 cell，嵌套帧经 upvalue 持有。
/// - `site_decls`：每个直接 eval 调用点处，从本帧自身环境到 eval 所在函数的
///   各层环境声明名并集（含形参）。调用方对继承名集取补：继承名不在某点
///   声明集内即在该点可见。
pub(crate) struct EvalPrescan {
    pub own_at_nested: HashSet<String>,
    pub site_decls: Vec<HashSet<String>>,
}

/// 预扫描环境层：环境种类与该层声明名集。帧层随帧种类，嵌套函数层为 Function。
struct PrescanLayer {
    /// 环境种类。
    kind: EnvKind,
    /// 该层声明名集。
    names: HashSet<String>,
}

/// 单趟预扫描：`env` 为捕获扫描环境上下文，`own_layer` 为本帧自身环境的声明名
/// 及环境归属（第 0 层），`stmts` 为本帧体语句。遍历中进入嵌套函数时压入该函数
/// 层（形参 + 体内声明），遇裸标识符 eval 调用点记录可见名集。
pub(crate) fn collect_eval_prescan(
    env: CaptureEnv, own_layer: &[(String, EnvKind)], stmts: &[Statement],
) -> EvalPrescan {
    let mut layers = vec![PrescanLayer {
        kind: env.frame,
        names: own_layer.iter().map(|(name, _)| name.clone()).collect(),
    }];
    let mut out = EvalPrescan {
        own_at_nested: HashSet::new(),
        site_decls: Vec::new(),
    };
    scan_stmts(stmts, &mut layers, &mut out);
    out
}

/// 从环境描述构造自身层：帧环境绑定集携带 binding_envs 的环境归属，归属表缺名
/// 回退帧种类；块级声明名不在 own 集时补块环境种类。名集与旧扁平构造
/// （own 集并入块级声明名）一致。
pub(crate) fn own_layer_from_envs(
    own: &HashSet<String>, scope_names: &super::names::FnScopeNames, frame: EnvKind,
) -> Vec<(String, EnvKind)> {
    let mut out: Vec<(String, EnvKind)> = own
        .iter()
        .map(|name| {
            let kind = scope_names.binding_envs.get(name).map(|(kind, _)| *kind).unwrap_or(frame);
            (name.clone(), kind)
        })
        .collect();
    for name in &scope_names.block_level_decl_names {
        if !own.contains(name) {
            out.push((name.clone(), EnvKind::Block));
        }
    }
    out
}

/// 记录一个直接 eval 调用点：路径各层声明名并集入 site_decls；深度不小于 1 时
/// 本帧自身层（帧环境）名集中未被任何嵌套环境层遮蔽的名字入 own_at_nested。
fn record_site(layers: &[PrescanLayer], out: &mut EvalPrescan) {
    let mut decls: HashSet<String> = HashSet::new();
    for layer in layers.iter() {
        decls.extend(layer.names.iter().cloned());
    }
    if layers.len() >= 2 {
        // 帧环境绑定在嵌套 eval 点可见，嵌套函数层与块层（Function/Block 种类）
        // 同名声明均遮蔽之。
        let frame_names = &layers[0].names;
        let mut nested: HashSet<String> = HashSet::new();
        for layer in layers[1..].iter() {
            if matches!(layer.kind, EnvKind::Function | EnvKind::Block) {
                nested.extend(layer.names.iter().cloned());
            }
        }
        for name in frame_names {
            if !nested.contains(name) {
                out.own_at_nested.insert(name.clone());
            }
        }
    }
    out.site_decls.push(decls);
}

/// 嵌套函数层名集与种类：形参（含解构叶名）+ 体内声明（var 提升、词法、类、import，
/// 递归进块不进嵌套函数体），种类为函数环境。
fn fn_layer(params: &oxide_parser::FormalParameters, body: &[Statement]) -> (EnvKind, HashSet<String>) {
    let mut scratch: HashMap<String, u32> = HashMap::new();
    collect_fn_param_names_into(params, &mut scratch);
    collect_own_binding_names_into(&[], body, &mut scratch);
    (EnvKind::Function, scratch.keys().cloned().collect())
}

/// 函数声明/表达式的统一入口：形参默认值在外层环境求值（当前层扫描），随后
/// 压入函数环境层扫描体，弹出恢复。
fn scan_function(
    params: &oxide_parser::FormalParameters, body: &[Statement], layers: &mut Vec<PrescanLayer>, out: &mut EvalPrescan,
) {
    scan_param_default_exprs(params, layers, out);
    let (kind, names) = fn_layer(params, body);
    layers.push(PrescanLayer { kind, names });
    scan_stmts(body, layers, out);
    layers.pop();
}

/// 形参默认值与模式内表达式：在外层作用域求值，按当前层扫描。
fn scan_param_default_exprs(
    params: &oxide_parser::FormalParameters, layers: &mut Vec<PrescanLayer>, out: &mut EvalPrescan,
) {
    for p in &params.items {
        if let Some(init) = &p.initializer {
            scan_expr(init, layers, out);
        }
        scan_pattern_exprs(&p.pattern, layers, out);
    }
    if let Some(rest) = &params.rest {
        scan_pattern_exprs(&rest.rest.argument, layers, out);
    }
}

/// 绑定模式内运行时求值表达式：计算键、内嵌默认值（模式声明名不进层，层名集
/// 由 fn_layer 的 own 面收集）。
fn scan_pattern_exprs(pattern: &oxide_parser::BindingPattern, layers: &mut Vec<PrescanLayer>, out: &mut EvalPrescan) {
    match pattern {
        oxide_parser::BindingPattern::BindingIdentifier(_) => {}
        oxide_parser::BindingPattern::ArrayPattern(ap) => {
            for p in ap.elements.iter().flatten() {
                scan_pattern_exprs(p, layers, out);
            }
            if let Some(rest) = &ap.rest {
                scan_pattern_exprs(&rest.argument, layers, out);
            }
        }
        oxide_parser::BindingPattern::ObjectPattern(op) => {
            for prop in &op.properties {
                if prop.computed {
                    scan_expr(prop.key.to_expression(), layers, out);
                }
                scan_pattern_exprs(&prop.value, layers, out);
            }
            if let Some(rest) = &op.rest {
                scan_pattern_exprs(&rest.argument, layers, out);
            }
        }
        oxide_parser::BindingPattern::AssignmentPattern(ap) => {
            scan_expr(&ap.right, layers, out);
            scan_pattern_exprs(&ap.left, layers, out);
        }
    }
}

fn scan_stmts(stmts: &[Statement], layers: &mut Vec<PrescanLayer>, out: &mut EvalPrescan) {
    for stmt in stmts {
        scan_stmt(stmt, layers, out);
    }
}

fn scan_stmt(stmt: &Statement, layers: &mut Vec<PrescanLayer>, out: &mut EvalPrescan) {
    match stmt {
        Statement::ExpressionStatement(es) => scan_expr(&es.expression, layers, out),
        Statement::ReturnStatement(rs) => {
            if let Some(a) = &rs.argument {
                scan_expr(a, layers, out);
            }
        }
        Statement::VariableDeclaration(vd) => {
            for d in &vd.declarations {
                scan_pattern_exprs(&d.id, layers, out);
                if let Some(init) = &d.init {
                    scan_expr(init, layers, out);
                }
            }
        }
        Statement::FunctionDeclaration(fd) => {
            let body: &[Statement] = fd.body.as_ref().map(|b| &b.statements[..]).unwrap_or(&[]);
            scan_function(&fd.params, body, layers, out);
        }
        Statement::ClassDeclaration(cd) => scan_class_body(&cd.body, layers, out),
        Statement::IfStatement(is) => {
            scan_expr(&is.test, layers, out);
            scan_stmt(&is.consequent, layers, out);
            if let Some(alt) = &is.alternate {
                scan_stmt(alt, layers, out);
            }
        }
        Statement::ForStatement(fs) => {
            if let Some(init) = &fs.init {
                if let Some(e) = init.as_expression() {
                    scan_expr(e, layers, out);
                }
                if let oxide_parser::ForStatementInit::VariableDeclaration(vd) = init {
                    for d in &vd.declarations {
                        scan_pattern_exprs(&d.id, layers, out);
                        if let Some(i) = &d.init {
                            scan_expr(i, layers, out);
                        }
                    }
                }
            }
            if let Some(t) = &fs.test {
                scan_expr(t, layers, out);
            }
            if let Some(u) = &fs.update {
                scan_expr(u, layers, out);
            }
            scan_stmt(&fs.body, layers, out);
        }
        Statement::WhileStatement(w) => {
            scan_expr(&w.test, layers, out);
            scan_stmt(&w.body, layers, out);
        }
        Statement::DoWhileStatement(d) => {
            scan_stmt(&d.body, layers, out);
            scan_expr(&d.test, layers, out);
        }
        Statement::ForInStatement(fi) => {
            scan_expr(&fi.right, layers, out);
            scan_stmt(&fi.body, layers, out);
        }
        Statement::ForOfStatement(fo) => {
            scan_expr(&fo.right, layers, out);
            scan_stmt(&fo.body, layers, out);
        }
        Statement::BlockStatement(b) => scan_stmts(&b.body, layers, out),
        Statement::TryStatement(ts) => {
            scan_stmts(&ts.block.body, layers, out);
            if let Some(h) = &ts.handler {
                if let Some(param) = &h.param {
                    scan_pattern_exprs(&param.pattern, layers, out);
                }
                scan_stmts(&h.body.body, layers, out);
            }
            if let Some(f) = &ts.finalizer {
                scan_stmts(&f.body, layers, out);
            }
        }
        Statement::ThrowStatement(ts) => scan_expr(&ts.argument, layers, out),
        Statement::SwitchStatement(sw) => {
            scan_expr(&sw.discriminant, layers, out);
            for case in &sw.cases {
                // 选择表达式先于 case 体扫描，与 CaseBlock 求值序一致：
                // 选择器里的 eval 调用点同样要进 prescan，否则调用点不被记录，
                // 帧入口的 eval overlay 初始化与继承名注入落空。
                if let Some(test) = &case.test {
                    scan_expr(test, layers, out);
                }
                scan_stmts(&case.consequent, layers, out);
            }
        }
        Statement::LabeledStatement(ls) => scan_stmt(&ls.body, layers, out),
        Statement::WithStatement(ws) => {
            scan_expr(&ws.object, layers, out);
            scan_stmt(&ws.body, layers, out);
        }
        Statement::ExportNamedDeclaration(exp) => {
            if let Some(decl) = &exp.declaration {
                match decl {
                    oxide_parser::Declaration::VariableDeclaration(vd) => {
                        for d in &vd.declarations {
                            scan_pattern_exprs(&d.id, layers, out);
                            if let Some(init) = &d.init {
                                scan_expr(init, layers, out);
                            }
                        }
                    }
                    oxide_parser::Declaration::FunctionDeclaration(fd) => {
                        let body: &[Statement] = fd.body.as_ref().map(|b| &b.statements[..]).unwrap_or(&[]);
                        scan_function(&fd.params, body, layers, out);
                    }
                    oxide_parser::Declaration::ClassDeclaration(cd) => scan_class_body(&cd.body, layers, out),
                    _ => {}
                }
            }
        }
        Statement::ExportDefaultDeclaration(exp) => match &exp.declaration {
            oxide_parser::ExportDefaultDeclarationKind::FunctionDeclaration(fd) => {
                let body: &[Statement] = fd.body.as_ref().map(|b| &b.statements[..]).unwrap_or(&[]);
                scan_function(&fd.params, body, layers, out);
            }
            oxide_parser::ExportDefaultDeclarationKind::ClassDeclaration(cd) => scan_class_body(&cd.body, layers, out),
            other => {
                if let Some(e) = other.as_expression() {
                    scan_expr(e, layers, out);
                }
            }
        },
        // 无扫描需求变体：跳转/调试/空语句、TS 声明、import 与再导出。
        Statement::BreakStatement(_)
        | Statement::ContinueStatement(_)
        | Statement::DebuggerStatement(_)
        | Statement::EmptyStatement(_)
        | Statement::TSTypeAliasDeclaration(_)
        | Statement::TSInterfaceDeclaration(_)
        | Statement::TSEnumDeclaration(_)
        | Statement::TSModuleDeclaration(_)
        | Statement::TSGlobalDeclaration(_)
        | Statement::TSImportEqualsDeclaration(_)
        | Statement::ImportDeclaration(_)
        | Statement::ExportAllDeclaration(_)
        | Statement::TSExportAssignment(_)
        | Statement::TSNamespaceExportDeclaration(_) => {}
    }
}

/// 类体扫描：方法/构造器体是嵌套函数层（压层扫描），字段键值与静态块按当前层。
fn scan_class_body(class_body: &ClassBody, layers: &mut Vec<PrescanLayer>, out: &mut EvalPrescan) {
    for element in &class_body.body {
        match element {
            ClassElement::MethodDefinition(method) => {
                let body: &[Statement] = method.value.body.as_ref().map(|b| &b.statements[..]).unwrap_or(&[]);
                scan_function(&method.value.params, body, layers, out);
            }
            ClassElement::PropertyDefinition(prop) => {
                if let Some(expr) = prop.key.as_expression() {
                    scan_expr(expr, layers, out);
                }
                if let Some(value) = &prop.value {
                    scan_expr(value, layers, out);
                }
            }
            ClassElement::StaticBlock(block) => scan_stmts(&block.body, layers, out),
            ClassElement::AccessorProperty(prop) => {
                if let Some(expr) = prop.key.as_expression() {
                    scan_expr(expr, layers, out);
                }
                if let Some(value) = &prop.value {
                    scan_expr(value, layers, out);
                }
            }
            ClassElement::TSIndexSignature(_) => {}
        }
    }
}

/// 按表达式类型递归扫描：裸标识符 eval 调用点在此记录；嵌套函数表达式压层。
fn scan_expr(expr: &Expression, layers: &mut Vec<PrescanLayer>, out: &mut EvalPrescan) {
    match expr {
        Expression::Identifier(_) => {}
        Expression::AssignmentExpression(ae) => {
            scan_assign_target(&ae.left, layers, out);
            scan_expr(&ae.right, layers, out);
        }
        Expression::UpdateExpression(ue) => scan_simple_target(&ue.argument, layers, out),
        Expression::FunctionExpression(fe) => {
            let body: &[Statement] = fe.body.as_ref().map(|b| &b.statements[..]).unwrap_or(&[]);
            scan_function(&fe.params, body, layers, out);
        }
        Expression::ArrowFunctionExpression(ae) => {
            scan_function(&ae.params, &ae.body.statements, layers, out);
        }
        Expression::ClassExpression(class) => scan_class_body(&class.body, layers, out),
        Expression::BinaryExpression(be) => {
            scan_expr(&be.left, layers, out);
            scan_expr(&be.right, layers, out);
        }
        Expression::LogicalExpression(le) => {
            scan_expr(&le.left, layers, out);
            scan_expr(&le.right, layers, out);
        }
        Expression::UnaryExpression(ue) => scan_expr(&ue.argument, layers, out),
        Expression::CallExpression(ce) => {
            // 直接 eval 判定：callee 为裸标识符 eval（语法近似，局部 var eval
            // 遮蔽误收无害）。
            if matches!(&ce.callee, Expression::Identifier(id) if id.name.as_str() == "eval") {
                record_site(layers, out);
            }
            scan_expr(&ce.callee, layers, out);
            for a in &ce.arguments {
                scan_arg(a, layers, out);
            }
        }
        Expression::NewExpression(ne) => {
            scan_expr(&ne.callee, layers, out);
            for a in &ne.arguments {
                scan_arg(a, layers, out);
            }
        }
        Expression::SequenceExpression(se) => {
            for e in &se.expressions {
                scan_expr(e, layers, out);
            }
        }
        Expression::ConditionalExpression(ce) => {
            scan_expr(&ce.test, layers, out);
            scan_expr(&ce.consequent, layers, out);
            scan_expr(&ce.alternate, layers, out);
        }
        Expression::ArrayExpression(ae) => {
            for e in &ae.elements {
                if let Some(e) = e.as_expression() {
                    scan_expr(e, layers, out);
                }
            }
        }
        Expression::ComputedMemberExpression(m) => {
            scan_expr(&m.object, layers, out);
            scan_expr(&m.expression, layers, out);
        }
        Expression::StaticMemberExpression(m) => scan_expr(&m.object, layers, out),
        Expression::PrivateFieldExpression(m) => scan_expr(&m.object, layers, out),
        Expression::ParenthesizedExpression(p) => scan_expr(&p.expression, layers, out),
        Expression::TemplateLiteral(tl) => {
            for e in &tl.expressions {
                scan_expr(e, layers, out);
            }
        }
        Expression::TaggedTemplateExpression(tt) => {
            scan_expr(&tt.tag, layers, out);
            for e in &tt.quasi.expressions {
                scan_expr(e, layers, out);
            }
        }
        Expression::ObjectExpression(o) => {
            for prop in &o.properties {
                match prop {
                    oxide_parser::ObjectPropertyKind::ObjectProperty(p) => {
                        if p.computed {
                            scan_expr(p.key.to_expression(), layers, out);
                        }
                        scan_expr(&p.value, layers, out);
                    }
                    oxide_parser::ObjectPropertyKind::SpreadProperty(spread) => {
                        scan_expr(&spread.argument, layers, out);
                    }
                }
            }
        }
        Expression::YieldExpression(ye) => {
            if let Some(a) = &ye.argument {
                scan_expr(a, layers, out);
            }
        }
        Expression::AwaitExpression(ae) => scan_expr(&ae.argument, layers, out),
        Expression::ChainExpression(c) => scan_chain(&c.expression, layers, out),
        // 无扫描需求变体：字面量、this/super/meta、import 表达式、私有 in、JSX 与 TS 断言族。
        Expression::BooleanLiteral(_)
        | Expression::NullLiteral(_)
        | Expression::NumericLiteral(_)
        | Expression::BigIntLiteral(_)
        | Expression::RegExpLiteral(_)
        | Expression::StringLiteral(_)
        | Expression::MetaProperty(_)
        | Expression::Super(_)
        | Expression::ImportExpression(_)
        | Expression::ThisExpression(_)
        | Expression::PrivateInExpression(_)
        | Expression::JSXElement(_)
        | Expression::JSXFragment(_)
        | Expression::TSAsExpression(_)
        | Expression::TSSatisfiesExpression(_)
        | Expression::TSTypeAssertion(_)
        | Expression::TSNonNullExpression(_)
        | Expression::TSInstantiationExpression(_)
        | Expression::V8IntrinsicExpression(_) => {}
    }
}

fn scan_chain(element: &oxide_parser::ChainElement, layers: &mut Vec<PrescanLayer>, out: &mut EvalPrescan) {
    match element {
        oxide_parser::ChainElement::StaticMemberExpression(m) => scan_expr(&m.object, layers, out),
        oxide_parser::ChainElement::ComputedMemberExpression(m) => {
            scan_expr(&m.object, layers, out);
            scan_expr(&m.expression, layers, out);
        }
        oxide_parser::ChainElement::PrivateFieldExpression(m) => scan_expr(&m.object, layers, out),
        oxide_parser::ChainElement::CallExpression(call) => {
            scan_expr(&call.callee, layers, out);
            for a in &call.arguments {
                scan_arg(a, layers, out);
            }
        }
        oxide_parser::ChainElement::TSNonNullExpression(_) => {}
    }
}

fn scan_arg(arg: &oxide_parser::Argument, layers: &mut Vec<PrescanLayer>, out: &mut EvalPrescan) {
    if let Some(e) = arg.as_expression() {
        scan_expr(e, layers, out);
    } else if let oxide_parser::Argument::SpreadElement(sp) = arg {
        scan_expr(&sp.argument, layers, out);
    }
}

/// 赋值目标中的求值表达式：成员对象/键、解构元素默认值与计算键。目标标识符
/// 是写名不是声明，不进层。
fn scan_assign_target(target: &oxide_parser::AssignmentTarget, layers: &mut Vec<PrescanLayer>, out: &mut EvalPrescan) {
    match target {
        oxide_parser::AssignmentTarget::AssignmentTargetIdentifier(_) => {}
        oxide_parser::AssignmentTarget::StaticMemberExpression(m) => scan_expr(&m.object, layers, out),
        oxide_parser::AssignmentTarget::ComputedMemberExpression(m) => {
            scan_expr(&m.object, layers, out);
            scan_expr(&m.expression, layers, out);
        }
        oxide_parser::AssignmentTarget::ArrayAssignmentTarget(a) => scan_array_target(a, layers, out),
        oxide_parser::AssignmentTarget::ObjectAssignmentTarget(o) => scan_object_target(o, layers, out),
        oxide_parser::AssignmentTarget::PrivateFieldExpression(m) => scan_expr(&m.object, layers, out),
        oxide_parser::AssignmentTarget::TSAsExpression(_)
        | oxide_parser::AssignmentTarget::TSSatisfiesExpression(_)
        | oxide_parser::AssignmentTarget::TSNonNullExpression(_)
        | oxide_parser::AssignmentTarget::TSTypeAssertion(_) => {}
    }
}

fn scan_simple_target(
    target: &oxide_parser::SimpleAssignmentTarget, layers: &mut Vec<PrescanLayer>, out: &mut EvalPrescan,
) {
    match target {
        oxide_parser::SimpleAssignmentTarget::AssignmentTargetIdentifier(_) => {}
        oxide_parser::SimpleAssignmentTarget::StaticMemberExpression(m) => scan_expr(&m.object, layers, out),
        oxide_parser::SimpleAssignmentTarget::ComputedMemberExpression(m) => {
            scan_expr(&m.object, layers, out);
            scan_expr(&m.expression, layers, out);
        }
        oxide_parser::SimpleAssignmentTarget::PrivateFieldExpression(m) => scan_expr(&m.object, layers, out),
        oxide_parser::SimpleAssignmentTarget::TSAsExpression(_)
        | oxide_parser::SimpleAssignmentTarget::TSSatisfiesExpression(_)
        | oxide_parser::SimpleAssignmentTarget::TSNonNullExpression(_)
        | oxide_parser::SimpleAssignmentTarget::TSTypeAssertion(_) => {}
    }
}

fn scan_array_target(a: &oxide_parser::ArrayAssignmentTarget, layers: &mut Vec<PrescanLayer>, out: &mut EvalPrescan) {
    for e in a.elements.iter().flatten() {
        match e {
            oxide_parser::AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(d) => {
                scan_expr(&d.init, layers, out);
                scan_assign_target(&d.binding, layers, out);
            }
            oxide_parser::AssignmentTargetMaybeDefault::AssignmentTargetIdentifier(_) => {}
            oxide_parser::AssignmentTargetMaybeDefault::StaticMemberExpression(m) => scan_expr(&m.object, layers, out),
            oxide_parser::AssignmentTargetMaybeDefault::ComputedMemberExpression(m) => {
                scan_expr(&m.object, layers, out);
                scan_expr(&m.expression, layers, out);
            }
            oxide_parser::AssignmentTargetMaybeDefault::ObjectAssignmentTarget(o) => scan_object_target(o, layers, out),
            oxide_parser::AssignmentTargetMaybeDefault::ArrayAssignmentTarget(a2) => scan_array_target(a2, layers, out),
            oxide_parser::AssignmentTargetMaybeDefault::PrivateFieldExpression(m) => scan_expr(&m.object, layers, out),
            oxide_parser::AssignmentTargetMaybeDefault::TSAsExpression(_)
            | oxide_parser::AssignmentTargetMaybeDefault::TSSatisfiesExpression(_)
            | oxide_parser::AssignmentTargetMaybeDefault::TSNonNullExpression(_)
            | oxide_parser::AssignmentTargetMaybeDefault::TSTypeAssertion(_) => {}
        }
    }
    if let Some(rest) = &a.rest {
        scan_assign_target(&rest.target, layers, out);
    }
}

fn scan_object_target(o: &oxide_parser::ObjectAssignmentTarget, layers: &mut Vec<PrescanLayer>, out: &mut EvalPrescan) {
    for prop in &o.properties {
        if let oxide_parser::AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(id) = prop {
            if let Some(init) = &id.init {
                scan_expr(init, layers, out);
            }
        } else if let oxide_parser::AssignmentTargetProperty::AssignmentTargetPropertyProperty(p) = prop {
            if let Some(name_expr) = p.name.as_expression() {
                scan_expr(name_expr, layers, out);
            }
            match &p.binding {
                oxide_parser::AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(d) => {
                    scan_expr(&d.init, layers, out);
                    scan_assign_target(&d.binding, layers, out);
                }
                oxide_parser::AssignmentTargetMaybeDefault::AssignmentTargetIdentifier(_) => {}
                oxide_parser::AssignmentTargetMaybeDefault::StaticMemberExpression(m) => {
                    scan_expr(&m.object, layers, out)
                }
                oxide_parser::AssignmentTargetMaybeDefault::ComputedMemberExpression(m) => {
                    scan_expr(&m.object, layers, out);
                    scan_expr(&m.expression, layers, out);
                }
                oxide_parser::AssignmentTargetMaybeDefault::ObjectAssignmentTarget(o2) => {
                    scan_object_target(o2, layers, out)
                }
                oxide_parser::AssignmentTargetMaybeDefault::ArrayAssignmentTarget(a2) => {
                    scan_array_target(a2, layers, out)
                }
                oxide_parser::AssignmentTargetMaybeDefault::PrivateFieldExpression(m) => {
                    scan_expr(&m.object, layers, out)
                }
                oxide_parser::AssignmentTargetMaybeDefault::TSAsExpression(_)
                | oxide_parser::AssignmentTargetMaybeDefault::TSSatisfiesExpression(_)
                | oxide_parser::AssignmentTargetMaybeDefault::TSNonNullExpression(_)
                | oxide_parser::AssignmentTargetMaybeDefault::TSTypeAssertion(_) => {}
            }
        }
    }
    if let Some(rest) = &o.rest {
        scan_assign_target(&rest.target, layers, out);
    }
}
