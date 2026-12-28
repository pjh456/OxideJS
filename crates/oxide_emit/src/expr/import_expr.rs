//! `import()` 动态导入表达式 emit。
//!
//! 说明符求值落寄存器，模块基准目录（module_path 父目录）烤成字符串常量，
//! `__dynamicImport` 经 LOAD_GLOBAL 现物化后 CALL_NATIVE：VM 侧解析路径、
//! 读文件、编译求值并装配 Promise capability。ToString 强转失败与加载失败
//! 均转 Promise 拒绝，不抛同步异常。phase 与 attributes 留后续轮次。

use crate::expr::call::pack_arg_regs;
use crate::{CompileCtx, Emitter};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::ImportExpression;
use std::path::Path;

impl Emitter {
    /// `import(spec)` 表达式 emit：求值说明符，调 `__dynamicImport(spec, base_dir)`
    /// 取 Promise。
    ///
    /// # 边界与前提
    /// - base_dir 取模块规范路径父目录；script 上下文（无 module_path）为空串，
    ///   相对说明符按当前目录解析。
    /// - callee 经 LOAD_GLOBAL 现物化到临时 vreg，不走 builtin 镜像槽：嵌套函数帧
    ///   继承镜像槽的高位 vreg，RegAlloc 不为其映射，记录回写时被丢弃，CALL_NATIVE
    ///   拿到 undefined（同 `import.meta` 的处理）。
    ///
    /// # 副作用
    /// - 分配说明符、base_dir、callee、this 与结果寄存器；发 LOAD_GLOBAL、
    ///   CALL_NATIVE 与 LOAD_VAR 取回结果。
    pub(crate) fn emit_import_expression(
        &self, ie: &ImportExpression, ctx: &mut CompileCtx,
    ) -> Result<u32, CompileError> {
        let spec_reg = self.emit_expression(&ie.source, ctx)?;
        let base_dir = ctx
            .module_path
            .as_deref()
            .and_then(|p| Path::new(p).parent())
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let base_dir_reg = self.load_string_const(&base_dir, ctx);
        let callee_reg = ctx.alloc_reg();
        let key_idx = ctx.add_constant(Constant::String("__dynamicImport".to_string()));
        ctx.inst(Inst::new(
            OpCode::LOAD_GLOBAL,
            Operand::Reg(callee_reg),
            Operand::Const(key_idx),
            Operand::None,
        ));
        let this_reg = ctx.alloc_reg();
        let undef_idx = ctx.add_constant(Constant::Undefined);
        ctx.inst(Inst::load_const(Operand::Reg(this_reg), undef_idx));
        let mut packed = [spec_reg, base_dir_reg];
        let first_arg_reg = pack_arg_regs(&mut packed, ctx);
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
}
