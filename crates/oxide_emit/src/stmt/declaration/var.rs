//! var/let/const 声明语句 emit：声明 + 初始化表达式，处理提升与解构 pattern。

use crate::{CompileCtx, Emitter};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::{
    BindingPattern, ForStatementInit, ForStatementLeft, Statement, VariableDeclaration, VariableDeclarationKind,
};

impl Emitter {
    pub(crate) fn emit_variable_declaration_statement(
        &self, stmt: &Statement, ctx: &mut CompileCtx,
    ) -> Result<Option<u32>, CompileError> {
        let Statement::VariableDeclaration(decl) = stmt else {
            return Ok(None);
        };
        self.emit_variable_declaration(decl, ctx)
    }

    /// 变量声明本体：供 export 声明复用（导出声明需先按普通声明 emit，再就地注册导出值）。
    /// 变量声明语句完成值按规范为空记录（对外 undefined），不回填结果寄存器。
    pub(crate) fn emit_variable_declaration(
        &self, decl: &VariableDeclaration, ctx: &mut CompileCtx,
    ) -> Result<Option<u32>, CompileError> {
        // 循环体内的块级 let/const 声明每迭代重执行：被捕获绑定每迭代实例化新
        // cell，本迭代闭包捕获新 cell、旧闭包保留旧值。var 是规范单绑定，
        // 保持原位更新；函数体/嵌套块经子 ctx 进入时循环栈为空，不命中。
        let reexec = !matches!(decl.kind, VariableDeclarationKind::Var) && !ctx.labels.loop_stack.is_empty();
        for d in &decl.declarations {
            let is_const = matches!(decl.kind, VariableDeclarationKind::Const);
            if is_const && d.init.is_none() {
                return Err(CompileError::Unsupported {
                    detail: "const declaration must have an initializer".into(),
                });
            }
            if let Some(init) = &d.init {
                let val_reg = self.emit_expression(init, ctx)?;
                self.emit_binding_pattern(&d.id, val_reg, decl.kind, reexec, ctx)?;
                if let BindingPattern::BindingIdentifier(bi) = &d.id {
                    if crate::is_anonymous_function_definition(init) {
                        if let Some(sub_mod) = ctx.nested.last_mut() {
                            if sub_mod.function_name.is_none() {
                                sub_mod.function_name = Some(bi.name.to_string());
                            }
                        }
                    }
                }
                // using/await using 声明登记：把资源值压入 VM 释放栈（释放时机由
                // 作用域出口点决定，本指令只登记）。
                self.emit_dispose_register(val_reg, decl.kind, ctx);
            } else {
                let BindingPattern::BindingIdentifier(bi) = &d.id else {
                    return Err(CompileError::Unsupported {
                        detail: "destructuring declaration requires an initializer".into(),
                    });
                };
                let idx = ctx.add_constant(Constant::Undefined);
                let tmp = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(tmp), idx));
                let var_reg = ctx.alloc_reg();
                // 无初始化 var 是纯声明而非赋值：绑定已预先存在（提升引用或先前写入）
                // 时保留槽值，仅首次声明把 undefined 物化进槽。
                let (target_reg, already_bound) = if matches!(decl.kind, VariableDeclarationKind::Var) {
                    match ctx.declare(bi.name.as_str(), var_reg, decl.kind) {
                        Ok(()) => (var_reg, false),
                        Err(_) => (ctx.lookup(bi.name.as_str()).unwrap_or(var_reg), true),
                    }
                } else {
                    // let/const 无初始化器：复用本块预声明槽位，否则新声明
                    // （for 头等未预声明路径）。
                    let target = if let Some(reg) = ctx.scopes.symbols.consume_predeclared_slot(bi.name.as_str()) {
                        reg
                    } else {
                        let r = ctx.alloc_reg();
                        ctx.declare(bi.name.as_str(), r, decl.kind)?;
                        r
                    };
                    (target, false)
                };
                if let Some(cell_idx) = ctx.resolve_bind_cell_idx(bi.name.as_str()) {
                    // 被捕获绑定的 cell 在函数入口已实例化（undefined）；声明语句
                    // 不赋值，仅首次声明刷新初值，已绑定的 cell 保留现值。
                    if !already_bound {
                        // 重执行迭代取新 cell，与 with-init 臂同一门控：块入口每迭代
                        // TDZ 占位已建时原位更新，防孤儿化声明前创建的闭包。
                        let op = if reexec && !ctx.bindings.per_iter_predeclared_cells.contains(&cell_idx) {
                            OpCode::MAKE_CELL_FRESH
                        } else {
                            OpCode::MAKE_CELL
                        };
                        ctx.inst(Inst::new(op, Operand::Reg(tmp), Operand::Imm(cell_idx as u16), Operand::None));
                    }
                } else if !already_bound {
                    ctx.inst(Inst::new(OpCode::STORE_VAR, Operand::Reg(target_reg), Operand::Reg(tmp), Operand::None));
                }
                // 无初始化器词法绑定的声明点：预声明占位登记了未初始化标记，此处经
                // 普通镜像写完成初始化（值仍为 undefined）。非镜像名字不命中
                // （与 emit_global_lex_mirror_write 同守卫：仅宿主脚本顶层词法）。
                self.emit_global_lex_mirror_write(bi.name.as_str(), tmp, ctx);
                ctx.init_var(bi.name.as_str());
            }
        }
        Ok(None)
    }

    /// 递归扫描语句列表是否含 using/await using 声明（含嵌套复合语句，不进入
    /// 函数/类体——那是独立作用域，其 using 声明不属本作用域）。释放作用域的
    /// mark/pop 仅在有资源声明时发射：无 using 的作用域若发 mark/pop，其早退
    /// （return/break/continue/throw）跳过 POP 会留下未配对水位，错乱外层作用域
    /// 的 mark/pop 对齐。
    pub(crate) fn scope_contains_using(stmts: &[Statement]) -> bool {
        stmts.iter().any(Self::statement_contains_using)
    }

    pub(crate) fn statement_contains_using(stmt: &Statement) -> bool {
        match stmt {
            Statement::VariableDeclaration(decl) => {
                matches!(decl.kind, VariableDeclarationKind::Using | VariableDeclarationKind::AwaitUsing)
            }
            Statement::BlockStatement(block) => Self::scope_contains_using(&block.body),
            Statement::IfStatement(if_) => {
                Self::statement_contains_using(&if_.consequent)
                    || if_.alternate.as_ref().is_some_and(|s| Self::statement_contains_using(s))
            }
            Statement::WhileStatement(while_) => Self::statement_contains_using(&while_.body),
            Statement::DoWhileStatement(do_) => Self::statement_contains_using(&do_.body),
            Statement::ForStatement(for_) => Self::statement_contains_using(&for_.body),
            Statement::ForOfStatement(for_) => Self::statement_contains_using(&for_.body),
            Statement::ForInStatement(for_) => Self::statement_contains_using(&for_.body),
            Statement::LabeledStatement(labeled) => Self::statement_contains_using(&labeled.body),
            Statement::WithStatement(with_) => Self::statement_contains_using(&with_.body),
            Statement::SwitchStatement(switch_) => {
                switch_.cases.iter().any(|case| Self::scope_contains_using(&case.consequent))
            }
            Statement::TryStatement(try_) => {
                Self::scope_contains_using(&try_.block.body)
                    || try_
                        .handler
                        .as_deref()
                        .is_some_and(|h| Self::scope_contains_using(&h.body.body))
                    || try_.finalizer.as_deref().is_some_and(|f| Self::scope_contains_using(&f.body))
            }
            // 函数/类声明是独立作用域，其 using 声明不属本作用域；其余语句无嵌套。
            _ => false,
        }
    }

    /// using/await using 声明登记释放栈：把资源值（val_reg）压入释放栈。非
    /// using/await using 声明不登记。a 槽为释放提示（0 = 同步、1 = 异步）。
    pub(crate) fn emit_dispose_register(&self, val_reg: u32, kind: VariableDeclarationKind, ctx: &mut CompileCtx) {
        if !matches!(kind, VariableDeclarationKind::Using | VariableDeclarationKind::AwaitUsing) {
            return;
        }
        let hint = u16::from(matches!(kind, VariableDeclarationKind::AwaitUsing));
        ctx.inst(Inst::new(
            OpCode::DISPOSE_REGISTER,
            Operand::Reg(val_reg),
            Operand::Imm(hint),
            Operand::None,
        ));
    }

    /// C 风格 for 头是否含 using 声明（init 为 using/await using 变量声明）。
    pub(crate) fn for_init_contains_using(init: &Option<ForStatementInit>) -> bool {
        matches!(
            init,
            Some(ForStatementInit::VariableDeclaration(decl))
                if matches!(
                    decl.kind,
                    VariableDeclarationKind::Using | VariableDeclarationKind::AwaitUsing
                )
        )
    }

    /// for-of/for-in 左侧是否含 using 声明（头为 using/await using 变量声明）。
    pub(crate) fn for_left_contains_using(left: &ForStatementLeft) -> bool {
        matches!(
            left,
            ForStatementLeft::VariableDeclaration(decl)
                if matches!(
                    decl.kind,
                    VariableDeclarationKind::Using | VariableDeclarationKind::AwaitUsing
                )
        )
    }
}
