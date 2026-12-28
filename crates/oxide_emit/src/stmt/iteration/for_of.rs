//! for-of 与 for-await-of 语句 emit。
//!
//! 同步 for-of 用 FOR_OF_* 指令；`for await` 用 FOR_AWAIT_OF_*：初始化取异步
//! 迭代器（缺失 `@@asyncIterator` 时回退 AsyncFromSyncIterator），每步
//! `next()` 结果经 `AWAIT` 挂起后检查 done。体内 await 语义由 `AWAIT` 指令
//! 原生提供（每次迭代都 await）。

use crate::{CompileCtx, Emitter};
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::{ForOfStatement, ForStatementLeft, Statement, VariableDeclarationKind};

impl Emitter {
    pub(crate) fn emit_for_of_statement(
        &self, stmt: &Statement, ctx: &mut CompileCtx,
    ) -> Result<Option<u32>, CompileError> {
        let Statement::ForOfStatement(fo) = stmt else {
            return Ok(None);
        };
        if fo.r#await {
            return self.emit_for_await_of_statement(fo, ctx);
        }
        self.emit_sync_for_of_statement(fo, ctx)
    }

    fn emit_sync_for_of_statement(
        &self, fo: &ForOfStatement, ctx: &mut CompileCtx,
    ) -> Result<Option<u32>, CompileError> {
        ctx.push_scope();
        let start_label = ctx.next_label_id();
        let end_label = ctx.next_label_id();
        // 词法头 TDZ 环境：右值区头名绑定未初始化 cell，右值区求值后切到
        // 每迭代 fresh cell，体发射后恢复捕获映射（同 for-in 覆盖）。
        let mut head_env = self
            .collect_for_head_lexical_names(&fo.left)
            .map(|names| {
                // for-of 全头名保留（无撤出覆盖），保留集填全头名供头名回填门控。
                ctx.decl.for_head_keep.extend(names.iter().cloned());
                self.begin_for_head_env(names, ctx)
            })
            .transpose()?;
        let iter_src_reg = self.emit_expression(&fo.right, ctx)?;
        if let Some(env) = &mut head_env {
            self.switch_for_head_env_to_body(env, ctx);
        }
        ctx.inst(Inst::new(OpCode::FOR_OF_INIT, Operand::None, Operand::Reg(iter_src_reg), Operand::None));
        // 开环先于循环头标签落位：出口结果寄存器的 undefined 初始化须落在回边
        // 外（入口执行一次），否则每迭代重置、末迭代出口读 undefined。
        let v_reg = ctx.push_loop(end_label, start_label, crate::emit_ctx::LoopKind::ForOf);
        let n_labeled = ctx.take_pending_loop_labels(end_label, start_label, v_reg);
        ctx.labels.set_label_pos(start_label, ctx.insts.len());
        let has_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::FOR_OF_DONE, Operand::Reg(has_reg), Operand::None, Operand::None));
        ctx.inst(Inst::jmp_if_false(has_reg, end_label));
        let val_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::FOR_OF_NEXT, Operand::Reg(val_reg), Operand::None, Operand::None));
        // for-of 每迭代独立环境（规范 iterationEnv）：仅当头/体含 using 声明时
        // 本迭代 mark/pop，迭代器关闭（FOR_OF_CLOSE）与释放互不干扰。
        let has_using = Self::for_left_contains_using(&fo.left) || Self::statement_contains_using(&fo.body);
        if has_using {
            ctx.emit_dispose_mark();
        }
        self.emit_for_of_left_assignment(&fo.left, val_reg, ctx)?;
        let body_result = self.emit_statement(&fo.body, ctx)?;
        // 本迭代正常完成回写（回写点在 `jmp start` 前：体内 continue 绕过本点
        // 直达循环头，不覆写本迭代累积值）。
        if let Some(r) = body_result {
            ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(v_reg), Operand::Reg(r), Operand::None));
        }
        if let Some(env) = head_env {
            self.restore_for_head_env(env, ctx);
        }
        // 本迭代正常完成：逆序释放本迭代声明的资源。
        if has_using {
            ctx.emit_dispose_pop();
        }
        ctx.inst(Inst::jmp(start_label));
        ctx.labels.set_label_pos(end_label, ctx.insts.len());
        ctx.inst(Inst::new(OpCode::FOR_OF_CLOSE, Operand::None, Operand::None, Operand::None));
        ctx.pop_label_scopes(n_labeled);
        ctx.pop_loop();
        ctx.pop_scope();
        // 循环完成值 = 出口结果寄存器：入口 undefined、体正常完成每迭代覆写、
        // break/continue 携值写入（空携值不写，保持既有累积值）。
        Ok(Some(v_reg))
    }

    /// for-await-of：异步迭代器协议遍历，每步经 `AWAIT` 挂起等待 next() 结果。
    ///
    /// 指令序列：INIT 取异步迭代器 → 循环顶 NEXT 调 next() 写 promise → `AWAIT`
    /// 挂起（恢复值经 reg 0 交付）→ LOAD_VAR 拷贝为结果对象 → DONE 检查 done →
    /// FOR_OF_NEXT 读 value → 绑定左侧 → 循环体 → CLOSE 异步收尾。
    fn emit_for_await_of_statement(
        &self, fo: &ForOfStatement, ctx: &mut CompileCtx,
    ) -> Result<Option<u32>, CompileError> {
        ctx.push_scope();
        let start_label = ctx.next_label_id();
        let end_label = ctx.next_label_id();
        // 词法头 TDZ 环境：同同步 for-of（右值区未初始化 cell → 体区 fresh cell）。
        let mut head_env = self
            .collect_for_head_lexical_names(&fo.left)
            .map(|names| {
                // for-await-of 全头名保留（无撤出覆盖），保留集填全头名供头名回填门控。
                ctx.decl.for_head_keep.extend(names.iter().cloned());
                self.begin_for_head_env(names, ctx)
            })
            .transpose()?;
        let iter_src_reg = self.emit_expression(&fo.right, ctx)?;
        if let Some(env) = &mut head_env {
            self.switch_for_head_env_to_body(env, ctx);
        }
        ctx.inst(Inst::new(
            OpCode::FOR_AWAIT_OF_INIT,
            Operand::None,
            Operand::Reg(iter_src_reg),
            Operand::None,
        ));
        // 开环先于循环头标签落位：出口结果寄存器的 undefined 初始化须落在回边
        // 外（入口执行一次），否则每迭代重置、末迭代出口读 undefined。
        let v_reg = ctx.push_loop(end_label, start_label, crate::emit_ctx::LoopKind::ForAwaitOf);
        let n_labeled = ctx.take_pending_loop_labels(end_label, start_label, v_reg);
        ctx.labels.set_label_pos(start_label, ctx.insts.len());
        let next_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::FOR_AWAIT_OF_NEXT, Operand::Reg(next_reg), Operand::None, Operand::None));
        ctx.inst(Inst::await_expr(Operand::Reg(next_reg)));
        let result_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(result_reg), Operand::None, Operand::None));
        let has_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(
            OpCode::FOR_AWAIT_OF_DONE,
            Operand::Reg(has_reg),
            Operand::Reg(result_reg),
            Operand::None,
        ));
        ctx.inst(Inst::jmp_if_false(has_reg, end_label));
        let val_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::FOR_OF_NEXT, Operand::Reg(val_reg), Operand::None, Operand::None));
        // for-await-of 同同步 for-of：每迭代独立环境，仅当头/体含 using 声明时
        // 本迭代 mark/pop。
        let has_using = Self::for_left_contains_using(&fo.left) || Self::statement_contains_using(&fo.body);
        if has_using {
            ctx.emit_dispose_mark();
        }
        self.emit_for_of_left_assignment(&fo.left, val_reg, ctx)?;
        let body_result = self.emit_statement(&fo.body, ctx)?;
        // 本迭代正常完成回写（回写点在 `jmp start` 前：体内 continue 绕过本点
        // 直达循环头，不覆写本迭代累积值）。
        if let Some(r) = body_result {
            ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(v_reg), Operand::Reg(r), Operand::None));
        }
        if let Some(env) = head_env {
            self.restore_for_head_env(env, ctx);
        }
        // 本迭代正常完成：逆序释放本迭代声明的资源。
        if has_using {
            ctx.emit_dispose_pop();
        }
        ctx.inst(Inst::jmp(start_label));
        ctx.labels.set_label_pos(end_label, ctx.insts.len());
        ctx.inst(Inst::new(OpCode::FOR_AWAIT_OF_CLOSE, Operand::None, Operand::None, Operand::None));
        ctx.pop_label_scopes(n_labeled);
        ctx.pop_loop();
        ctx.pop_scope();
        // 循环完成值 = 出口结果寄存器：入口 undefined、体正常完成每迭代覆写、
        // break/continue 携值写入（空携值不写，保持既有累积值）。
        Ok(Some(v_reg))
    }

    /// for-of/for-await-of 左侧绑定：把当前迭代值 `val_reg` 写入声明/赋值目标。
    /// let/const 声明对被捕获绑定用 fresh cell（每迭代新 cell，规范 per-iteration 绑定）；
    /// var 保持单绑定。非声明左值（标识符、成员、解构）统一走 `emit_for_left_target`：
    /// 标识符写继承统一写链，成员对象与键每迭代重求值（PutValue）。
    fn emit_for_of_left_assignment(
        &self, left: &ForStatementLeft, val_reg: u32, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        match left {
            ForStatementLeft::VariableDeclaration(decl) => {
                let fresh_cell = !matches!(decl.kind, VariableDeclarationKind::Var);
                for d in &decl.declarations {
                    self.emit_binding_pattern(&d.id, val_reg, decl.kind, fresh_cell, ctx)?;
                }
                // using/await using 头声明登记释放栈（资源值即本迭代值）。
                self.emit_dispose_register(val_reg, decl.kind, ctx);
            }
            _ => self.emit_for_left_target(left, val_reg, ctx)?,
        }
        Ok(())
    }
}
