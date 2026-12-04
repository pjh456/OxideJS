//! 语句 AST 节点的结构哈希。

use super::*;

pub(super) fn hash_statement(stmt: &Statement, h: &mut rustc_hash::FxHasher, include_binding_names: bool) {
    hash_match!(HashDomain::Statement, stmt, h, {
        Statement::ExpressionStatement(es) => {
            expression::hash_expression(&es.expression, h, include_binding_names);
        }
        Statement::VariableDeclaration(decl) => {
            hash_variable_declaration(decl, h, include_binding_names);
        }
        Statement::ReturnStatement(ret) => {
            if let Some(arg) = &ret.argument {
                expression::hash_expression(arg, h, include_binding_names);
            }
        }
        Statement::IfStatement(ifs) => {
            expression::hash_expression(&ifs.test, h, include_binding_names);
            hash_statement(&ifs.consequent, h, include_binding_names);
            if let Some(alt) = &ifs.alternate {
                hash_statement(alt, h, include_binding_names);
            }
        }
        Statement::WhileStatement(wh) => {
            expression::hash_expression(&wh.test, h, include_binding_names);
            hash_statement(&wh.body, h, include_binding_names);
        }
        Statement::ForStatement(fr) => {
            hash_for_statement(fr, h, include_binding_names);
        }
        Statement::BlockStatement(block) => {
            for s in &block.body {
                hash_statement(s, h, include_binding_names);
            }
            // 块体结束哨兵：标记语句列表边界。缺它时 `with(o){a;b}` 与
            // `with(o){a}b` 的哈希流相同（块末语句与块后语句合并），同键异码。
            0xFFu8.hash(h);
        }
        Statement::BreakStatement(b) => {
            if let Some(label) = &b.label {
                label.name.as_str().hash(h);
            }
        }
        Statement::ContinueStatement(c) => {
            if let Some(label) = &c.label {
                label.name.as_str().hash(h);
            }
        }
        Statement::LabeledStatement(ls) => {
            ls.label.name.as_str().hash(h);
            hash_statement(&ls.body, h, include_binding_names);
        }
        Statement::DoWhileStatement(dw) => {
            hash_statement(&dw.body, h, include_binding_names);
            expression::hash_expression(&dw.test, h, include_binding_names);
        }
        Statement::ForInStatement(fi) => {
            hash_for_statement_left(&fi.left, h, include_binding_names);
            expression::hash_expression(&fi.right, h, include_binding_names);
            hash_statement(&fi.body, h, include_binding_names);
        }
        Statement::ForOfStatement(fo) => {
            fo.r#await.hash(h);
            hash_for_statement_left(&fo.left, h, include_binding_names);
            expression::hash_expression(&fo.right, h, include_binding_names);
            hash_statement(&fo.body, h, include_binding_names);
        }
        Statement::WithStatement(ws) => {
            expression::hash_expression(&ws.object, h, include_binding_names);
            hash_statement(&ws.body, h, include_binding_names);
        }
        Statement::EmptyStatement(_) => {
            1u8.hash(h);
        }
        Statement::DebuggerStatement(_) => {
            2u8.hash(h);
        }
        Statement::SwitchStatement(sw) => {
            expression::hash_expression(&sw.discriminant, h, include_binding_names);
            for case in &sw.cases {
                if let Some(test) = &case.test {
                    expression::hash_expression(test, h, include_binding_names);
                }
                for s in &case.consequent {
                    hash_statement(s, h, include_binding_names);
                }
                // 分支体结束哨兵：区分「本分支末句」与「下一分支（default 无判别符）
                // 或 switch 后的顶层语句」，缺它时两类程序同流异码。
                0xFFu8.hash(h);
            }
        }
        Statement::FunctionDeclaration(fd) => {
            hash_function_declaration(fd, h, include_binding_names);
        }
        Statement::ClassDeclaration(class) => {
            hash_class(class, h, include_binding_names);
        }
        Statement::ThrowStatement(ts) => {
            expression::hash_expression(&ts.argument, h, include_binding_names);
        }
        Statement::TryStatement(ts) => {
            hash_try_statement(ts, h, include_binding_names);
        }
        Statement::ImportDeclaration(imp) => {
            imp.source.value.hash(h);
            // import 阶段标志（import defer / source-phase imports）：同源声明
            // 语义不同，须区分缓存键，防 defer 与非 defer 碰撞复用错误字节码。
            imp.phase.map(|p| p as u8).hash(h);
            if let Some(specifiers) = &imp.specifiers {
                (specifiers.len() as u32).hash(h);
                for spec in specifiers {
                    match spec {
                        ImportDeclarationSpecifier::ImportSpecifier(s) => {
                            hash_module_export_name(&s.imported, h);
                            if include_binding_names {
                                s.local.name.as_str().hash(h);
                            }
                        }
                        ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                            if include_binding_names {
                                s.local.name.as_str().hash(h);
                            }
                        }
                        ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                            if include_binding_names {
                                s.local.name.as_str().hash(h);
                            }
                        }
                    }
                }
            }
        }
        Statement::ExportNamedDeclaration(exp) => {
            if let Some(decl) = &exp.declaration {
                hash_declaration(decl, h, include_binding_names);
            }
            (exp.specifiers.len() as u32).hash(h);
            for spec in &exp.specifiers {
                hash_module_export_name(&spec.local, h);
                hash_module_export_name(&spec.exported, h);
            }
            if let Some(source) = &exp.source {
                source.value.hash(h);
            }
        }
        Statement::ExportDefaultDeclaration(exp) => {
            match &exp.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(fd) => {
                    hash_function_declaration(fd, h, include_binding_names);
                }
                ExportDefaultDeclarationKind::ClassDeclaration(class) => {
                    hash_class(class, h, include_binding_names);
                }
                other => {
                    if let Some(expr) = other.as_expression() {
                        expression::hash_expression(expr, h, include_binding_names);
                    }
                }
            }
        }
        Statement::ExportAllDeclaration(exp) => {
            if let Some(exported) = &exp.exported {
                hash_module_export_name(exported, h);
            }
            exp.source.value.hash(h);
        }
        // TS 声明/JSX 等变体在 JS 模式（SourceType::unambiguous）下不可达，落入兜底。
        _ => {}
    });
}

pub(super) fn hash_variable_declaration(
    decl: &oxide_parser::VariableDeclaration<'_>, h: &mut rustc_hash::FxHasher, include_binding_names: bool,
) {
    std::mem::discriminant(&decl.kind).hash(h);
    (decl.declarations.len() as u32).hash(h);
    for d in &decl.declarations {
        if include_binding_names {
            hash_binding_pattern(&d.id, h);
        }
        if let Some(init) = &d.init {
            expression::hash_expression(init, h, include_binding_names);
        }
    }
}

fn hash_for_statement(fr: &oxide_parser::ForStatement<'_>, h: &mut rustc_hash::FxHasher, include_binding_names: bool) {
    if let Some(init) = &fr.init {
        if let Some(expr) = init.as_expression() {
            expression::hash_expression(expr, h, include_binding_names);
        } else if let ForStatementInit::VariableDeclaration(decl) = init {
            hash_variable_declaration(decl, h, include_binding_names);
        }
    }
    if let Some(test) = &fr.test {
        expression::hash_expression(test, h, include_binding_names);
    }
    if let Some(update) = &fr.update {
        expression::hash_expression(update, h, include_binding_names);
    }
    hash_statement(&fr.body, h, include_binding_names);
}

fn hash_function_declaration(fd: &Function<'_>, h: &mut rustc_hash::FxHasher, include_binding_names: bool) {
    fd.r#async.hash(h);
    fd.generator.hash(h);
    // 函数声明名是编译产物的一部分（提升与声明语义依赖它），两种哈希粒度下
    // 均计入，不受 `include_binding_names` 控制；两个分支因此同形。
    if include_binding_names {
        if let Some(id) = &fd.id {
            id.name.as_str().hash(h);
        }
    } else if let Some(id) = &fd.id {
        id.name.as_str().hash(h);
    }
    (fd.params.items.len() as u32).hash(h);
    for param in &fd.params.items {
        if include_binding_names {
            hash_binding_pattern(&param.pattern, h);
        }
        // 参数默认值表达式是字节码依赖（发射时求值入池），两种粒度下均计入。
        if let Some(init) = &param.initializer {
            expression::hash_expression(init, h, include_binding_names);
        }
    }
    if let Some(body) = &fd.body {
        hash_function_body(body, h, include_binding_names);
    }
}

fn hash_class(class: &Class<'_>, h: &mut rustc_hash::FxHasher, include_binding_names: bool) {
    // 类名与函数声明名同理，是编译产物物化名，两种哈希粒度下恒计入。
    if let Some(id) = &class.id {
        id.name.as_str().hash(h);
    }
    class.super_class.is_some().hash(h);
    if let Some(super_class) = &class.super_class {
        expression::hash_expression(super_class, h, include_binding_names);
    }
    for element in &class.body.body {
        class::hash_class_element(element, h, include_binding_names);
    }
}

fn hash_declaration(decl: &Declaration<'_>, h: &mut rustc_hash::FxHasher, include_binding_names: bool) {
    match decl {
        Declaration::VariableDeclaration(vd) => hash_variable_declaration(vd, h, include_binding_names),
        Declaration::FunctionDeclaration(fd) => hash_function_declaration(fd, h, include_binding_names),
        Declaration::ClassDeclaration(class) => hash_class(class, h, include_binding_names),
        _ => {}
    }
}

fn hash_module_export_name(name: &ModuleExportName<'_>, h: &mut rustc_hash::FxHasher) {
    match name {
        ModuleExportName::IdentifierName(ident) => ident.name.as_str().hash(h),
        ModuleExportName::IdentifierReference(ident) => ident.name.as_str().hash(h),
        ModuleExportName::StringLiteral(s) => s.value.hash(h),
    }
}

fn hash_for_statement_left(left: &ForStatementLeft<'_>, h: &mut rustc_hash::FxHasher, include_binding_names: bool) {
    std::mem::discriminant(left).hash(h);
    match left {
        ForStatementLeft::VariableDeclaration(decl) => {
            hash_variable_declaration(decl, h, include_binding_names);
        }
        // 解构赋值头与赋值目标同构，分派到共享助手。
        ForStatementLeft::ArrayAssignmentTarget(ap) => {
            target::hash_array_assignment_target(ap, h, include_binding_names);
        }
        ForStatementLeft::ObjectAssignmentTarget(op) => {
            target::hash_object_assignment_target(op, h, include_binding_names);
        }
        // 简单目标（标识符/成员/TS 断言）走既有分派。
        _ => {
            if let Some(simple) = left.as_simple_assignment_target() {
                target::hash_simple_assignment_target(simple, h, include_binding_names);
            }
        }
    }
}

fn hash_try_statement(ts: &oxide_parser::TryStatement<'_>, h: &mut rustc_hash::FxHasher, include_binding_names: bool) {
    for s in &ts.block.body {
        hash_statement(s, h, include_binding_names);
    }
    // try 块体结束哨兵：与块语句同理，标记语句列表边界防同键异码。
    0xFFu8.hash(h);
    if let Some(catch) = &ts.handler {
        // catch 参数标识名与函数/类名同理，两种哈希粒度下恒计入；解构形态
        // 不贡献哈希，故两个分支各模式走到同一结论。
        if let Some(param) = &catch.param {
            if include_binding_names {
                hash_binding_pattern(&param.pattern, h);
            } else if let oxide_parser::BindingPattern::BindingIdentifier(bi) = &param.pattern {
                bi.name.as_str().hash(h);
            }
        }
        for s in &catch.body.body {
            hash_statement(s, h, include_binding_names);
        }
        // catch 块体结束哨兵。
        0xFFu8.hash(h);
    }
    if let Some(finally) = &ts.finalizer {
        for s in &finally.body {
            hash_statement(s, h, include_binding_names);
        }
        // finally 块体结束哨兵。
        0xFFu8.hash(h);
    }
}
