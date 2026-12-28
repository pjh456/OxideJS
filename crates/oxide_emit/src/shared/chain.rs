//! 可选链（`?.`）emit：短路守卫、链式成员访问/调用与逻辑赋值短路测试。
//! 函数：`emit_chainable_expression`、`emit_optional_guard`、`emit_chain_call` 等。

use crate::expr::call::{pack_arg_regs, strip_parentheses, EvalWritebackEntry};
use crate::expr::member::is_array_index_str;
use crate::{CompileCtx, Emitter};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::{LabelId, Operand};
use oxide_parser::{ChainElement, Expression, LogicalOperator, PropertyKey};

impl Emitter {
    /// 可选链短路守卫：`reg` 为 null 或 undefined 时跳转到短路标签 `short_label`。
    fn emit_optional_guard(&self, reg: u32, short_label: LabelId, ctx: &mut CompileCtx) -> Result<(), CompileError> {
        let dup_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(dup_reg), Operand::Reg(reg), Operand::None));
        ctx.inst(Inst::jmp_if_nullish(dup_reg, short_label));
        Ok(())
    }

    /// 静态成员读取并保留 base 寄存器，返回 `(值寄存器, base 寄存器)` 供链上后续调用取 this。
    fn emit_static_member_get_preserve_base(
        &self, member: &oxide_parser::StaticMemberExpression, short_label: Option<LabelId>, ctx: &mut CompileCtx,
    ) -> Result<(u32, u32), CompileError> {
        let obj_reg = self.emit_chainable_expression(&member.object, short_label, ctx)?;
        if member.optional {
            if let Some(label) = short_label {
                self.emit_optional_guard(obj_reg, label, ctx)?;
            }
        }
        let idx = ctx.add_constant(Constant::String(member.property.name.as_str().to_string()));
        let key_reg = ctx.alloc_reg();
        ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
        let value_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(value_reg), Operand::Reg(obj_reg), Operand::None));
        ctx.inst(Inst::ic_get(Operand::Reg(value_reg), Operand::Reg(key_reg)));
        Ok((value_reg, obj_reg))
    }

    /// 计算成员读取并保留 base 寄存器；常量字符串键折叠为 IC 静态路径，其余走动态属性读，返回 `(值寄存器, base 寄存器)`。
    fn emit_computed_member_get_preserve_base(
        &self, member: &oxide_parser::ComputedMemberExpression, short_label: Option<LabelId>, ctx: &mut CompileCtx,
    ) -> Result<(u32, u32), CompileError> {
        let obj_reg = self.emit_chainable_expression(&member.object, short_label, ctx)?;
        if member.optional {
            if let Some(label) = short_label {
                self.emit_optional_guard(obj_reg, label, ctx)?;
            }
        }
        // 常量字符串键折叠为 IC 静态路径：value 独立寄存器，base 保留供 this 绑定。
        if let Some(key) = crate::expr::member::computed_const_key(&member.expression) {
            let idx = ctx.add_constant(Constant::String(key));
            let key_reg = ctx.alloc_reg();
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
            let value_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(value_reg), Operand::Reg(obj_reg), Operand::None));
            ctx.inst(Inst::ic_get(Operand::Reg(value_reg), Operand::Reg(key_reg)));
            return Ok((value_reg, obj_reg));
        }
        let key_reg = self.emit_expression(&member.expression, ctx)?;
        let value_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(
            OpCode::GET_PROP_DYNAMIC,
            Operand::Reg(obj_reg),
            Operand::Reg(key_reg),
            Operand::Reg(value_reg),
        ));
        Ok((value_reg, obj_reg))
    }

    /// 链上调用：成员 / 私有字段调用的 this 取链 base，其余调用为 undefined；实参打包与内置调用分派在此完成。
    fn emit_chain_call(
        &self, call: &oxide_parser::CallExpression, short_label: Option<LabelId>, ctx: &mut CompileCtx,
    ) -> Result<u32, CompileError> {
        let callee_stripped = strip_parentheses(&call.callee);
        let (callee_reg, this_reg) = match callee_stripped {
            Expression::StaticMemberExpression(member) => {
                self.emit_static_member_get_preserve_base(member, short_label, ctx)?
            }
            Expression::ComputedMemberExpression(member) => {
                self.emit_computed_member_get_preserve_base(member, short_label, ctx)?
            }
            Expression::PrivateFieldExpression(member) => {
                let obj_reg = self.emit_chainable_expression(&member.object, short_label, ctx)?;
                if member.optional {
                    if let Some(label) = short_label {
                        self.emit_optional_guard(obj_reg, label, ctx)?;
                    }
                }
                let name = member.field.name.as_str();
                let (brand_reg, brand_id) = self.private_access_brand(obj_reg, name, ctx)?;
                let key_reg = self.emit_private_id_reg(name, ctx)?;
                let callee_reg = ctx.alloc_reg();
                ctx.inst(Inst::get_private(
                    Operand::Reg(callee_reg),
                    Operand::Reg(obj_reg),
                    Operand::Reg(key_reg),
                    brand_reg,
                    brand_id,
                ));
                (callee_reg, obj_reg)
            }
            Expression::ChainExpression(chain) => {
                // 括号链 callee（`(a?.b)?.()`）：值取链结果，this 取链最内基址。
                let callee_reg = self.emit_chain_element(&chain.expression, short_label, ctx)?;
                let this_reg = self.emit_chain_base_this(chain, ctx)?;
                (callee_reg, this_reg)
            }
            _ => {
                let callee_reg = self.emit_chainable_expression(callee_stripped, short_label, ctx)?;
                if call.optional {
                    if let Some(label) = short_label {
                        self.emit_optional_guard(callee_reg, label, ctx)?;
                    }
                }
                let this_idx = ctx.add_constant(Constant::Undefined);
                let this_reg = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(this_reg), this_idx));
                (callee_reg, this_reg)
            }
        };
        if call.optional
            && matches!(
                callee_stripped,
                Expression::StaticMemberExpression(_)
                    | Expression::ComputedMemberExpression(_)
                    | Expression::PrivateFieldExpression(_)
            )
        {
            if let Some(label) = short_label {
                self.emit_optional_guard(callee_reg, label, ctx)?;
            }
        }
        let words = self.emit_call_args(&call.arguments, ctx)?;
        if words.iter().any(|w| w >> 31 == 1) {
            ctx.inst(Inst::call_spread(Operand::Reg(callee_reg), Operand::Reg(this_reg), &words));
        } else {
            let mut static_regs = words;
            let op = match callee_stripped {
                // 仅未遮蔽的内置名才用 CALL_NATIVE；局部声明覆盖后走通用 CALL。
                // 可选链调用（eval?.）是间接求值：走通用 CALL 而非 CALL_NATIVE，
                // 不追加直接求值标记（规范 ChainEvaluation 的 eval 特判）。
                Expression::Identifier(ident)
                    if ctx.is_builtin(ident.name.as_str())
                        && !ctx.is_local_shadowing_builtin(ident.name.as_str())
                        && !call.optional =>
                {
                    OpCode::CALL_NATIVE
                }
                _ => OpCode::CALL,
            };
            // 直接 eval 调用在实参末尾追加环境寄存器、with 链寄存器与 meta 数组寄存器：
            // 环境寄存器承载调用点物化的调用方词法环境对象（仅调用方帧存在时物化，
            // 否则 undefined），with 链寄存器承载调用点 with 栈各层域对象打包的数组
            // （栈空时为 undefined），meta 承载 marker/lex/nodel/const/overlay，运行期
            // 据此判定直接调用形态并剥除三个寄存器后按调用方严格性路由。判定与内置名
            // 检查同源：裸 eval 标识符（剥括号壳后）且未遮蔽内置名即直接调用。
            let is_direct_eval = op == OpCode::CALL_NATIVE
                && matches!(callee_stripped, Expression::Identifier(ident) if ident.name.as_str() == "eval");
            // 直接 eval 的环境寄存器、写回名单与声明 overlay：写回名单在调用指令之后
            // 发射读回；overlay 在写回后压入调用方 with 栈。
            let mut eval_env: Option<(u32, Vec<EvalWritebackEntry>, u32, bool)> = None;
            if is_direct_eval {
                // 直接 eval 帧 this = 调用方帧 this 槽（规范 EvalCallBody 以调用方 this
                // 作新执行上下文 this：严格裸调 undefined、方法调用随 receiver、模块顶层
                // undefined）。裸调 arm 的 this 操作数是 undefined 常量，不携带调用方
                // this，此处重载本帧 this 槽；运行期 dispatch 经该寄存器取调用方 this。
                ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(this_reg), Operand::This, Operand::None));
                // 三个隐藏寄存器（环境、with 链、meta）在实参块之后、物化临时寄存器
                // 之前连续预分配：static_regs 保持连续，pack_arg_regs 走零拷贝路径，
                // 环境对象直接落环境寄存器。marker、lex、nodel、const、overlay 打包进
                // meta 数组寄存器（meta[0] 是 marker 占位），调用点只传三个隐藏实参。
                // 物化临时寄存器与 meta 打包临时寄存器都排在 meta_reg 之后，不让
                // static_regs 非连续。
                let env_reg = ctx.alloc_reg();
                let with_chain_reg = ctx.alloc_reg();
                let meta_reg = ctx.alloc_reg();
                let lex_reg = ctx.alloc_reg();
                let nodel_reg = ctx.alloc_reg();
                let const_reg = ctx.alloc_reg();
                let overlay_reg = ctx.alloc_reg();
                let mat = self.emit_direct_eval_env(env_reg, lex_reg, nodel_reg, const_reg, overlay_reg, ctx)?;
                self.emit_eval_with_chain(ctx, mat.chain_wrap, with_chain_reg);
                // meta 数组打包：[marker 占位, lex, nodel, const, overlay]。marker 取
                // 第 0 位（undefined 占位，运行期检测与嵌套对照用），四个辅助容器
                // 取第 1-4 位，eval 帧头按位解包进辅助寄存器。
                ctx.inst(Inst::new(OpCode::NEW_ARRAY, Operand::Reg(meta_reg), Operand::Imm(5), Operand::None));
                let marker_idx = ctx.add_constant(Constant::Undefined);
                let marker_tmp = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(marker_tmp), marker_idx));
                self.emit_chain_slot(meta_reg, 0, marker_tmp, ctx);
                self.emit_chain_slot(meta_reg, 1, mat.lex, ctx);
                self.emit_chain_slot(meta_reg, 2, mat.nodel, ctx);
                self.emit_chain_slot(meta_reg, 3, mat.const_map, ctx);
                self.emit_chain_slot(meta_reg, 4, mat.overlay, ctx);
                static_regs.push(env_reg);
                static_regs.push(with_chain_reg);
                static_regs.push(meta_reg);
                eval_env = Some((env_reg, mat.writeback, mat.overlay, mat.push_overlay));
            }
            let first_arg_reg = if static_regs.is_empty() { 0u32 } else { pack_arg_regs(&mut static_regs, ctx) };
            match op {
                OpCode::CALL => {
                    ctx.inst(Inst::call(
                        Operand::Reg(callee_reg),
                        Operand::Reg(this_reg),
                        Operand::Reg(first_arg_reg),
                        static_regs.len() as u8,
                    ));
                }
                OpCode::CALL_NATIVE => {
                    ctx.inst(Inst::call_native(
                        Operand::Reg(callee_reg),
                        Operand::Reg(this_reg),
                        Operand::Reg(first_arg_reg),
                        static_regs.len() as u8,
                    ));
                }
                _ => unreachable!(),
            }
            // 直接 eval 写回：与裸调路径共用写回名单发射与 overlay 压栈。
            if let Some((_env_reg, writeback, overlay, push_overlay)) = eval_env {
                self.emit_direct_eval_writeback(writeback, overlay, push_overlay, ctx);
            }
        }
        let result_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(result_reg), Operand::None, Operand::None));
        Ok(result_reg)
    }

    /// 递归发射链元素并返回结果寄存器；可短路点由 `short_label` 标记。
    fn emit_chainable_expression(
        &self, expr: &Expression, short_label: Option<LabelId>, ctx: &mut CompileCtx,
    ) -> Result<u32, CompileError> {
        match expr {
            Expression::StaticMemberExpression(member) => {
                let (value_reg, _) = self.emit_static_member_get_preserve_base(member, short_label, ctx)?;
                Ok(value_reg)
            }
            Expression::ComputedMemberExpression(member) => {
                let (value_reg, _) = self.emit_computed_member_get_preserve_base(member, short_label, ctx)?;
                Ok(value_reg)
            }
            Expression::PrivateFieldExpression(member) => {
                let obj_reg = self.emit_chainable_expression(&member.object, short_label, ctx)?;
                if member.optional {
                    if let Some(label) = short_label {
                        self.emit_optional_guard(obj_reg, label, ctx)?;
                    }
                }
                let name = member.field.name.as_str();
                let (brand_reg, brand_id) = self.private_access_brand(obj_reg, name, ctx)?;
                let key_reg = self.emit_private_id_reg(name, ctx)?;
                let value_reg = ctx.alloc_reg();
                ctx.inst(Inst::get_private(
                    Operand::Reg(value_reg),
                    Operand::Reg(obj_reg),
                    Operand::Reg(key_reg),
                    brand_reg,
                    brand_id,
                ));
                Ok(value_reg)
            }
            Expression::CallExpression(call) => self.emit_chain_call(call, short_label, ctx),
            Expression::ChainExpression(chain) => self.emit_chain_element(&chain.expression, short_label, ctx),
            _ => self.emit_expression(expr, ctx),
        }
    }

    /// 发射单个 `ChainElement`，按变体分派成员读取 / 私有字段 / 调用；TS 非空断言不支持，直接报错。
    pub(crate) fn emit_chain_element(
        &self, element: &ChainElement, short_label: Option<LabelId>, ctx: &mut CompileCtx,
    ) -> Result<u32, CompileError> {
        match element {
            ChainElement::StaticMemberExpression(member) => {
                let (value_reg, _) = self.emit_static_member_get_preserve_base(member, short_label, ctx)?;
                Ok(value_reg)
            }
            ChainElement::ComputedMemberExpression(member) => {
                let (value_reg, _) = self.emit_computed_member_get_preserve_base(member, short_label, ctx)?;
                Ok(value_reg)
            }
            ChainElement::PrivateFieldExpression(member) => {
                let obj_reg = self.emit_chainable_expression(&member.object, short_label, ctx)?;
                if member.optional {
                    if let Some(label) = short_label {
                        self.emit_optional_guard(obj_reg, label, ctx)?;
                    }
                }
                let name = member.field.name.as_str();
                let (brand_reg, brand_id) = self.private_access_brand(obj_reg, name, ctx)?;
                let key_reg = self.emit_private_id_reg(name, ctx)?;
                let value_reg = ctx.alloc_reg();
                ctx.inst(Inst::get_private(
                    Operand::Reg(value_reg),
                    Operand::Reg(obj_reg),
                    Operand::Reg(key_reg),
                    brand_reg,
                    brand_id,
                ));
                Ok(value_reg)
            }
            ChainElement::CallExpression(call) => self.emit_chain_call(call, short_label, ctx),
            ChainElement::TSNonNullExpression(_) => Err(CompileError::Unsupported {
                detail: "TS non-null expressions are not supported in JS mode".into(),
            }),
        }
    }

    /// 逻辑赋值短路测试：按 And / Or / Coalesce 选择跳转条件，未短路则落入赋值路径。
    pub(crate) fn emit_logical_assign_test(
        &self, op: LogicalOperator, test_reg: u32, store_label: LabelId, end_label: LabelId, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        match op {
            LogicalOperator::And => ctx.inst(Inst::jmp_if_false(test_reg, end_label)),
            LogicalOperator::Or => ctx.inst(Inst::jmp_if_true(test_reg, end_label)),
            LogicalOperator::Coalesce => {
                ctx.inst(Inst::jmp_if_nullish(test_reg, store_label));
                ctx.inst(Inst::jmp(end_label));
            }
        }
        Ok(())
    }

    /// 对象属性静态读：键已由调用方取为字符串，本函数按常量键走 IC 读并返回属性寄存器。
    pub(crate) fn emit_object_property_read(&self, src_reg: u32, key: &str, ctx: &mut CompileCtx) -> u32 {
        let prop_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(prop_reg), Operand::Reg(src_reg), Operand::None));
        let key_idx = ctx.add_constant(Constant::String(key.to_string()));
        let key_reg = ctx.alloc_reg();
        ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));
        ctx.inst(Inst::ic_get(Operand::Reg(prop_reg), Operand::Reg(key_reg)));
        prop_reg
    }

    /// 将属性键求值为寄存器：字面量键直接取常量，其余形态走通用表达式分发。
    fn emit_property_key_expression(&self, key: &PropertyKey, ctx: &mut CompileCtx) -> Result<u32, CompileError> {
        match key {
            // 标识符计算键（`{[k]: a}`）走通用表达式分发：经 emit_static_identifier_read
            // 正确解析 upvalue/被捕获 cell/with 动态与未声明标识符读（LOAD_GLOBAL 抛
            // ReferenceError），与对象字面量/类字段计算键同口径；直接 lookup_or_builtin
            // 只读局部符号表，嵌套函数引用外层绑定会静默回退读全局。
            PropertyKey::Identifier(_) => self.emit_expression(key.to_expression(), ctx),
            PropertyKey::StringLiteral(s) => {
                let key_idx = ctx.add_constant(Constant::String(crate::shared::string_pool::pool_key_marker(
                    &s.value,
                    s.lone_surrogates,
                )));
                let key_reg = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));
                Ok(key_reg)
            }
            PropertyKey::NumericLiteral(n) => {
                let key_idx = ctx.add_constant(Constant::Number(n.value));
                let key_reg = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));
                Ok(key_reg)
            }
            PropertyKey::StaticIdentifier(ident) => {
                let key_idx = ctx.add_constant(Constant::String(ident.name.as_str().to_string()));
                let key_reg = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));
                Ok(key_reg)
            }
            // 其余键形态（CallExpression/Template/BigInt/RegExp 等）：转回 Expression
            // 走通用 emit 分发，键值运行时求值后由 GET_PROP_DYNAMIC 做 ToPropertyKey。
            _ => self.emit_expression(key.to_expression(), ctx),
        }
    }

    /// 读取对象属性并产出键信息：非计算键走字符串常量 IC 路径，计算键在字面量可折叠时走 IC，否则动态求值。
    /// 返回 `(结果寄存器, 常量键名, 键寄存器)`，后两者互补为 None（计算键路径无论 IC 折叠还是动态求值均以寄存器返回键）。
    pub(crate) fn emit_object_property_read_key(
        &self, src_reg: u32, key: &PropertyKey, ctx: &mut CompileCtx,
    ) -> Result<(u32, Option<String>, Option<u32>), CompileError> {
        // 计算键即表达式形态键（oxc 计算键恒为 Expression 继承变体），静态/私有名键非计算。
        let computed = key.is_expression();
        if !computed {
            let key_name = crate::shared::string_pool::pool_key_property(key)?;
            let prop_reg = self.emit_object_property_read(src_reg, &key_name, ctx);
            return Ok((prop_reg, Some(key_name), None));
        }
        let prop_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(prop_reg), Operand::Reg(src_reg), Operand::None));
        // 字符串字面量计算键折叠为 IC 静态路径；标识符/数字键走 DYNAMIC。
        if let PropertyKey::StringLiteral(s) = key {
            let key_str = crate::shared::string_pool::pool_key_marker(&s.value, s.lone_surrogates);
            if !is_array_index_str(&key_str) {
                let key_idx = ctx.add_constant(Constant::String(key_str));
                let key_reg = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));
                ctx.inst(Inst::ic_get(Operand::Reg(prop_reg), Operand::Reg(key_reg)));
                return Ok((prop_reg, None, Some(key_reg)));
            }
        }
        let key_reg = self.emit_property_key_expression(key, ctx)?;
        let val_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(
            OpCode::GET_PROP_DYNAMIC,
            Operand::Reg(prop_reg),
            Operand::Reg(key_reg),
            Operand::Reg(val_reg),
        ));
        Ok((val_reg, None, Some(key_reg)))
    }
}
