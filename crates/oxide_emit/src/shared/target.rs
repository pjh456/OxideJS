//! 赋值目标统一表示：标识符与静态、计算、私有、super 成员目标。
//! 成员目标在 `build_target_spec` 时求值对象与键并缓存到寄存器（super 先装
//! this，计算键先求对象再求键，副作用各一次），`emit_store` 一次提交，复用
//! 现有指令（IC_SET_PROP / SET_PROP_DYNAMIC / SET_PRIVATE / SUPER_PUT_PROP）。
//! for-of/for-in 的非声明左值经 `emit_for_left_target` 进入同一套构造与提交：
//! 每次调用重求值成员对象与键（每迭代一次，符合 PutValue）。

use crate::{CompileCtx, Emitter};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::{AssignmentTarget, Expression, ForStatementLeft};

/// 赋值目标统一表示。成员目标的 `object_reg`/`key_reg` 是已求值缓存槽；
/// super 目标以 `super_this` 承载 this 寄存器（`object_reg` 为 0 占位，
/// 不发射对象求值）；私有目标带 `brand_reg`/`brand_id` brand 编码。
pub(crate) enum TargetSpec {
    Identifier {
        name: String,
    },
    StaticMember {
        object_reg: u32,
        key_reg: u32,
        super_this: Option<u32>,
    },
    ComputedMember {
        object_reg: u32,
        key_reg: u32,
        super_this: Option<u32>,
    },
    PrivateMember {
        object_reg: u32,
        key_reg: u32,
        brand_reg: u32,
        brand_id: u32,
    },
}

impl Emitter {
    /// 从赋值目标构造 `TargetSpec` 并登记求值顺序：super 先装 this
    /// （GetThisBinding），计算键先求对象再求键表达式，私有做 brand 编码。
    pub(crate) fn build_target_spec(
        &self, target: &AssignmentTarget, ctx: &mut CompileCtx,
    ) -> Result<TargetSpec, CompileError> {
        match target {
            AssignmentTarget::AssignmentTargetIdentifier(id) => Ok(TargetSpec::Identifier {
                name: id.name.as_str().to_string(),
            }),
            AssignmentTarget::StaticMemberExpression(member) => {
                self.build_static_member_spec(&member.object, member.property.name.as_str(), ctx)
            }
            AssignmentTarget::ComputedMemberExpression(member) => {
                self.build_computed_member_spec(&member.object, &member.expression, ctx)
            }
            AssignmentTarget::PrivateFieldExpression(member) => {
                self.build_private_member_spec(&member.object, member.field.name.as_str(), ctx)
            }
            _ => Err(CompileError::Unsupported {
                detail: "assignment target not supported".into(),
            }),
        }
    }

    /// 静态成员目标构造：super 先装 this，对象求值，键名入常量池。
    fn build_static_member_spec(
        &self, object: &Expression, key_name: &str, ctx: &mut CompileCtx,
    ) -> Result<TargetSpec, CompileError> {
        let super_this = self.super_target_this(object, ctx)?;
        let object_reg = self.member_object_reg(object, super_this.is_some(), ctx)?;
        let idx = ctx.add_constant(Constant::String(key_name.to_string()));
        let key_reg = ctx.alloc_reg();
        ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
        Ok(TargetSpec::StaticMember {
            object_reg,
            key_reg,
            super_this,
        })
    }

    /// 计算成员目标构造：super 先装 this，先求对象再求键表达式。
    fn build_computed_member_spec(
        &self, object: &Expression, key_expr: &Expression, ctx: &mut CompileCtx,
    ) -> Result<TargetSpec, CompileError> {
        let super_this = self.super_target_this(object, ctx)?;
        let object_reg = self.member_object_reg(object, super_this.is_some(), ctx)?;
        let key_reg = self.emit_expression(key_expr, ctx)?;
        Ok(TargetSpec::ComputedMember {
            object_reg,
            key_reg,
            super_this,
        })
    }

    /// 私有成员目标构造：对象求值后做 brand 编码，brand 检查在写指令
    /// dispatch 执行，先于写发生。
    fn build_private_member_spec(
        &self, object: &Expression, name: &str, ctx: &mut CompileCtx,
    ) -> Result<TargetSpec, CompileError> {
        let object_reg = self.emit_expression(object, ctx)?;
        let (brand_reg, brand_id) = self.private_access_brand(object_reg, name, ctx)?;
        let key_reg = self.emit_private_id_reg(name, ctx)?;
        Ok(TargetSpec::PrivateMember {
            object_reg,
            key_reg,
            brand_reg,
            brand_id,
        })
    }

    /// for-of/for-in 非声明左值入口：ForStatementLeft 继承的 AssignmentTarget
    /// 形态逐形构造目标 spec 经 `emit_store` 提交；数组与对象解构走与
    /// `emit_assign_target` 相同的赋值路径。标识符写继承统一写链（TDZ/const
    /// 守卫、词法镜像与模块写穿）。成员对象与键在每次调用时求值，循环体内
    /// 每迭代一次，符合 PutValue。
    pub(crate) fn emit_for_left_target(
        &self, left: &ForStatementLeft, val_reg: u32, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        match left {
            ForStatementLeft::AssignmentTargetIdentifier(id) => {
                let spec = TargetSpec::Identifier {
                    name: id.name.as_str().to_string(),
                };
                self.emit_store(spec, val_reg, ctx)
            }
            ForStatementLeft::StaticMemberExpression(member) => {
                let spec = self.build_static_member_spec(&member.object, member.property.name.as_str(), ctx)?;
                self.emit_store(spec, val_reg, ctx)
            }
            ForStatementLeft::ComputedMemberExpression(member) => {
                let spec = self.build_computed_member_spec(&member.object, &member.expression, ctx)?;
                self.emit_store(spec, val_reg, ctx)
            }
            ForStatementLeft::PrivateFieldExpression(member) => {
                let spec = self.build_private_member_spec(&member.object, member.field.name.as_str(), ctx)?;
                self.emit_store(spec, val_reg, ctx)
            }
            ForStatementLeft::ArrayAssignmentTarget(ap) => self.emit_array_assignment(ap, val_reg, ctx),
            ForStatementLeft::ObjectAssignmentTarget(op) => self.emit_object_assignment(op, val_reg, ctx),
            _ => Err(CompileError::Unsupported {
                detail: "for left-hand side not supported".into(),
            }),
        }
    }

    /// 提交目标写：标识符走 TDZ/const 守卫与共享写链；静态成员发 IC_SET_PROP；
    /// 计算成员发 SET_PROP_DYNAMIC；私有发 SET_PRIVATE（brand 检查先于写）；
    /// super 发 SUPER_PUT_PROP。
    pub(crate) fn emit_store(&self, spec: TargetSpec, val_reg: u32, ctx: &mut CompileCtx) -> Result<(), CompileError> {
        match spec {
            TargetSpec::Identifier { name } => self.emit_target_identifier_store(&name, val_reg, ctx),
            TargetSpec::StaticMember {
                object_reg,
                key_reg,
                super_this,
            } => {
                match super_this {
                    Some(this_reg) => self.emit_super_put(this_reg, key_reg, val_reg, ctx),
                    None => {
                        ctx.inst(Inst::ic_set(Operand::Reg(object_reg), Operand::Reg(val_reg), Operand::Reg(key_reg)))
                    }
                }
                Ok(())
            }
            TargetSpec::ComputedMember {
                object_reg,
                key_reg,
                super_this,
            } => {
                match super_this {
                    Some(this_reg) => self.emit_super_put(this_reg, key_reg, val_reg, ctx),
                    None => ctx.inst(Inst::new(
                        OpCode::SET_PROP_DYNAMIC,
                        Operand::Reg(object_reg),
                        Operand::Reg(key_reg),
                        Operand::Reg(val_reg),
                    )),
                }
                Ok(())
            }
            TargetSpec::PrivateMember {
                object_reg,
                key_reg,
                brand_reg,
                brand_id,
            } => {
                ctx.inst(Inst::set_private(
                    Operand::Reg(object_reg),
                    Operand::Reg(val_reg),
                    Operand::Reg(key_reg),
                    brand_reg,
                    brand_id,
                ));
                Ok(())
            }
        }
    }

    /// super 目标判定：对象为 `super` 时先装载 this（GetThisBinding）。
    fn super_target_this(&self, object: &Expression, ctx: &mut CompileCtx) -> Result<Option<u32>, CompileError> {
        if matches!(object, Expression::Super(_)) {
            Ok(Some(self.emit_super_this(ctx)?))
        } else {
            Ok(None)
        }
    }

    /// 成员对象求值：super 目标的对象是 super，不发射，返回 0 占位。
    fn member_object_reg(
        &self, object: &Expression, is_super: bool, ctx: &mut CompileCtx,
    ) -> Result<u32, CompileError> {
        if is_super {
            Ok(0)
        } else {
            self.emit_expression(object, ctx)
        }
    }

    /// 标识符目标写链：TDZ 写抛 ReferenceError，const 写抛 TypeError（编译期
    /// 拦截）；upvalue 引用走 STORE_UPVALUE；被捕获 cell 走 CELL_SET；其余
    /// 走全局解析（只读内置、顶层 var tier、隐式全局、可写内置、eval 驻留名、
    /// 词法镜像与模块命名空间写穿）。唯一标识符写点：裸赋值、with 回退、
    /// 解构与 for 左值都经本入口。
    pub(crate) fn emit_target_identifier_store(
        &self, name: &str, src_reg: u32, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        self.emit_identifier_tdz_guard(name, ctx)?;
        self.emit_const_write_guard(name, ctx)?;
        self.emit_identifier_store_dispatch(name, src_reg, ctx)
    }

    /// upvalue / 被捕获 cell / 全局（tier、隐式、内置、只读、eval 驻留）分派，
    /// 不含守卫。裸赋值、with 回退、复合/逻辑/自增写回共用。const_flag 与
    /// in_loop_update 在此解析：循环 update 段写寄存器豁免 const，其余走 const 标志。
    pub(crate) fn emit_identifier_store_dispatch(
        &self, name: &str, val_reg: u32, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        let const_flag: u16 = if ctx.lookup_const_flag(name) { 1 } else { 0 };
        let in_loop_update = ctx.bindings.register_update_names.iter().any(|n| n == name);
        // 函数名不可写绑定（sloppy）：put 永不成功，跳过写指令（值照算）。
        // strict 已在 emit_const_write_guard 抛 TypeError（不可达）。
        if !in_loop_update && ctx.lookup_non_writable_flag(name) {
            return Ok(());
        }
        // 循环 update 段：被捕获绑定走寄存器而非 cell（机制见 compile_ctx.rs 的
        // register_update_names 字段文档）。
        if in_loop_update {
            if let Some(reg) = ctx.scopes.symbols.lookup_any(name) {
                if ctx.targets_readonly_builtin(name, reg) && !ctx.is_eval_local_binding(name) {
                    if ctx.is_strict {
                        let _ = self.emit_throw_error("TypeError", "cannot assign to read-only property", ctx);
                    }
                    return Ok(());
                }
                ctx.inst(Inst::new(OpCode::STORE_VAR, Operand::Reg(reg), Operand::Reg(val_reg), Operand::Imm(0)));
                if ctx.targets_writable_builtin(name, reg) && !ctx.is_eval_local_binding(name) {
                    self.emit_global_put_write(name, reg, ctx);
                }
                return Ok(());
            }
        }
        // upvalue 引用：STORE_UPVALUE。带环境 sloppy eval 的 varEnv 驻留名写回调用方
        // 变量环境；const 门先于 cell 写（switch-case 支臂不匹配时声明写回整体跳过）。
        if let Some(uv_idx) = ctx.current_upvalue_captures.iter().position(|u| u.name == name) {
            if ctx.is_eval_env_resident_name(name) {
                self.emit_eval_env_decl_write(name, val_reg, ctx);
            }
            ctx.inst(Inst::new(
                OpCode::STORE_UPVALUE,
                Operand::Imm(const_flag),
                Operand::Reg(val_reg),
                Operand::Imm(uv_idx as u16),
            ));
            self.emit_global_lex_mirror_write(name, val_reg, ctx);
            self.emit_module_write_through(name, val_reg, ctx)?;
            return Ok(());
        }
        // 被捕获 cell：CELL_SET。仅当名字当前可解析为真实词法绑定时才写 cell。
        if let Some((cell_idx, _)) = ctx.visible_cell(name) {
            ctx.inst(Inst::new(
                OpCode::CELL_SET,
                Operand::None,
                Operand::Reg(val_reg),
                Operand::Imm(cell_idx as u16),
            ));
            if ctx.is_eval_env_resident_name(name) {
                self.emit_eval_env_decl_write(name, val_reg, ctx);
            }
            self.emit_global_lex_mirror_write(name, val_reg, ctx);
            self.emit_module_write_through(name, val_reg, ctx)?;
            return Ok(());
        }
        let var_reg = ctx.lookup_or_global(name);
        // 全局不可写内置：sloppy 跳过寄存器写（静默 no-op）；strict 抛 TypeError。
        if ctx.targets_readonly_builtin(name, var_reg) && !ctx.is_eval_local_binding(name) {
            if ctx.is_strict {
                let _ = self.emit_throw_error("TypeError", "cannot assign to read-only property", ctx);
            }
            return Ok(());
        }
        let is_tier = self.is_global_tier_name(ctx, name);
        let is_implicit = ctx.is_implicit_global_reg(var_reg);
        // 顶层已声明 var：写入全局对象属性（顶层 var 的唯一存储）。
        if is_tier {
            self.emit_tier_global_write(name, val_reg, ctx);
            return Ok(());
        }
        ctx.inst(Inst::new(
            OpCode::STORE_VAR,
            Operand::Reg(var_reg),
            Operand::Reg(val_reg),
            Operand::Imm(const_flag),
        ));
        if is_implicit {
            if ctx.is_strict {
                self.emit_strict_undeclared_write(name, var_reg, ctx)?;
            } else {
                self.emit_implicit_global_write(name, val_reg, ctx);
            }
        } else if ctx.targets_writable_builtin(name, var_reg) && !ctx.is_eval_local_binding(name) {
            self.emit_global_put_write(name, var_reg, ctx);
        }
        if ctx.is_eval_env_resident_name(name) && !is_implicit {
            self.emit_eval_env_decl_write(name, val_reg, ctx);
        }
        self.emit_global_lex_mirror_write(name, val_reg, ctx);
        self.emit_module_write_through(name, val_reg, ctx)?;
        Ok(())
    }
}
