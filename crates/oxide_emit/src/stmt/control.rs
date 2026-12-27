//! 控制流语句 emit：`if` 条件分支（含 else）与域分发 `emit_control_domain`。

use crate::{CompileCtx, Emitter};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::Statement;

impl Emitter {
    fn emit_if_statement(&self, stmt: &Statement, ctx: &mut CompileCtx) -> Result<Option<u32>, CompileError> {
        let Statement::IfStatement(ifs) = stmt else {
            return Ok(None);
        };
        let else_label = ctx.next_label_id();
        let end_label = ctx.next_label_id();

        let test_reg = self.emit_expression(&ifs.test, ctx)?;

        ctx.inst(Inst::jmp_if_false(test_reg, else_label));

        // if 支臂是 `UpdateEmpty(_, undefined)` 站点：压边界帧，支臂内空体
        // break/continue 穿越时携值物化 undefined。
        ctx.push_completion_boundary();
        let cons_reg = self.emit_statement(&ifs.consequent, ctx)?;
        ctx.pop_completion_boundary();
        let result_reg = ctx.alloc_reg();
        if let Some(r) = cons_reg {
            ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(result_reg), Operand::Reg(r), Operand::None));
        } else {
            let undef_idx = ctx.add_constant(Constant::Undefined);
            ctx.inst(Inst::load_const(Operand::Reg(result_reg), undef_idx));
        }

        // 真支无条件跳末尾，无 else 时防穿落假支。
        ctx.inst(Inst::jmp(end_label));

        ctx.labels.set_label_pos(else_label, ctx.insts.len());
        if let Some(alt) = &ifs.alternate {
            ctx.push_completion_boundary();
            let alt_reg = self.emit_statement(alt, ctx)?;
            ctx.pop_completion_boundary();
            if let Some(r) = alt_reg {
                ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(result_reg), Operand::Reg(r), Operand::None));
            } else {
                let undef_idx = ctx.add_constant(Constant::Undefined);
                ctx.inst(Inst::load_const(Operand::Reg(result_reg), undef_idx));
            }
        } else {
            // 无 else 的假支显式写 undefined：完成值在所有路径都有定义，
            // 不依赖寄存器文件初始值，防物理槽别名泄漏前值。
            let undef_idx = ctx.add_constant(Constant::Undefined);
            ctx.inst(Inst::load_const(Operand::Reg(result_reg), undef_idx));
        }

        ctx.labels.set_label_pos(end_label, ctx.insts.len());

        Ok(Some(result_reg))
    }

    pub(crate) fn emit_control_domain(
        &self, stmt: &Statement, ctx: &mut CompileCtx,
    ) -> Result<Option<u32>, CompileError> {
        match stmt {
            Statement::IfStatement(_) => self.emit_if_statement(stmt, ctx),
            _ => Ok(None),
        }
    }
}
