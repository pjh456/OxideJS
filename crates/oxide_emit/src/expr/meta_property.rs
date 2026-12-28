//! `new.target` / `import.meta` 元属性表达式 emit。
//!
//! - `new.target` → `LOAD_VAR` 读物理寄存器 255（VM 帧 `saved_new_target`，构造时传
//!   constructor、普通调用传 undefined）。
//! - `import.meta` → 物化模块规范路径常量，调 `__moduleMeta(path)`：按路径懒建
//!   元数据对象并持久化在模块记录（同模块同对象）。非模块上下文报 SyntaxError。

use crate::expr::call::pack_arg_regs;
use crate::{CompileCtx, Emitter};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::MetaProperty;

impl Emitter {
    /// 元属性表达式 emit：`new.target` 读当前构造目标寄存器，`import.meta` 调
    /// `__moduleMeta` 取元数据对象。
    ///
    /// # 边界与前提
    /// - `new.target` 语法上仅出现在函数体内，顶层用法由 oxc 早期错误拦截。
    /// - `import.meta` 需模块规范路径（`CompileCtx::module_path`，工厂入口赋值、
    ///   嵌套函数继承）。oxc 对 unambiguous 目标把 import.meta 解析为模块语法，
    ///   script 臂与直接 eval 字符串均落非模块上下文，由本处 SyntaxError 兜底。
    ///
    /// # 副作用
    /// - 分配结果寄存器（`ctx.alloc_reg`）；`import.meta` 另发路径常量装载、
    ///   `__moduleMeta` 的 LOAD_GLOBAL 物化与 CALL_NATIVE。
    pub(crate) fn emit_meta_property_expression(
        &self, mp: &MetaProperty, ctx: &mut CompileCtx,
    ) -> Result<u32, CompileError> {
        if mp.meta.name == "new" && mp.property.name == "target" {
            let r = ctx.alloc_reg();
            ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(r), Operand::NewTarget, Operand::None));
            return Ok(r);
        }

        // import.meta：物化规范路径常量，调 __moduleMeta(path) 取按路径缓存的元数据对象。
        // callee 经 LOAD_GLOBAL 现物化到临时 vreg，不走 builtin 镜像槽：嵌套函数帧继承
        // 镜像槽的高位 vreg，RegAlloc 不为其映射，记录回写时被丢弃，CALL_NATIVE 拿到
        // undefined；临时 vreg 随帧装载且必被 RegAlloc 映射。
        let path = ctx.module_path.clone().ok_or_else(|| CompileError::Unsupported {
            detail: "SyntaxError: cannot use import.meta outside a module".into(),
        })?;
        let path_reg = self.load_string_const(&path, ctx);
        let callee_reg = ctx.alloc_reg();
        let key_idx = ctx.add_constant(Constant::String("__moduleMeta".to_string()));
        ctx.inst(Inst::new(
            OpCode::LOAD_GLOBAL,
            Operand::Reg(callee_reg),
            Operand::Const(key_idx),
            Operand::None,
        ));
        let this_reg = ctx.alloc_reg();
        let undef_idx = ctx.add_constant(Constant::Undefined);
        ctx.inst(Inst::load_const(Operand::Reg(this_reg), undef_idx));
        let mut packed = [path_reg];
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
