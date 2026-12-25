//! 赋值表达式 emit：简单 `=`、复合赋值与解构赋值（数组/对象 pattern）。
//! 函数：`emit_assignment_expression`。

use crate::{CompileCtx, Emitter};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::{AssignmentOperator, Expression};

impl Emitter {
    /// 标识符复合赋值的静态路径：upvalue / 被捕获 cell 走显式读取-运算-写回
    /// （写穿透共享单元），普通槽用 COMPOUND_* 寄存器内 RMW。返回结果寄存器。
    ///
    /// # 边界与前提
    /// - `op` 必须是 COMPOUND_* 族（rd 兼作 lhs 源，a 为 rhs）。
    /// - upvalue / cell 场景忽略 const 语义（共享单元由闭包机制保证）。
    /// - 不可写全局内置槽：值照算（表达式值 = 运算结果）但跳过槽写；strict 抛
    ///   TypeError。局部遮蔽绑定不受影响。
    /// - 求值序：旧值读取先于 RHS 发射（规范：赋值引用解析并取左值，然后才
    ///   求值右侧表达式），RHS 副作用改写同一绑定不影响被运算的旧值。
    fn emit_compound_identifier_static(
        &self, name: &str, op: OpCode, rhs: &Expression, ctx: &mut CompileCtx,
    ) -> Result<u32, String> {
        // const 复合赋值恒抛 TypeError（编译期拦截，值无关）；检查在读旧值之前。
        // 循环 update 段的 let/const 循环变量是 per-iteration 可变绑定，复合写同样合法，豁免。
        if !ctx.bindings.register_update_names.iter().any(|n| n == name) {
            self.emit_const_write_guard(name, ctx)?;
            // 函数名不可写绑定：put 永不成功——sloppy 值照算（表达式值 = 运算结果），
            // 跳过槽写；strict 已在 emit_const_write_guard 抛 TypeError（不可达）。
            if ctx.lookup_non_writable_flag(name) {
                let val_reg = ctx.alloc_reg();
                let uv_idx = ctx.current_upvalue_captures.iter().position(|u| u.name == name);
                if let Some(uv) = uv_idx {
                    ctx.inst(Inst::new(
                        OpCode::LOAD_UPVALUE,
                        Operand::Reg(val_reg),
                        Operand::Imm(uv as u16),
                        Operand::None,
                    ));
                } else if let Some((cell_idx, binding_reg)) = ctx.visible_cell(name) {
                    ctx.inst(Inst::new(
                        OpCode::CELL_GET,
                        Operand::Reg(val_reg),
                        Operand::Reg(binding_reg),
                        Operand::Imm(cell_idx as u16),
                    ));
                } else {
                    let var_reg = ctx.lookup_or_global(name);
                    ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(val_reg), Operand::Reg(var_reg), Operand::None));
                }
                let rhs_reg = self.emit_expression(rhs, ctx)?;
                ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(rhs_reg), Operand::None));
                return Ok(val_reg);
            }
        }
        // 循环 update 段：被捕获绑定走寄存器 RMW——C 风格 for 的 let/const
        // 循环变量每迭代新分配一个 cell，update 写寄存器供其拷入，不污染本迭代
        // 闭包捕获的 cell（机制见 `compile_ctx.rs` 的 `register_update_names` 字段文档）。
        if ctx.bindings.register_update_names.iter().any(|n| n == name) {
            if let Some(reg) = ctx.scopes.symbols.lookup_any(name) {
                if ctx.targets_readonly_builtin(name, reg) {
                    if ctx.is_strict {
                        return self.emit_throw_error("TypeError", "cannot assign to read-only property", ctx);
                    }
                    // 全局不可写内置：值照算（表达式值 = 运算结果），跳过槽写。
                    let val_reg = ctx.alloc_reg();
                    ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(val_reg), Operand::Reg(reg), Operand::None));
                    let rhs_reg = self.emit_expression(rhs, ctx)?;
                    ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(rhs_reg), Operand::None));
                    return Ok(val_reg);
                }
                let rhs_reg = self.emit_expression(rhs, ctx)?;
                ctx.inst(Inst::new(op, Operand::Reg(reg), Operand::Reg(rhs_reg), Operand::None));
                // 可写内置名：RMW 新值同步落全局对象属性。
                if ctx.targets_writable_builtin(name, reg) {
                    self.emit_global_put_write(name, reg, ctx);
                }
                return Ok(reg);
            }
        }
        let uv_idx = ctx.current_upvalue_captures.iter().position(|u| u.name == name);
        let const_flag = if ctx.lookup_const_flag(name) { 1 } else { 0 };
        if let Some(uv) = uv_idx {
            let val_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::LOAD_UPVALUE,
                Operand::Reg(val_reg),
                Operand::Imm(uv as u16),
                Operand::None,
            ));
            let rhs_reg = self.emit_expression(rhs, ctx)?;
            ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(rhs_reg), Operand::None));
            ctx.inst(Inst::new(
                OpCode::STORE_UPVALUE,
                Operand::Imm(const_flag),
                Operand::Reg(val_reg),
                Operand::Imm(uv as u16),
            ));
            // 带环境 sloppy eval 的 varEnv 驻留名复合赋值写回调用方变量环境：
            // upvalue 写已落调用方绑定，环境对象与 overlay 同值同步，与裸赋值
            // 写点同形。外层词法绑定（let/const）经驻留判定排除。
            if ctx.is_eval_env_resident_name(name) {
                self.emit_eval_env_decl_write(name, val_reg, ctx);
            }
            self.emit_global_lex_mirror_write(name, val_reg, ctx);
            self.emit_module_write_through(name, val_reg, ctx)?;
            Ok(val_reg)
        } else if let Some((cell_idx, binding_reg)) = ctx.visible_cell(name) {
            let val_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::CELL_GET,
                Operand::Reg(val_reg),
                Operand::Reg(binding_reg),
                Operand::Imm(cell_idx as u16),
            ));
            let rhs_reg = self.emit_expression(rhs, ctx)?;
            ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(rhs_reg), Operand::None));
            ctx.inst(Inst::new(
                OpCode::CELL_SET,
                Operand::None,
                Operand::Reg(val_reg),
                Operand::Imm(cell_idx as u16),
            ));
            // 带环境 sloppy eval 的 varEnv 驻留名（eval 内闭包捕获的 var/函数
            // 声明）复合赋值写回调用方变量环境：cell 是 eval 帧内真源，overlay
            // 是调用返回后自由读的命中目标，与裸赋值写点同形。
            if ctx.is_eval_env_resident_name(name) {
                self.emit_eval_env_decl_write(name, val_reg, ctx);
            }
            self.emit_global_lex_mirror_write(name, val_reg, ctx);
            self.emit_module_write_through(name, val_reg, ctx)?;
            Ok(val_reg)
        } else {
            let var_reg = ctx.lookup_or_global(name);
            if ctx.targets_readonly_builtin(name, var_reg) {
                // 全局不可写内置槽：strict 抛 TypeError（put 失败）；sloppy 值照算
                // （表达式值 = 运算结果），跳过槽写。
                if ctx.is_strict {
                    return self.emit_throw_error("TypeError", "cannot assign to read-only property", ctx);
                }
                let val_reg = ctx.alloc_reg();
                ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(val_reg), Operand::Reg(var_reg), Operand::None));
                let rhs_reg = self.emit_expression(rhs, ctx)?;
                ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(rhs_reg), Operand::None));
                return Ok(val_reg);
            }
            let is_tier = self.is_global_tier_name(ctx, name);
            let is_implicit = ctx.is_implicit_global_reg(var_reg);
            let is_builtin = ctx.is_builtin(name) && !ctx.is_local_shadowing_builtin(name);
            // RMW 前从全局对象属性取旧值：tier 名（顶层已声明 var）属性缺失按
            // undefined（GetBaseValue 语义，不抛）；已知 builtin 名（非局部遮蔽）
            // 读 A 侧属性，属性缺失（delete 真删后）抛 ReferenceError，与裸读同形
            // ——镜像槽不反映删除，无法自区分缺位与在位 undefined。
            // 隐式全局（未声明名）旧值读是抛错读：复合赋值的赋值引用解析在
            // 读旧值时抛 ReferenceError（未声明引用不可 GetValue，两模式同）。
            if is_tier {
                let key_idx = ctx.add_constant(Constant::String(name.to_string()));
                ctx.inst(Inst::new(
                    OpCode::LOAD_GLOBAL_TYPEOF,
                    Operand::Reg(var_reg),
                    Operand::Const(key_idx),
                    Operand::None,
                ));
            } else if is_implicit || is_builtin {
                // 隐式全局（未声明名）与已知 builtin 名（非局部遮蔽）同形抛错读：
                // 属性缺失（delete 真删后）抛 ReferenceError，与裸读同形。
                let key_idx = ctx.add_constant(Constant::String(name.to_string()));
                ctx.inst(Inst::new(
                    OpCode::LOAD_GLOBAL,
                    Operand::Reg(var_reg),
                    Operand::Const(key_idx),
                    Operand::None,
                ));
            }
            let rhs_reg = self.emit_expression(rhs, ctx)?;
            ctx.inst(Inst::new(op, Operand::Reg(var_reg), Operand::Reg(rhs_reg), Operand::None));
            if is_tier {
                // 顶层已声明 var 复合赋值：新值写入全局对象属性（顶层 var 的唯一存储，
                // 引擎侧不保留镜像副本）。
                self.emit_tier_global_write(name, var_reg, ctx);
            } else if is_implicit {
                if ctx.is_strict {
                    // 严格隐式全局写：运行期 HasProperty 检查，属性缺失抛
                    // ReferenceError（旧值读侧的 getter 副作用可能已删除属性）。
                    let idx = ctx.add_constant(Constant::String(name.to_string()));
                    ctx.inst(Inst::define_global_prop_c_strict(Operand::Reg(var_reg), idx));
                } else {
                    self.emit_implicit_global_write(name, var_reg, ctx);
                }
            } else if ctx.targets_writable_builtin(name, var_reg) {
                // 可写内置名：RMW 新值同步落全局对象属性。
                self.emit_global_put_write(name, var_reg, ctx);
            }
            // 带环境 sloppy eval 的 varEnv 驻留名复合赋值写回调用方变量环境：
            // var_reg 承载运算后的新值，环境对象与 overlay 同步写，与裸赋值写点
            // 同形。未声明名走隐式全局臂，驻留判定经 is_implicit 门排除。
            if ctx.is_eval_env_resident_name(name) && !is_implicit {
                self.emit_eval_env_decl_write(name, var_reg, ctx);
            }
            // 顶层词法双写镜像：RMW 新值同步写镜像，使跨脚本（间接 eval）读经镜像
            // 见当前值。
            self.emit_global_lex_mirror_write(name, var_reg, ctx);
            // live 模块顶层复合赋值同样写穿命名空间条目。
            self.emit_module_write_through(name, var_reg, ctx)?;
            Ok(var_reg)
        }
    }

    /// 复合赋值运算符映射到二元运算指令（super 属性写与计算成员动态路径共用）。
    fn super_compound_op(&self, op: AssignmentOperator) -> Result<OpCode, String> {
        Ok(match op {
            AssignmentOperator::Addition => OpCode::ADD,
            AssignmentOperator::Subtraction => OpCode::SUB,
            AssignmentOperator::Multiplication => OpCode::MUL,
            AssignmentOperator::Division => OpCode::DIV,
            AssignmentOperator::Remainder => OpCode::MOD,
            AssignmentOperator::Exponential => OpCode::COMPOUND_EXP,
            AssignmentOperator::BitwiseAnd => OpCode::BIT_AND,
            AssignmentOperator::BitwiseOR => OpCode::BIT_OR,
            AssignmentOperator::BitwiseXOR => OpCode::BIT_XOR,
            AssignmentOperator::ShiftLeft => OpCode::SHL,
            AssignmentOperator::ShiftRight => OpCode::SHR,
            AssignmentOperator::ShiftRightZeroFill => OpCode::USHR,
            _ => return Err(format!("compound assignment operator {:?} not supported", op)),
        })
    }

    pub(crate) fn emit_assignment_expression(
        &self, assign: &oxide_parser::AssignmentExpression, ctx: &mut CompileCtx,
    ) -> Result<u32, String> {
        if let oxide_parser::AssignmentTarget::StaticMemberExpression(member) = &assign.left {
            // super 属性写：this 先装载（GetThisBinding），键常量装载，后发 SUPER_PUT_PROP
            // （运行期 GetSuperBase 先于 ToPropertyKey，步序与 super 读对齐）。
            if matches!(&member.object, Expression::Super(_)) {
                if assign.operator.to_logical_operator().is_some() {
                    return Err("logical assignment to super property not supported".into());
                }
                let this_reg = self.emit_super_this(ctx)?;
                let prop_name = member.property.name.as_str();
                let idx = ctx.add_constant(Constant::String(prop_name.to_string()));
                let key_reg = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
                if assign.operator != AssignmentOperator::Assign {
                    // 复合赋值：先读旧值（SUPER_GET_PROP），求值 RHS，运算，后写回。
                    let val_reg = ctx.alloc_reg();
                    ctx.inst(Inst::new(
                        OpCode::SUPER_GET_PROP,
                        Operand::Reg(val_reg),
                        Operand::Reg(this_reg),
                        Operand::Reg(key_reg),
                    ));
                    let rhs = self.emit_expression(&assign.right, ctx)?;
                    let op = self.super_compound_op(assign.operator)?;
                    if assign.operator == AssignmentOperator::Exponential {
                        ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(rhs), Operand::None));
                    } else {
                        ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(val_reg), Operand::Reg(rhs)));
                    }
                    self.emit_super_put(this_reg, key_reg, val_reg, ctx);
                    return Ok(val_reg);
                }
                let val_reg = self.emit_expression(&assign.right, ctx)?;
                self.emit_super_put(this_reg, key_reg, val_reg, ctx);
                return Ok(val_reg);
            }
            if let Some(logical_op) = assign.operator.to_logical_operator() {
                let store_label = ctx.next_label_id();
                let end_label = ctx.next_label_id();
                let obj_reg = self.emit_expression(&member.object, ctx)?;
                let prop_name = member.property.name.as_str();
                let idx = ctx.add_constant(Constant::String(prop_name.to_string()));
                let key_reg = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
                let result_reg = ctx.alloc_reg();
                ctx.inst(Inst::new(
                    OpCode::LOAD_VAR,
                    Operand::Reg(result_reg),
                    Operand::Reg(obj_reg),
                    Operand::None,
                ));
                ctx.inst(Inst::ic_get(Operand::Reg(result_reg), Operand::Reg(key_reg)));
                self.emit_logical_assign_test(logical_op, result_reg, store_label, end_label, ctx)?;
                ctx.labels.set_label_pos(store_label, ctx.insts.len());
                let val_reg = self.emit_expression(&assign.right, ctx)?;
                ctx.inst(Inst::ic_set(Operand::Reg(obj_reg), Operand::Reg(val_reg), Operand::Reg(key_reg)));
                ctx.inst(Inst::new(
                    OpCode::LOAD_VAR,
                    Operand::Reg(result_reg),
                    Operand::Reg(val_reg),
                    Operand::None,
                ));
                ctx.labels.set_label_pos(end_label, ctx.insts.len());
                return Ok(result_reg);
            }
            let obj_reg = self.emit_expression(&member.object, ctx)?;
            let prop_name = member.property.name.as_str();
            let idx = ctx.add_constant(Constant::String(prop_name.to_string()));
            let key_reg = ctx.alloc_reg();
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
            if assign.operator != AssignmentOperator::Assign {
                // 复合赋值保规范求值序：先读属性（ic_get）再求值 RHS——RHS 副作用
                // 可能改写同一属性，后求值才能读到旧值。
                let val_reg = ctx.alloc_reg();
                ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(val_reg), Operand::Reg(obj_reg), Operand::None));
                ctx.inst(Inst::ic_get(Operand::Reg(val_reg), Operand::Reg(key_reg)));
                let rhs = self.emit_expression(&assign.right, ctx)?;
                let op = match assign.operator {
                    AssignmentOperator::Addition => OpCode::ADD,
                    AssignmentOperator::Subtraction => OpCode::SUB,
                    AssignmentOperator::Multiplication => OpCode::MUL,
                    AssignmentOperator::Division => OpCode::DIV,
                    AssignmentOperator::Remainder => OpCode::MOD,
                    AssignmentOperator::Exponential => OpCode::COMPOUND_EXP,
                    AssignmentOperator::BitwiseAnd => OpCode::BIT_AND,
                    AssignmentOperator::BitwiseOR => OpCode::BIT_OR,
                    AssignmentOperator::BitwiseXOR => OpCode::BIT_XOR,
                    AssignmentOperator::ShiftLeft => OpCode::SHL,
                    AssignmentOperator::ShiftRight => OpCode::SHR,
                    AssignmentOperator::ShiftRightZeroFill => OpCode::USHR,
                    _ => return Err(format!("compound assignment operator {:?} not supported", assign.operator)),
                };
                if assign.operator == AssignmentOperator::Exponential {
                    // 指数无独立二元指令，COMPOUND_EXP 语义 rd=rd^a：rhs 放 a 操作数槽
                    // （指令的三个操作数槽依次为 rd、a、b，a 槽紧随 rd）。
                    ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(rhs), Operand::None));
                } else {
                    ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(val_reg), Operand::Reg(rhs)));
                }
                ctx.inst(Inst::ic_set(Operand::Reg(obj_reg), Operand::Reg(val_reg), Operand::Reg(key_reg)));
                Ok(val_reg)
            } else {
                let val_reg = self.emit_expression(&assign.right, ctx)?;
                ctx.inst(Inst::ic_set(Operand::Reg(obj_reg), Operand::Reg(val_reg), Operand::Reg(key_reg)));
                Ok(val_reg)
            }
        } else if let oxide_parser::AssignmentTarget::ComputedMemberExpression(member) = &assign.left {
            // super 计算成员写：this 先装载（GetThisBinding），键表达式后求值，
            // 后发 SUPER_PUT_PROP（运行期 GetSuperBase 先于 ToPropertyKey）。
            if matches!(&member.object, Expression::Super(_)) {
                if assign.operator.to_logical_operator().is_some() {
                    return Err("logical assignment to super property not supported".into());
                }
                let this_reg = self.emit_super_this(ctx)?;
                let key_reg = self.emit_expression(&member.expression, ctx)?;
                if assign.operator != AssignmentOperator::Assign {
                    // 复合赋值：先读旧值（SUPER_GET_PROP），求值 RHS，运算，后写回。
                    let val_reg = ctx.alloc_reg();
                    ctx.inst(Inst::new(
                        OpCode::SUPER_GET_PROP,
                        Operand::Reg(val_reg),
                        Operand::Reg(this_reg),
                        Operand::Reg(key_reg),
                    ));
                    let rhs = self.emit_expression(&assign.right, ctx)?;
                    let op = self.super_compound_op(assign.operator)?;
                    if assign.operator == AssignmentOperator::Exponential {
                        ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(rhs), Operand::None));
                    } else {
                        ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(val_reg), Operand::Reg(rhs)));
                    }
                    self.emit_super_put(this_reg, key_reg, val_reg, ctx);
                    return Ok(val_reg);
                }
                let val_reg = self.emit_expression(&assign.right, ctx)?;
                self.emit_super_put(this_reg, key_reg, val_reg, ctx);
                return Ok(val_reg);
            }
            // 常量字符串键折叠为 IC 静态路径，与 StaticMemberExpression 分支同构。
            if let Some(key) = crate::expr::member::computed_const_key(&member.expression) {
                if let Some(logical_op) = assign.operator.to_logical_operator() {
                    let store_label = ctx.next_label_id();
                    let end_label = ctx.next_label_id();
                    let obj_reg = self.emit_expression(&member.object, ctx)?;
                    let idx = ctx.add_constant(Constant::String(key));
                    let key_reg = ctx.alloc_reg();
                    ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
                    let result_reg = ctx.alloc_reg();
                    ctx.inst(Inst::new(
                        OpCode::LOAD_VAR,
                        Operand::Reg(result_reg),
                        Operand::Reg(obj_reg),
                        Operand::None,
                    ));
                    ctx.inst(Inst::ic_get(Operand::Reg(result_reg), Operand::Reg(key_reg)));
                    self.emit_logical_assign_test(logical_op, result_reg, store_label, end_label, ctx)?;
                    ctx.labels.set_label_pos(store_label, ctx.insts.len());
                    let val_reg = self.emit_expression(&assign.right, ctx)?;
                    ctx.inst(Inst::ic_set(Operand::Reg(obj_reg), Operand::Reg(val_reg), Operand::Reg(key_reg)));
                    ctx.inst(Inst::new(
                        OpCode::LOAD_VAR,
                        Operand::Reg(result_reg),
                        Operand::Reg(val_reg),
                        Operand::None,
                    ));
                    ctx.labels.set_label_pos(end_label, ctx.insts.len());
                    return Ok(result_reg);
                }
                let obj_reg = self.emit_expression(&member.object, ctx)?;
                let idx = ctx.add_constant(Constant::String(key));
                let key_reg = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
                if assign.operator != AssignmentOperator::Assign {
                    // 复合赋值保规范求值序：先读属性（ic_get）再求值 RHS——RHS 副作用
                    // 可能改写同一属性，后求值才能读到旧值。
                    let val_reg = ctx.alloc_reg();
                    ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(val_reg), Operand::Reg(obj_reg), Operand::None));
                    ctx.inst(Inst::ic_get(Operand::Reg(val_reg), Operand::Reg(key_reg)));
                    let rhs = self.emit_expression(&assign.right, ctx)?;
                    let op = match assign.operator {
                        AssignmentOperator::Addition => OpCode::ADD,
                        AssignmentOperator::Subtraction => OpCode::SUB,
                        AssignmentOperator::Multiplication => OpCode::MUL,
                        AssignmentOperator::Division => OpCode::DIV,
                        AssignmentOperator::Remainder => OpCode::MOD,
                        AssignmentOperator::Exponential => OpCode::COMPOUND_EXP,
                        AssignmentOperator::BitwiseAnd => OpCode::BIT_AND,
                        AssignmentOperator::BitwiseOR => OpCode::BIT_OR,
                        AssignmentOperator::BitwiseXOR => OpCode::BIT_XOR,
                        AssignmentOperator::ShiftLeft => OpCode::SHL,
                        AssignmentOperator::ShiftRight => OpCode::SHR,
                        AssignmentOperator::ShiftRightZeroFill => OpCode::USHR,
                        _ => return Err(format!("compound assignment operator {:?} not supported", assign.operator)),
                    };
                    if assign.operator == AssignmentOperator::Exponential {
                        // 指数无独立二元指令，COMPOUND_EXP 语义 rd=rd^a：rhs 放 a 操作数槽
                        // （指令的三个操作数槽依次为 rd、a、b，a 槽紧随 rd）。
                        ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(rhs), Operand::None));
                    } else {
                        ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(val_reg), Operand::Reg(rhs)));
                    }
                    ctx.inst(Inst::ic_set(Operand::Reg(obj_reg), Operand::Reg(val_reg), Operand::Reg(key_reg)));
                    Ok(val_reg)
                } else {
                    let val_reg = self.emit_expression(&assign.right, ctx)?;
                    ctx.inst(Inst::ic_set(Operand::Reg(obj_reg), Operand::Reg(val_reg), Operand::Reg(key_reg)));
                    Ok(val_reg)
                }
            } else {
                self.emit_computed_member_dynamic(assign, member, ctx)
            }
        } else if let oxide_parser::AssignmentTarget::PrivateFieldExpression(member) = &assign.left {
            let name = member.field.name.as_str();
            // 逻辑赋值：GET_PRIVATE 读旧值（brand 检查在读时执行）→ 短路测试 →
            // 通过才求值 RHS 并 SET_PRIVATE 写回，结果统一为旧值或新值。
            if let Some(logical_op) = assign.operator.to_logical_operator() {
                let store_label = ctx.next_label_id();
                let end_label = ctx.next_label_id();
                let obj_reg = self.emit_expression(&member.object, ctx)?;
                let (brand_reg, brand_id) = self.private_access_brand(obj_reg, name, ctx)?;
                let key_reg = self.emit_private_id_reg(name, ctx)?;
                let result_reg = ctx.alloc_reg();
                ctx.inst(Inst::get_private(
                    Operand::Reg(result_reg),
                    Operand::Reg(obj_reg),
                    Operand::Reg(key_reg),
                    brand_reg,
                    brand_id,
                ));
                self.emit_logical_assign_test(logical_op, result_reg, store_label, end_label, ctx)?;
                ctx.labels.set_label_pos(store_label, ctx.insts.len());
                let val_reg = self.emit_expression(&assign.right, ctx)?;
                ctx.inst(Inst::set_private(
                    Operand::Reg(obj_reg),
                    Operand::Reg(val_reg),
                    Operand::Reg(key_reg),
                    brand_reg,
                    brand_id,
                ));
                ctx.inst(Inst::new(
                    OpCode::LOAD_VAR,
                    Operand::Reg(result_reg),
                    Operand::Reg(val_reg),
                    Operand::None,
                ));
                ctx.labels.set_label_pos(end_label, ctx.insts.len());
                return Ok(result_reg);
            }
            let obj_reg = self.emit_expression(&member.object, ctx)?;
            let (brand_reg, brand_id) = self.private_access_brand(obj_reg, name, ctx)?;
            let key_reg = self.emit_private_id_reg(name, ctx)?;
            if assign.operator != AssignmentOperator::Assign {
                // 复合赋值保规范求值序：先 GET_PRIVATE 读旧值（brand 检查先于 RHS 副作用），
                // 再求值 RHS，运算后 SET_PRIVATE 写回。
                let val_reg = ctx.alloc_reg();
                ctx.inst(Inst::get_private(
                    Operand::Reg(val_reg),
                    Operand::Reg(obj_reg),
                    Operand::Reg(key_reg),
                    brand_reg,
                    brand_id,
                ));
                let rhs = self.emit_expression(&assign.right, ctx)?;
                let op = match assign.operator {
                    AssignmentOperator::Addition => OpCode::ADD,
                    AssignmentOperator::Subtraction => OpCode::SUB,
                    AssignmentOperator::Multiplication => OpCode::MUL,
                    AssignmentOperator::Division => OpCode::DIV,
                    AssignmentOperator::Remainder => OpCode::MOD,
                    AssignmentOperator::Exponential => OpCode::COMPOUND_EXP,
                    AssignmentOperator::BitwiseAnd => OpCode::BIT_AND,
                    AssignmentOperator::BitwiseOR => OpCode::BIT_OR,
                    AssignmentOperator::BitwiseXOR => OpCode::BIT_XOR,
                    AssignmentOperator::ShiftLeft => OpCode::SHL,
                    AssignmentOperator::ShiftRight => OpCode::SHR,
                    AssignmentOperator::ShiftRightZeroFill => OpCode::USHR,
                    _ => return Err(format!("compound assignment operator {:?} not supported", assign.operator)),
                };
                if assign.operator == AssignmentOperator::Exponential {
                    // 指数无独立二元指令，COMPOUND_EXP 语义 rd=rd^a：rhs 放 a 操作数槽
                    // （指令的三个操作数槽依次为 rd、a、b，a 槽紧随 rd）。
                    ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(rhs), Operand::None));
                } else {
                    ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(val_reg), Operand::Reg(rhs)));
                }
                ctx.inst(Inst::set_private(
                    Operand::Reg(obj_reg),
                    Operand::Reg(val_reg),
                    Operand::Reg(key_reg),
                    brand_reg,
                    brand_id,
                ));
                Ok(val_reg)
            } else {
                let val_reg = self.emit_expression(&assign.right, ctx)?;
                ctx.inst(Inst::set_private(
                    Operand::Reg(obj_reg),
                    Operand::Reg(val_reg),
                    Operand::Reg(key_reg),
                    brand_reg,
                    brand_id,
                ));
                Ok(val_reg)
            }
        } else if let oxide_parser::AssignmentTarget::AssignmentTargetIdentifier(id_ref) = &assign.left {
            if assign.operator != AssignmentOperator::Assign {
                if let Some(logical_op) = assign.operator.to_logical_operator() {
                    let store_label = ctx.next_label_id();
                    let end_label = ctx.next_label_id();
                    let name = id_ref.name.as_str();
                    // 逻辑赋值先解析赋值引用：TDZ 绑定在读旧值前抛 ReferenceError。
                    self.emit_identifier_tdz_guard(name, ctx)?;
                    // 目标判定：upvalue / 被捕获 cell / 普通槽，读与写须穿透共享单元。
                    let uv_idx = ctx.current_upvalue_captures.iter().position(|u| u.name == name);
                    let result_reg = ctx.alloc_reg();
                    if let Some(uv) = uv_idx {
                        ctx.inst(Inst::new(
                            OpCode::LOAD_UPVALUE,
                            Operand::Reg(result_reg),
                            Operand::Imm(uv as u16),
                            Operand::None,
                        ));
                    } else if let Some((cell_idx, binding_reg)) = ctx.visible_cell(name) {
                        ctx.inst(Inst::new(
                            OpCode::CELL_GET,
                            Operand::Reg(result_reg),
                            Operand::Reg(binding_reg),
                            Operand::Imm(cell_idx as u16),
                        ));
                    } else {
                        let var_reg = ctx.lookup_or_global(name);
                        // 顶层已声明 var（tier）：旧值读前从全局对象属性取当前值，
                        // 缺失按 undefined（不抛）；已知 builtin 名（非局部遮蔽）读
                        // A 侧属性，属性缺失（delete 真删后）抛 ReferenceError，与
                        // 裸读同形——镜像槽不反映删除，无法自区分缺位与在位 undefined。
                        // 隐式全局（未声明名）旧值读是抛错读：逻辑赋值的赋值引用
                        // 解析在读旧值时抛 ReferenceError（未声明引用不可 GetValue）。
                        if self.is_global_tier_name(ctx, name) {
                            let key_idx = ctx.add_constant(Constant::String(name.to_string()));
                            ctx.inst(Inst::new(
                                OpCode::LOAD_GLOBAL_TYPEOF,
                                Operand::Reg(var_reg),
                                Operand::Const(key_idx),
                                Operand::None,
                            ));
                        } else if ctx.is_implicit_global_reg(var_reg)
                            || (ctx.is_builtin(name) && !ctx.is_local_shadowing_builtin(name))
                        {
                            // 隐式全局（未声明名）与已知 builtin 名（非局部遮蔽）同形抛错读：
                            // 属性缺失（delete 真删后）抛 ReferenceError，与裸读同形。
                            let key_idx = ctx.add_constant(Constant::String(name.to_string()));
                            ctx.inst(Inst::new(
                                OpCode::LOAD_GLOBAL,
                                Operand::Reg(var_reg),
                                Operand::Const(key_idx),
                                Operand::None,
                            ));
                        }
                        ctx.inst(Inst::new(
                            OpCode::LOAD_VAR,
                            Operand::Reg(result_reg),
                            Operand::Reg(var_reg),
                            Operand::None,
                        ));
                    }
                    self.emit_logical_assign_test(logical_op, result_reg, store_label, end_label, ctx)?;
                    ctx.labels.set_label_pos(store_label, ctx.insts.len());
                    let val_reg = self.emit_expression(&assign.right, ctx)?;
                    // NamedEvaluation：RHS 是匿名函数/箭头/class 时按 LHS 标识符推断
                    // name（仅短路通过、实际写回时才到达此处，与规范求值点一致）。
                    if crate::is_anonymous_function_definition(&assign.right) {
                        if let Some(sub_mod) = ctx.nested.last_mut() {
                            if sub_mod.function_name.is_none() {
                                sub_mod.function_name = Some(name.to_string());
                            }
                        }
                    }
                    // 短路未通过才写：const 目标在此抛 TypeError（编译期拦截，值无关）。
                    self.emit_const_write_guard(name, ctx)?;
                    // 函数名不可写绑定（sloppy）：put 永不成功，跳过写与命名空间写穿，
                    // 表达式值 = RHS（短路已通过故取 val_reg）。strict 已在
                    // emit_const_write_guard 抛 TypeError（不可达）。
                    if ctx.lookup_non_writable_flag(name) {
                        ctx.inst(Inst::new(
                            OpCode::LOAD_VAR,
                            Operand::Reg(result_reg),
                            Operand::Reg(val_reg),
                            Operand::None,
                        ));
                        ctx.labels.set_label_pos(end_label, ctx.insts.len());
                        return Ok(result_reg);
                    }
                    let const_flag = if ctx.lookup_const_flag(name) { 1 } else { 0 };
                    if let Some(uv) = uv_idx {
                        ctx.inst(Inst::new(
                            OpCode::STORE_UPVALUE,
                            Operand::Imm(const_flag),
                            Operand::Reg(val_reg),
                            Operand::Imm(uv as u16),
                        ));
                        // 带环境 sloppy eval 的 varEnv 驻留名逻辑赋值写回调用方
                        // 变量环境：upvalue 写已落调用方绑定，环境对象与 overlay
                        // 同值同步，与裸赋值写点同形。外层词法绑定（let/const）
                        // 经驻留判定排除。
                        if ctx.is_eval_env_resident_name(name) {
                            self.emit_eval_env_decl_write(name, val_reg, ctx);
                        }
                    } else if let Some((cell_idx, _)) = ctx.visible_cell(name) {
                        ctx.inst(Inst::new(
                            OpCode::CELL_SET,
                            Operand::None,
                            Operand::Reg(val_reg),
                            Operand::Imm(cell_idx as u16),
                        ));
                        // 带环境 sloppy eval 的 varEnv 驻留名（eval 内闭包捕获的
                        // var/函数声明）逻辑赋值写回调用方变量环境：cell 是 eval
                        // 帧内真源，overlay 是调用返回后自由读的命中目标。
                        if ctx.is_eval_env_resident_name(name) {
                            self.emit_eval_env_decl_write(name, val_reg, ctx);
                        }
                    } else {
                        let is_const = ctx.lookup_const_flag(name);
                        let const_flag = if is_const { 1 } else { 0 };
                        let var_reg = ctx.lookup_or_global(name);
                        // 全局不可写内置槽：strict 抛 TypeError（put 失败）；sloppy 跳过槽写，
                        // 表达式值 = RHS（尾部结果装载取 val_reg）。短路时序与 PutValue 一致：
                        // 短路未通过不到达此处、不抛错，通过后才在写点拦截。
                        let readonly_builtin = ctx.targets_readonly_builtin(name, var_reg);
                        if readonly_builtin && ctx.is_strict {
                            let _ = self.emit_throw_error("TypeError", "cannot assign to read-only property", ctx)?;
                        } else if !readonly_builtin {
                            // 隐式全局判定以寄存器集合为准：读侧（旧值解析）已登记绑定，
                            // 写侧二次解析命中集合而非"新登记"。
                            let is_tier = self.is_global_tier_name(ctx, name);
                            let is_implicit = ctx.is_implicit_global_reg(var_reg);
                            if is_implicit && ctx.is_strict {
                                // 严格隐式全局写：运行期 HasProperty 检查，属性缺失抛
                                // ReferenceError（旧值读侧的 getter 副作用可能已删除属性）。
                                let idx = ctx.add_constant(Constant::String(name.to_string()));
                                ctx.inst(Inst::define_global_prop_c_strict(Operand::Reg(val_reg), idx));
                            } else if is_tier {
                                // 顶层已声明 var 逻辑赋值：新值写入全局对象属性（顶层 var 的唯一存储，
                                // 引擎侧不保留镜像副本）。
                                self.emit_tier_global_write(name, val_reg, ctx);
                            } else {
                                ctx.inst(Inst::new(
                                    OpCode::STORE_VAR,
                                    Operand::Reg(var_reg),
                                    Operand::Reg(val_reg),
                                    Operand::Imm(const_flag),
                                ));
                                if is_implicit {
                                    self.emit_implicit_global_write(name, var_reg, ctx);
                                } else if ctx.targets_writable_builtin(name, var_reg) {
                                    // 可写内置名：同步落全局对象属性（仅短路通过时到达）。
                                    self.emit_global_put_write(name, var_reg, ctx);
                                }
                            }
                            // 带环境 sloppy eval 的 varEnv 驻留名逻辑赋值写回调用方
                            // 变量环境：val_reg 承载短路通过后的新值，环境对象与
                            // overlay 同步写，与裸赋值写点同形。未声明名走隐式全局臂，
                            // 驻留判定经 is_implicit 门排除。
                            if ctx.is_eval_env_resident_name(name) && !is_implicit {
                                self.emit_eval_env_decl_write(name, val_reg, ctx);
                            }
                        }
                    }
                    // 顶层词法双写镜像：短路通过后新值同步写镜像，使跨脚本（间接
                    // eval）读经镜像见当前值。
                    self.emit_global_lex_mirror_write(name, val_reg, ctx);
                    // 逻辑赋值仅在短路通过后到达此处：写穿同步命名空间条目。
                    self.emit_module_write_through(name, val_reg, ctx)?;
                    ctx.inst(Inst::new(
                        OpCode::LOAD_VAR,
                        Operand::Reg(result_reg),
                        Operand::Reg(val_reg),
                        Operand::None,
                    ));
                    ctx.labels.set_label_pos(end_label, ctx.insts.len());
                    Ok(result_reg)
                } else if assign.operator == AssignmentOperator::Addition
                    || assign.operator == AssignmentOperator::Subtraction
                    || assign.operator == AssignmentOperator::Multiplication
                    || assign.operator == AssignmentOperator::Division
                    || assign.operator == AssignmentOperator::Remainder
                    || assign.operator == AssignmentOperator::Exponential
                    || assign.operator == AssignmentOperator::BitwiseAnd
                    || assign.operator == AssignmentOperator::BitwiseOR
                    || assign.operator == AssignmentOperator::BitwiseXOR
                    || assign.operator == AssignmentOperator::ShiftLeft
                    || assign.operator == AssignmentOperator::ShiftRight
                    || assign.operator == AssignmentOperator::ShiftRightZeroFill
                {
                    let name = id_ref.name.as_str();
                    // with 体内自由标识符的复合赋值由运行时对象遮蔽判定，不静态检查；
                    // 其余路径 TDZ 检查在 RHS 求值之前（规范：赋值引用解析先于 RHS 副作用）。
                    let with_dynamic = !ctx.control_flow.with_stack.is_empty() && !ctx.is_with_internal_binding(name);
                    if !with_dynamic {
                        self.emit_identifier_tdz_guard(name, ctx)?;
                    }
                    let op = match assign.operator {
                        AssignmentOperator::Addition => OpCode::COMPOUND_ADD,
                        AssignmentOperator::Subtraction => OpCode::COMPOUND_SUB,
                        AssignmentOperator::Multiplication => OpCode::COMPOUND_MUL,
                        AssignmentOperator::Division => OpCode::COMPOUND_DIV,
                        AssignmentOperator::Remainder => OpCode::COMPOUND_MOD,
                        AssignmentOperator::Exponential => OpCode::COMPOUND_EXP,
                        AssignmentOperator::BitwiseAnd => OpCode::COMPOUND_AND,
                        AssignmentOperator::BitwiseOR => OpCode::COMPOUND_OR,
                        AssignmentOperator::BitwiseXOR => OpCode::COMPOUND_XOR,
                        AssignmentOperator::ShiftLeft => OpCode::COMPOUND_SHL,
                        AssignmentOperator::ShiftRight => OpCode::COMPOUND_SHR,
                        AssignmentOperator::ShiftRightZeroFill => OpCode::COMPOUND_USHR,
                        _ => return Err(format!("compound assignment operator {:?} not supported", assign.operator)),
                    };
                    // with 体内自由标识符的复合赋值走动态路径：先解析引用（WITH_HAS
                    // 与 IN 复查），再读对象属性、求值 RHS、运算、写回对象（写前再
                    // 复查一次），否则回退外层静态复合。
                    if with_dynamic {
                        // 规范先解析引用（WITH_HAS）再求值 RHS，故 WITH_HAS 先于 RHS 发射。
                        let (key_reg, has_reg, obj_reg) = self.emit_with_has(name, ctx);
                        let fallback_label = ctx.next_label_id();
                        let end_label = ctx.next_label_id();
                        ctx.inst(Inst::jmp_if_false(has_reg, fallback_label));
                        // GetBindingValue 第 2 步：复查属性存在性，复查为假时 strict
                        // 抛 ReferenceError、sloppy 回退外层。
                        let recheck_reg = ctx.alloc_reg();
                        ctx.inst(Inst::new(
                            OpCode::IN,
                            Operand::Reg(recheck_reg),
                            Operand::Reg(key_reg),
                            Operand::Reg(obj_reg),
                        ));
                        let recheck_false_label = ctx.next_label_id();
                        ctx.inst(Inst::jmp_if_false(recheck_reg, recheck_false_label));

                        // 对象有该属性：读对象属性 → 求值 RHS → 运算 → 写回对象。
                        let val_reg = ctx.alloc_reg();
                        ctx.inst(Inst::new(
                            OpCode::GET_PROP_DYNAMIC,
                            Operand::Reg(obj_reg),
                            Operand::Reg(key_reg),
                            Operand::Reg(val_reg),
                        ));
                        let rhs = self.emit_expression(&assign.right, ctx)?;
                        ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(rhs), Operand::None));
                        // SetMutableBinding 第 2 步：写前复查属性存在性。
                        let recheck2_reg = ctx.alloc_reg();
                        ctx.inst(Inst::new(
                            OpCode::IN,
                            Operand::Reg(recheck2_reg),
                            Operand::Reg(key_reg),
                            Operand::Reg(obj_reg),
                        ));
                        let recheck2_false_label = ctx.next_label_id();
                        ctx.inst(Inst::jmp_if_false(recheck2_reg, recheck2_false_label));
                        self.emit_put_prop_dynamic(obj_reg, key_reg, val_reg, ctx);
                        ctx.inst(Inst::jmp(end_label));

                        // SetMutableBinding 第 2 步复查为假：strict 抛 ReferenceError，
                        // sloppy 仍写（物化属性）。
                        ctx.labels.set_label_pos(recheck2_false_label, ctx.insts.len());
                        if ctx.is_strict {
                            let _ = self.emit_tdz_throw(&format!("{name} is not defined"), ctx);
                        } else {
                            self.emit_put_prop_dynamic(obj_reg, key_reg, val_reg, ctx);
                        }
                        ctx.inst(Inst::jmp(end_label));

                        // GetBindingValue 第 2 步复查为假：strict 抛 ReferenceError，
                        // sloppy 回退外层。
                        ctx.labels.set_label_pos(recheck_false_label, ctx.insts.len());
                        if ctx.is_strict {
                            let _ = self.emit_tdz_throw(&format!("{name} is not defined"), ctx);
                        } else {
                            let fallback_val = self.emit_compound_identifier_static(name, op, &assign.right, ctx)?;
                            ctx.inst(Inst::new(
                                OpCode::LOAD_VAR,
                                Operand::Reg(val_reg),
                                Operand::Reg(fallback_val),
                                Operand::None,
                            ));
                        }
                        ctx.inst(Inst::jmp(end_label));

                        // 对象无该属性：回退静态复合赋值，结果写入同一 val_reg。
                        ctx.labels.set_label_pos(fallback_label, ctx.insts.len());
                        let fallback_val = self.emit_compound_identifier_static(name, op, &assign.right, ctx)?;
                        ctx.inst(Inst::new(
                            OpCode::LOAD_VAR,
                            Operand::Reg(val_reg),
                            Operand::Reg(fallback_val),
                            Operand::None,
                        ));
                        ctx.labels.set_label_pos(end_label, ctx.insts.len());
                        return Ok(val_reg);
                    }
                    self.emit_compound_identifier_static(name, op, &assign.right, ctx)
                } else {
                    Err(format!("compound assignment operator {:?} not supported", assign.operator))
                }
            } else {
                let name = id_ref.name.as_str();
                // with 体内自由标识符走动态写（对象属性运行时遮蔽判定，不静态检查 TDZ）；
                // 其余路径 TDZ 检查在 RHS 求值之前（规范：赋值引用解析先于 RHS 副作用）。
                let with_dynamic = !ctx.control_flow.with_stack.is_empty() && !ctx.is_with_internal_binding(name);
                if !with_dynamic {
                    self.emit_identifier_tdz_guard(name, ctx)?;
                }
                // with 动态写：规范先解析引用（WITH_HAS）再求值 RHS，故 WITH_HAS
                // 先于 RHS 发射，key_reg 与 has_reg 跨 RHS 求值存活。
                let with_has = if with_dynamic { Some(self.emit_with_has(name, ctx)) } else { None };
                let val_reg = self.emit_expression(&assign.right, ctx)?;
                // 赋值函数/箭头/class 表达式 → 推断 name。
                if crate::is_anonymous_function_definition(&assign.right) {
                    if let Some(sub_mod) = ctx.nested.last_mut() {
                        if sub_mod.function_name.is_none() {
                            sub_mod.function_name = Some(name.to_string());
                        }
                    }
                }
                if with_dynamic {
                    let (key_reg, has_reg, obj_reg) = with_has.unwrap();
                    self.emit_with_dynamic_write(name, key_reg, has_reg, obj_reg, val_reg, ctx)?;
                    return Ok(val_reg);
                }
                self.emit_identifier_store(name, val_reg, ctx)?;
                Ok(val_reg)
            }
        } else if matches!(
            &assign.left,
            oxide_parser::AssignmentTarget::ArrayAssignmentTarget(_)
                | oxide_parser::AssignmentTarget::ObjectAssignmentTarget(_)
        ) {
            if assign.operator != AssignmentOperator::Assign {
                return Err("compound destructuring assignment not supported".into());
            }
            let val_reg = self.emit_expression(&assign.right, ctx)?;
            self.emit_assign_target(&assign.left, val_reg, ctx)?;
            Ok(val_reg)
        } else {
            Err("assignment target not supported".into())
        }
    }

    /// 计算成员赋值的动态键路径：键运行期求值（非常量键）时经 DYNAMIC 指令读写。
    ///
    /// # 步骤
    /// 1. 求值对象与键表达式到寄存器。
    /// 2. 逻辑赋值：读属性 → 短路测试 → 条件写回；复合赋值：读 → 运算 → 写回；
    ///    普通赋值直接写回。
    ///
    /// # 注意事项
    /// - 键表达式有 ToPropertyKey 副作用或非常量时才调用（常量字符串键走 IC 折叠路径）。
    fn emit_computed_member_dynamic(
        &self, assign: &oxide_parser::AssignmentExpression, member: &oxide_parser::ComputedMemberExpression,
        ctx: &mut CompileCtx,
    ) -> Result<u32, String> {
        if let Some(logical_op) = assign.operator.to_logical_operator() {
            let store_label = ctx.next_label_id();
            let end_label = ctx.next_label_id();
            let obj_reg = self.emit_expression(&member.object, ctx)?;
            let key_reg = self.emit_expression(&member.expression, ctx)?;
            let result_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::GET_PROP_DYNAMIC,
                Operand::Reg(obj_reg),
                Operand::Reg(key_reg),
                Operand::Reg(result_reg),
            ));
            self.emit_logical_assign_test(logical_op, result_reg, store_label, end_label, ctx)?;
            ctx.labels.set_label_pos(store_label, ctx.insts.len());
            let val_reg = self.emit_expression(&assign.right, ctx)?;
            ctx.inst(Inst::new(
                OpCode::SET_PROP_DYNAMIC,
                Operand::Reg(obj_reg),
                Operand::Reg(key_reg),
                Operand::Reg(val_reg),
            ));
            ctx.inst(Inst::new(
                OpCode::LOAD_VAR,
                Operand::Reg(result_reg),
                Operand::Reg(val_reg),
                Operand::None,
            ));
            ctx.labels.set_label_pos(end_label, ctx.insts.len());
            return Ok(result_reg);
        }
        let obj_reg = self.emit_expression(&member.object, ctx)?;
        let key_reg = self.emit_expression(&member.expression, ctx)?;
        if assign.operator != AssignmentOperator::Assign {
            // 复合赋值：读属性 → 运算 → 写回。val_reg 同时承载旧值与新值。
            let val_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::GET_PROP_DYNAMIC,
                Operand::Reg(obj_reg),
                Operand::Reg(key_reg),
                Operand::Reg(val_reg),
            ));
            let rhs = self.emit_expression(&assign.right, ctx)?;
            let op = match assign.operator {
                AssignmentOperator::Addition => OpCode::ADD,
                AssignmentOperator::Subtraction => OpCode::SUB,
                AssignmentOperator::Multiplication => OpCode::MUL,
                AssignmentOperator::Division => OpCode::DIV,
                AssignmentOperator::Remainder => OpCode::MOD,
                // 指数无 COMPOUND_* 对应（COMPOUND_EXP 只读 [Rd,A] 会忽略 rhs）：
                // 走三寄存器 EXP，旧值放 a 操作数槽（结果槽与 a 槽同寄存器）、
                // rhs 放 b 操作数槽。
                AssignmentOperator::Exponential => OpCode::EXP,
                AssignmentOperator::BitwiseAnd => OpCode::BIT_AND,
                AssignmentOperator::BitwiseOR => OpCode::BIT_OR,
                AssignmentOperator::BitwiseXOR => OpCode::BIT_XOR,
                AssignmentOperator::ShiftLeft => OpCode::SHL,
                AssignmentOperator::ShiftRight => OpCode::SHR,
                AssignmentOperator::ShiftRightZeroFill => OpCode::USHR,
                _ => return Err(format!("compound assignment operator {:?} not supported", assign.operator)),
            };
            ctx.inst(Inst::new(op, Operand::Reg(val_reg), Operand::Reg(val_reg), Operand::Reg(rhs)));
            ctx.inst(Inst::new(
                OpCode::SET_PROP_DYNAMIC,
                Operand::Reg(obj_reg),
                Operand::Reg(key_reg),
                Operand::Reg(val_reg),
            ));
            return Ok(val_reg);
        }
        let val_reg = self.emit_expression(&assign.right, ctx)?;
        ctx.inst(Inst::new(
            OpCode::SET_PROP_DYNAMIC,
            Operand::Reg(obj_reg),
            Operand::Reg(key_reg),
            Operand::Reg(val_reg),
        ));
        Ok(val_reg)
    }

    /// 严格 PutValue 属性写（with 对象引用写回）：strict 模式发
    /// SET_PROP_DYNAMIC_STRICT（写时点 HasProperty 检查，属性缺失抛
    /// ReferenceError——读侧 getter 副作用可能已删除属性）；sloppy 模式发
    /// 普通 SET_PROP_DYNAMIC（缺失物化属性）。
    pub(crate) fn emit_put_prop_dynamic(&self, obj_reg: u32, key_reg: u32, val_reg: u32, ctx: &mut CompileCtx) {
        let op = if ctx.is_strict {
            OpCode::SET_PROP_DYNAMIC_STRICT
        } else {
            OpCode::SET_PROP_DYNAMIC
        };
        ctx.inst(Inst::new(op, Operand::Reg(obj_reg), Operand::Reg(key_reg), Operand::Reg(val_reg)));
    }
}
