//! with 语句 emit：求值对象压入 with 作用域栈，动态解析体内自由标识符。
//!
//! with 自身不创建声明式作用域；body 为块时由块语句建立块作用域，
//! 块内 let/const/函数声明优先于 with 对象属性（对象环境在块环境外层）。

use crate::{CompileCtx, Emitter};
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::Statement;

impl Emitter {
    fn emit_with_statement(&self, stmt: &Statement, ctx: &mut CompileCtx) -> Result<Option<u32>, CompileError> {
        let Statement::WithStatement(with) = stmt else {
            return Ok(None);
        };

        // 求值 with 对象并 ToObject（对象环境记录要求）。
        let obj_reg = self.emit_expression(&with.object, ctx)?;
        ctx.inst(Inst::new(OpCode::TO_OBJECT, Operand::Reg(obj_reg), Operand::None, Operand::None));
        // 把 ToObject 后的对象物化进本帧一个环境 cell：闭包捕获 with 环境时
        // 经 upvalue 指同一 cell，对象寿命随闭包延长（与规范一致）。循环体内
        // with 重入发替换式 MAKE_CELL_FRESH（每轮独立对象环境，与循环词法头
        // 绑定同形）：跨迭代旧闭包经 upvalue 仍指旧 cell，见旧对象；原位
        // MAKE_CELL 会让旧闭包观察到本轮新对象，偏离规范。
        let cell_idx = ctx.alloc_cell_idx();
        ctx.inst(Inst::new(
            OpCode::MAKE_CELL_FRESH,
            Operand::Reg(obj_reg),
            Operand::Imm(cell_idx as u16),
            Operand::None,
        ));
        // 压入动态作用域栈，body 编译完成后弹出。
        ctx.push_with(obj_reg, cell_idx, ctx.scopes.symbols.scopes.len());
        // with 体是 `UpdateEmpty(_, undefined)` 站点：压边界帧，体内空体
        // break/continue 穿越时携值物化 undefined。
        ctx.push_completion_boundary();
        let body_result = self.emit_statement(&with.body, ctx)?;
        ctx.pop_completion_boundary();
        ctx.pop_with();
        // with 完成值 = 体完成值；体为空（空完成）时按规范物化 undefined 作为带值
        // 完成返回，不沿用 with 前的值。
        let result = match body_result {
            Some(r) => r,
            None => self.emit_undefined(ctx),
        };
        Ok(Some(result))
    }

    pub(crate) fn emit_with_domain(&self, stmt: &Statement, ctx: &mut CompileCtx) -> Result<Option<u32>, CompileError> {
        match stmt {
            Statement::WithStatement(_) => self.emit_with_statement(stmt, ctx),
            _ => Ok(None),
        }
    }
}
