//! 调用表达式 emit：普通/原生/`new`/`super` 调用与调用域分发。
//! 函数：`emit_call_expression`、`emit_call_domain`。

use crate::capture::CaptureEnv;
use crate::compile_ctx::WithSrc;
use crate::shared::env_record::{BindingDecl, EnvRecordId};
use crate::{CompileCtx, Emitter};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::{ChainElement, ChainExpression, Expression};

/// 直接 eval 写回名单条目：（键常量下标，绑定寄存器，cell 索引，属性所在对象寄存器，
/// upvalue 下标）。cell 索引为 Some 的条目读回进 cell；upvalue 下标为 Some 的条目
/// （继承绑定经 upvalue 持有真源）读回经 STORE_UPVALUE 写回共享 cell。属性所在对象
/// 寄存器：帧级条目为环境对象本身，块级拆分条目为块对象（链内形态下两类条目分居
/// 两个对象）。
type EvalWritebackEntry = (u16, u32, Option<u8>, u32, Option<u16>);

/// eval 环境物化条目（带环境记录 ID）：（名，寄存器，占位，继承，cell 索引，已初始化，
/// const，环境记录）。环境记录用于链内形态的帧级/块级拆分，物化前剥离。
type EvalEnvEntry = (String, u32, bool, bool, Option<u8>, bool, bool, EnvRecordId);

/// eval 环境物化条目（剥离环境记录后）：交给 [`Emitter::materialize_eval_entries`]。
type EvalMaterializeEntry = (String, u32, bool, bool, Option<u8>, bool, bool);

/// 直接 eval 调用方环境物化结果。
///
/// `chain_wrap`：`Some((环境对象寄存器, 块对象寄存器))` 表示链内形态（调用方帧自有
/// with 语句）——链数组按 [环境对象, with 链层, 块对象] 排布：环境对象最外、块对象
/// 最内，块级词法绑定先于 with 对象命中，与 node 的块环境在 with 对象之内一致。
/// `None` 表示环境对象独立物化（链内标记为假：环境层最内，继承形态）。
struct EvalEnvMaterialized {
    writeback: Vec<EvalWritebackEntry>,
    chain_wrap: Option<(u32, Option<u32>)>,
    /// 声明 overlay 寄存器：本次 eval 的 var/函数声明追加落点（eval 帧经合成形参
    /// 接收，声明同步写经它落；调用方在调用返回后把它压入 with 栈，后续自由读取
    /// 经它见声明值，sloppy 语义声明落调用方变量环境）。顶层脚本域（无帧）路径
    /// 恒 undefined。
    overlay: u32,
    /// 词法名集数组寄存器（eval 帧撞词法检查与快照成员探测的扫描素材）。
    lex: u32,
    /// 删除保护名集数组寄存器（delete 探针的扫描素材）。
    nodel: u32,
    /// const 名映射寄存器（名 → true，const 写门的命中素材）。
    const_map: u32,
    /// 调用返回后是否把 overlay 压入调用方 with 栈最外：帧存在路径为真，
    /// 顶层脚本域（环境 undefined）为假。
    push_overlay: bool,
}

impl Emitter {
    fn emit_call_expression(
        &self, call: &oxide_parser::CallExpression, ctx: &mut CompileCtx,
    ) -> Result<u32, CompileError> {
        if matches!(&call.callee, Expression::Super(_)) {
            // super() 仅在构造器体词法位置合法；直接 eval 体（含其中嵌套函数）非构造器
            // StatementList，super() 为早期 SyntaxError（字段初始化器内 eval 的 super 调用）。
            if ctx.is_eval_origin {
                return Err(CompileError::Unsupported {
                    detail: "super() can only be referenced in the constructor body of a derived class".into(),
                });
            }
            if !ctx.in_derived_constructor {
                return Err(CompileError::Unsupported {
                    detail: "super() only supported in derived constructors".into(),
                });
            }
            let words = self.emit_call_args(&call.arguments, ctx)?;
            let result_reg = ctx.alloc_reg();
            if words.iter().any(|w| w >> 31 == 1) {
                ctx.inst(Inst::super_call_spread(Operand::Reg(result_reg), &words));
            } else {
                let mut static_regs = words;
                let first_arg_reg = if static_regs.is_empty() { 0u32 } else { pack_arg_regs(&mut static_regs, ctx) };
                ctx.inst(Inst::super_call(
                    Operand::Reg(result_reg),
                    Operand::Reg(first_arg_reg),
                    static_regs.len() as u8,
                ));
            }
            if let Some(mut field_buffer) = ctx.field_buffer.take() {
                let insert_inst = ctx.insts.len();
                ctx.insts.append(&mut field_buffer.insts);
                for (label, relative) in field_buffer.labels {
                    ctx.labels.set_label_pos(label, insert_inst + relative);
                }
            }
            return Ok(result_reg);
        }
        let callee_stripped = strip_parentheses(&call.callee);
        let (callee_reg, this_reg) = match callee_stripped {
            Expression::PrivateFieldExpression(member) => {
                let obj_reg = self.emit_expression(&member.object, ctx)?;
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
            Expression::StaticMemberExpression(member) => {
                if matches!(&member.object, Expression::Super(_)) {
                    let this_reg = self.emit_super_this(ctx)?;
                    let prop_name = member.property.name.as_str();
                    let idx = ctx.add_constant(Constant::String(prop_name.to_string()));
                    let key_reg = ctx.alloc_reg();
                    ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
                    let callee_reg = self.emit_super_get(this_reg, key_reg, ctx);
                    (callee_reg, this_reg)
                } else {
                    let obj_reg = self.emit_expression(&member.object, ctx)?;
                    let prop_name = member.property.name.as_str();
                    let idx = ctx.add_constant(Constant::String(prop_name.to_string()));
                    let key_reg = ctx.alloc_reg();
                    ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
                    let callee_reg = ctx.alloc_reg();
                    ctx.inst(Inst::new(
                        OpCode::LOAD_VAR,
                        Operand::Reg(callee_reg),
                        Operand::Reg(obj_reg),
                        Operand::None,
                    ));
                    ctx.inst(Inst::ic_get(Operand::Reg(callee_reg), Operand::Reg(key_reg)));
                    (callee_reg, obj_reg)
                }
            }
            Expression::ComputedMemberExpression(member) => {
                if matches!(&member.object, Expression::Super(_)) {
                    let this_reg = self.emit_super_this(ctx)?;
                    let key_reg = self.emit_expression(&member.expression, ctx)?;
                    let callee_reg = self.emit_super_get(this_reg, key_reg, ctx);
                    (callee_reg, this_reg)
                } else {
                    let obj_reg = self.emit_expression(&member.object, ctx)?;
                    // 常量字符串键折叠为 IC 静态路径：callee 寄存器独立于对象，this 保留对象。
                    if let Some(key) = crate::expr::member::computed_const_key(&member.expression) {
                        let idx = ctx.add_constant(Constant::String(key));
                        let key_reg = ctx.alloc_reg();
                        ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
                        let callee_reg = ctx.alloc_reg();
                        ctx.inst(Inst::new(
                            OpCode::LOAD_VAR,
                            Operand::Reg(callee_reg),
                            Operand::Reg(obj_reg),
                            Operand::None,
                        ));
                        ctx.inst(Inst::ic_get(Operand::Reg(callee_reg), Operand::Reg(key_reg)));
                        (callee_reg, obj_reg)
                    } else {
                        let key_reg = self.emit_expression(&member.expression, ctx)?;
                        let callee_reg = ctx.alloc_reg();
                        ctx.inst(Inst::new(
                            OpCode::GET_PROP_DYNAMIC,
                            Operand::Reg(obj_reg),
                            Operand::Reg(key_reg),
                            Operand::Reg(callee_reg),
                        ));
                        (callee_reg, obj_reg)
                    }
                }
            }
            Expression::ChainExpression(chain) => {
                // 括号链 callee（`(a?.b)()`）：值取链结果，this 取链最内基址。
                let callee_reg = self.emit_chain_element(&chain.expression, None, ctx)?;
                let this_reg = self.emit_chain_base_this(chain, ctx)?;
                (callee_reg, this_reg)
            }
            _ => {
                let callee_reg = self.emit_expression(callee_stripped, ctx)?;
                let this_idx = ctx.add_constant(Constant::Undefined);
                let this_reg = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(this_reg), this_idx));
                (callee_reg, this_reg)
            }
        };
        let words = self.emit_call_args(&call.arguments, ctx)?;
        if words.iter().any(|w| w >> 31 == 1) {
            // 任一实参是 spread → 运行期物化完整实参（有序字逐个读寄存器 / 迭代展开）。
            ctx.inst(Inst::call_spread(Operand::Reg(callee_reg), Operand::Reg(this_reg), &words));
        } else {
            let mut static_regs = words;
            let op = match strip_parentheses(&call.callee) {
                // 仅未遮蔽的内置名才用 CALL_NATIVE；局部声明覆盖后走通用 CALL。
                Expression::Identifier(ident)
                    if ctx.is_builtin(ident.name.as_str()) && !ctx.is_local_shadowing_builtin(ident.name.as_str()) =>
                {
                    OpCode::CALL_NATIVE
                }
                _ => OpCode::CALL,
            };
            // 直接 eval 调用在实参末尾追加环境寄存器、with 链寄存器与标记寄存器：
            // 环境寄存器承载调用点物化的调用方词法环境对象（仅调用方帧存在时物化，
            // 否则 undefined），with 链寄存器承载调用点 with 栈各层域对象打包的数组
            // （栈空时为 undefined），标记寄存器供运行期判定直接调用形态并剥除三个
            // 寄存器后按调用方严格性路由。判定与内置名检查同源：裸 eval 标识符
            // （剥括号壳后）且未遮蔽内置名即直接调用。
            let is_direct_eval = op == OpCode::CALL_NATIVE
                && matches!(strip_parentheses(&call.callee), Expression::Identifier(ident) if ident.name.as_str() == "eval");
            // 直接 eval 的环境寄存器、写回名单与声明 overlay：写回名单在调用指令之后
            // 发射读回；overlay 在写回后压入调用方 with 栈。
            let mut eval_env: Option<(u32, Vec<EvalWritebackEntry>, u32, bool)> = None;
            if is_direct_eval {
                // 直接 eval 帧 this = 调用方帧 this 槽（规范 EvalCallBody 以调用方 this
                // 作新执行上下文 this：严格裸调 undefined、方法调用随 receiver、模块顶层
                // undefined）。裸调 arm 的 this 操作数是 undefined 常量，不携带调用方
                // this，此处重载本帧 this 槽；运行期 dispatch 经该寄存器取调用方 this。
                ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(this_reg), Operand::This, Operand::None));
                // 七个隐藏寄存器（环境、with 链、标记、lex、nodel、const、overlay）
                // 在实参块之后、物化临时寄存器之前连续预分配：static_regs 保持连续，
                // pack_arg_regs 走零拷贝路径，环境对象直接落环境寄存器。物化临时寄存器
                // 插在中间会让 static_regs 非连续，pack 暂存载体被 regalloc 着色进绑定
                // 寄存器死窗口（物化读取后、写回写入前）；eval 抛错展开跳过写回时绑定
                // 寄存器会留在载体值。
                let env_reg = ctx.alloc_reg();
                let with_chain_reg = ctx.alloc_reg();
                let marker_reg = ctx.alloc_reg();
                let lex_reg = ctx.alloc_reg();
                let nodel_reg = ctx.alloc_reg();
                let const_reg = ctx.alloc_reg();
                let overlay_reg = ctx.alloc_reg();
                let mat = self.emit_direct_eval_env(env_reg, lex_reg, nodel_reg, const_reg, overlay_reg, ctx)?;
                self.emit_eval_with_chain(ctx, mat.chain_wrap, with_chain_reg);
                static_regs.push(env_reg);
                static_regs.push(with_chain_reg);
                static_regs.push(marker_reg);
                static_regs.push(mat.lex);
                static_regs.push(mat.nodel);
                static_regs.push(mat.const_map);
                static_regs.push(mat.overlay);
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
            // 直接 eval 写回：调用返回后把环境对象属性读回本帧绑定，eval 内
            // 对调用方绑定的裸写由此对调用方帧可见。写回发射在调用指令之后，靠运行时
            // 顺序在窗口恢复之后执行。cell 条目读回进 cell：物化侧对已捕获绑定写
            // cell 现值（TDZ 落哨兵），eval 裸写更值后读回 cell 使调用方可见；
            // eval 未写该名时读回值与 cell 现值相同，写回无副作用。
            if let Some((_env_reg, writeback, overlay, push_overlay)) = eval_env {
                for (key_idx, reg, cell_idx, obj_reg, uv_pos) in writeback {
                    let key_reg = ctx.alloc_reg();
                    ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));
                    let val_reg = ctx.alloc_reg();
                    ctx.inst(Inst::new(
                        OpCode::GET_PROP,
                        Operand::Reg(obj_reg),
                        Operand::Reg(val_reg),
                        Operand::Reg(key_reg),
                    ));
                    if let Some(uv) = uv_pos {
                        // TDZ 哨兵守卫：cell 在调用点处于 TDZ 时环境对象持哨兵串，
                        // 直接写回会把 cell 初始化成哨兵串（后续读到串而非抛）。
                        // 非哨兵才写回共享 cell。
                        let sentinel_reg = ctx.alloc_reg();
                        let sentinel_idx =
                            ctx.add_constant(Constant::String(oxide_bytecode::opcode::EVAL_TDZ_SENTINEL.to_string()));
                        ctx.inst(Inst::load_const(Operand::Reg(sentinel_reg), sentinel_idx));
                        let eq_reg = ctx.alloc_reg();
                        ctx.inst(Inst::new(
                            OpCode::STRICT_EQ,
                            Operand::Reg(eq_reg),
                            Operand::Reg(val_reg),
                            Operand::Reg(sentinel_reg),
                        ));
                        let store_label = ctx.next_label_id();
                        ctx.inst(Inst::jmp_if_false(eq_reg, store_label));
                        let end_label = ctx.next_label_id();
                        ctx.inst(Inst::jmp(end_label));
                        ctx.labels.set_label_pos(store_label, ctx.insts.len());
                        ctx.inst(Inst::new(
                            OpCode::STORE_UPVALUE,
                            Operand::Imm(0),
                            Operand::Reg(val_reg),
                            Operand::Imm(uv),
                        ));
                        ctx.labels.set_label_pos(end_label, ctx.insts.len());
                    } else if let Some(ci) = cell_idx {
                        // 同哨兵守卫：TDZ 期物化的哨兵不写回 cell。
                        let sentinel_reg = ctx.alloc_reg();
                        let sentinel_idx =
                            ctx.add_constant(Constant::String(oxide_bytecode::opcode::EVAL_TDZ_SENTINEL.to_string()));
                        ctx.inst(Inst::load_const(Operand::Reg(sentinel_reg), sentinel_idx));
                        let eq_reg = ctx.alloc_reg();
                        ctx.inst(Inst::new(
                            OpCode::STRICT_EQ,
                            Operand::Reg(eq_reg),
                            Operand::Reg(val_reg),
                            Operand::Reg(sentinel_reg),
                        ));
                        let store_label = ctx.next_label_id();
                        ctx.inst(Inst::jmp_if_false(eq_reg, store_label));
                        let end_label = ctx.next_label_id();
                        ctx.inst(Inst::jmp(end_label));
                        ctx.labels.set_label_pos(store_label, ctx.insts.len());
                        ctx.inst(Inst::new(
                            OpCode::CELL_SET,
                            Operand::None,
                            Operand::Reg(val_reg),
                            Operand::Imm(ci as u16),
                        ));
                        ctx.labels.set_label_pos(end_label, ctx.insts.len());
                    } else {
                        ctx.inst(Inst::inst_mov(Operand::Reg(reg), Operand::Reg(val_reg)));
                    }
                }
                // 声明 overlay：overlay 以调用方变量环境身份压入 with 栈最外层
                // （bottom 插入）：位于调用方全部 with 层之外（node 口径 with 对象
                // 遮蔽变量环境名），with 语句体的 pop_with 仍弹自身层，overlay 随帧
                // 持久。调用返回后的自由读写经它动态命中（sloppy 语义声明落调用方
                // 变量环境）。深度取本帧自有作用域下界：自有绑定（下标 >=
                // own_scope_floor）判内部走静态解析，不被 overlay 与更外 with 链
                // 遮蔽；eval 声明的名（符号表无绑定）判外部走动态命中。
                // cell 用帧入口预置槽（dominate 全帧，分支跳转跳过调用点时消费端
                // 仍读到空对象）；CELL_SET 把真实 overlay 对象原位覆写进 cell，cell
                // 身份不变。无预置槽的帧（eval 脚本帧等）回退调用点新建。
                if push_overlay {
                    let cell_idx = match ctx.eval_overlay_cell {
                        Some(c) => {
                            ctx.inst(Inst::new(
                                OpCode::CELL_SET,
                                Operand::None,
                                Operand::Reg(overlay),
                                Operand::Imm(c as u16),
                            ));
                            c
                        }
                        None => {
                            let c = ctx.alloc_cell_idx();
                            ctx.inst(Inst::new(
                                OpCode::MAKE_CELL_FRESH,
                                Operand::Reg(overlay),
                                Operand::Imm(c as u16),
                                Operand::None,
                            ));
                            c
                        }
                    };
                    ctx.push_with_bottom(overlay, cell_idx, ctx.bindings.own_scope_floor);
                }
            }
        }
        let result_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(result_reg), Operand::None, Operand::None));
        Ok(result_reg)
    }

    pub(crate) fn emit_call_domain(&self, expr: &Expression, ctx: &mut CompileCtx) -> Result<u32, CompileError> {
        match expr {
            Expression::CallExpression(call) => self.emit_call_expression(call, ctx),
            _ => self.emit_unsupported_expression(expr, ctx),
        }
    }

    /// 括号链 callee 的 this 绑定：取链最内基址寄存器，判不出给 undefined。
    pub(crate) fn emit_chain_base_this(
        &self, chain: &ChainExpression, ctx: &mut CompileCtx,
    ) -> Result<u32, CompileError> {
        match self.chain_base_reg(&chain.expression, ctx)? {
            Some(reg) => Ok(reg),
            None => {
                let idx = ctx.add_constant(Constant::Undefined);
                let reg = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(reg), idx));
                Ok(reg)
            }
        }
    }

    /// 沿链元素下钻到最内基址表达式并发射；调用结尾的链无成员基址，返回 None。
    pub(crate) fn chain_base_reg(
        &self, element: &ChainElement, ctx: &mut CompileCtx,
    ) -> Result<Option<u32>, CompileError> {
        match element {
            ChainElement::StaticMemberExpression(member) => self.chain_object_base(&member.object, ctx),
            ChainElement::ComputedMemberExpression(member) => self.chain_object_base(&member.object, ctx),
            ChainElement::PrivateFieldExpression(member) => self.chain_object_base(&member.object, ctx),
            ChainElement::CallExpression(_) | ChainElement::TSNonNullExpression(_) => Ok(None),
        }
    }

    /// 链成员 object 的基址：嵌套链继续下钻，其余直接发射。
    pub(crate) fn chain_object_base(
        &self, object: &Expression, ctx: &mut CompileCtx,
    ) -> Result<Option<u32>, CompileError> {
        match object {
            Expression::ChainExpression(chain) => self.chain_base_reg(&chain.expression, ctx),
            Expression::StaticMemberExpression(member) => Ok(Some(self.emit_expression(&member.object, ctx)?)),
            Expression::ComputedMemberExpression(member) => Ok(Some(self.emit_expression(&member.object, ctx)?)),
            Expression::PrivateFieldExpression(member) => Ok(Some(self.emit_expression(&member.object, ctx)?)),
            _ => Ok(Some(self.emit_expression(object, ctx)?)),
        }
    }
}

/// 把调用参数打包到连续寄存器块（VM 按 `regs[first_arg + i]` 连续读参数）。
/// 各参数由独立 vreg 承载，复杂表达式（对象/数组字面量、嵌套调用）的临时寄存器
/// 会使参数 vreg 不连续——检测到不连续时用 MOV 打包到新连续块。
/// 返回首参寄存器；参数为空时返回 0。
pub(crate) fn pack_arg_regs(arg_regs: &mut [u32], ctx: &mut CompileCtx) -> u32 {
    let consecutive = arg_regs.windows(2).all(|w| w[1] == w[0] + 1);
    if consecutive {
        return arg_regs[0];
    }
    // 预留连续块（单调 alloc_reg 保证 base..base+n 连续）
    let base = ctx.alloc_reg();
    for _ in 1..arg_regs.len() {
        ctx.alloc_reg();
    }
    for (i, &reg) in arg_regs.iter().enumerate() {
        ctx.inst(Inst::inst_mov(Operand::Reg(base + i as u32), Operand::Reg(reg)));
    }
    base
}

/// 剥除表达式外层的括号节点返回内核表达式：oxc 的 AST 保留括号节点，调用点的
/// 直接 eval 判定与内置名匹配须先剥壳再判裸标识符（`(eval)(...)` 与 `eval(...)`
/// 同走直接调用协议）。
pub(crate) fn strip_parentheses<'a, 'b>(expr: &'b Expression<'a>) -> &'b Expression<'a> {
    let mut current = expr;
    while let Expression::ParenthesizedExpression(p) = current {
        current = &p.expression;
    }
    current
}

impl Emitter {
    /// 直接 eval 调用的调用方词法环境物化：把调用方帧的可见绑定物化为环境对象
    /// 写入 `dst_reg`，供运行期剥出后经隐藏实参通道传给 eval 内置；同时返回
    /// 写回名单，供调用方在调用指令之后把环境对象属性读回本帧绑定寄存器。
    ///
    /// # 步骤
    /// 1. 收集可见绑定：按「最近可见绑定」从符号表收集全部绑定名，过滤隐式全局
    ///    槽（其值存储本就是全局对象属性）、宿主帧作用域 0 的全局层名（顶层
    ///    var/函数声明值存储在 global 上，顶层 let/const/class 真源在全局词法
    ///    镜像，eval 读写回退全局路径已可达）与合成形参名（eval 自身接收环境
    ///    的形参，不是调用方绑定）。eval 脚本帧的作用域 0 不排除：其顶层声明
    ///    是 eval 帧自声明，var/函数名经 tier 名集过滤排除，词法名是 eval 帧
    ///    自有词法环境的绑定，入环境对象供内层 eval 读取。过滤后为空时写
    ///    undefined：eval 代码的自由标识符按全局解析，行为不变。
    /// 2. 按名字排序建稳定键序，NEW_OBJECT 携带键常量表一次预建 shape，
    ///    逐绑定 SET_PROP_BATCH 纯槽写（属性可写可枚举可配置）。
    /// 3. 值来源按绑定类别分流：继承进本帧作用域 0 的条目优先读本帧 upvalue 表
    ///    的 cell 现值（eval 可见继承名注入点建好的 upvalue；TDZ 交给 cell 的
    ///    运行期语义，未初始化 cell 抛 ReferenceError），upvalue 表未命中回退既有
    ///    分流；其余绑定写当前寄存器值（值快照，覆盖 var 初值与已初始化词法
    ///    绑定）；cell 承载的已初始化绑定读 cell 现值（宽容臂：运行期未初始化
    ///    落哨兵串），TDZ 绑定写哨兵串（内层 eval 帧读到哨兵按 TDZ 语义抛
    ///    ReferenceError）。
    /// 4. 构建写回名单返回调用方：条目为（键常量下标，绑定寄存器，cell 索引）。
    ///    过滤两条：寄存器低于 reserved_reg_start 的继承副本剔除（本帧死槽，
    ///    活存储在其 cell，写回无意义）；未初始化 TDZ 条目剔除（无值可写回）。
    ///    cell 条目保留并标记，调用方写回发射读回进 cell（TDZ 哨兵守卫）：
    ///    物化侧对已初始化 cell 条目读 cell 现值，eval 未写该名时读回值与
    ///    cell 现值相同，写回无副作用。
    ///
    /// # 边界与前提
    /// - 调用方帧存在即符号表可用；全局脚本域的顶层声明经步骤 1 过滤排除。
    /// - 同名多作用域绑定只收集最近可见一条，与静态读路径的遮蔽判定一致。
    /// - 物化发射在调用实参之后、call 指令之前，环境对象快照调用时刻的绑定值；
    ///   写回序列由调用方发射在 call 指令之后。
    ///
    /// # 副作用
    /// - 消耗 dst_reg 与若干临时寄存器、常量槽；指令流追加物化序列；
    ///   写回名单返回调用方发射，本函数不发读回指令。
    fn emit_direct_eval_env(
        &self, dst_reg: u32, lex_reg: u32, nodel_reg: u32, const_reg: u32, overlay_reg: u32, ctx: &mut CompileCtx,
    ) -> Result<EvalEnvMaterialized, CompileError> {
        // 嵌套分支：调用点处于带环境的 eval 帧内时，内层 eval 的调用方环境就是
        // 外层环境对象本身（合成形参寄存器），不新建物化对象，见 emit_nested_eval_env。
        if let Some(e1_reg) = ctx.eval_env_reg() {
            return self.emit_nested_eval_env(dst_reg, lex_reg, nodel_reg, const_reg, overlay_reg, e1_reg, ctx);
        }
        // 收集可见绑定并携带环境记录，按名字排序得到稳定键序（映射遍历序不稳定）。
        let bindings = ctx.scopes.symbols.collect_visible_bindings_with_env();
        let capture_env = CaptureEnv::from_ctx(ctx, ctx.env_kind(ctx.frame_env()));
        let mut outer_envs: std::collections::HashSet<EnvRecordId> = capture_env.parents.into_iter().collect();
        outer_envs.retain(|env| !ctx.is_frame_env(*env));
        // @@eval_lexical 名集：调用方帧的词法绑定（函数自顶层与块级 let/const/class），
        // 供带环境的直接 eval 做 HasLexicalDeclaration 检查。排除：合成形参名、隐式
        // 全局槽与继承拷贝（全局词法环境的真源是镜像，顶层直接 eval 由
        // CHECK_VAR_LEX_COLLISION 的全局镜像检查覆盖）。eval 脚本帧的根环境不排除：
        // 其顶层词法声明是 eval 帧自有词法环境的绑定，无镜像存储，内层 eval 的撞
        // 词法检查只能命中这份名集。TDZ 绑定的词法标志在预声明时就位，TDZ 期碰撞
        // 同样命中。
        let mut lexical_names: Vec<String> = bindings
            .iter()
            .filter(|(name, binding, _, env)| {
                (!ctx.is_frame_env(*env) || ctx.is_eval_script || !ctx.is_global_scope)
                    && binding.lexical
                    && !binding.inherited
                    && !outer_envs.contains(env)
                    && !ctx.is_implicit_global_reg(binding.reg)
                    && Some(name.as_str()) != ctx.eval_env_param.as_deref()
            })
            .map(|(name, _, _, _)| name.clone())
            .collect();
        lexical_names.sort();
        lexical_names.dedup();
        let mut entries: Vec<EvalEnvEntry> = bindings
            .into_iter()
            .filter(|(name, _, _, _)| Some(name.as_str()) != ctx.eval_env_param.as_deref())
            .filter(|(_, _, _, env)| !ctx.is_frame_env(*env) || ctx.is_eval_script || !ctx.is_global_scope)
            // 宿主帧的全局层 var/函数名不进环境对象：唯一存储是全局对象属性，直接
            // eval 对这些名字的读写回退全局对象。继承拷贝与脚本帧根环境自声明都
            // 按此排除；函数帧自声明留在环境对象。词法绑定豁免 tier 名集过滤。
            .filter(|(name, binding, _, env)| {
                !(ctx.decl.global_tier_names.contains(name.as_str())
                    && binding.decl == BindingDecl::Var
                    && (binding.inherited || (ctx.is_frame_env(*env) && (ctx.is_eval_script || ctx.is_global_scope))))
            })
            // 全局层继承词法名不进环境对象：唯一真源是全局词法镜像。已注入本帧
            // upvalue 捕获的名字豁免：cell 是真源，快照与写回经 upvalue 通道同步。
            .filter(|(name, binding, _, _)| {
                !(binding.lexical
                    && binding.inherited
                    && ctx.global_lexical_root
                    && ctx.bindings.inherited_outer_names.get(name.as_str()) == Some(&0)
                    && !ctx.current_upvalue_captures.iter().any(|u| u.name == name.as_str()))
            })
            .filter(|(_, binding, _, _)| !ctx.is_implicit_global_reg(binding.reg))
            .map(|(name, binding, _, env)| {
                // 占位标记：cell 承载或未初始化的绑定。写循环据此分流：继承条目
                // 选宽容/严格 upvalue 臂，非继承 TDZ 条目写哨兵串，cell 承载的
                // 已初始化条目读 cell 现值。
                let placeholder = binding.cell_idx.is_some() || !binding.initialized;
                (
                    name,
                    binding.reg,
                    placeholder,
                    binding.inherited,
                    binding.cell_idx,
                    binding.initialized,
                    binding.is_const,
                    env,
                )
            })
            .collect();
        // 调用方帧的 upvalue 捕获也进环境对象：函数帧的自由名经作用域链对 eval
        // 可见（node 口径），快照须覆盖。值来源 = cell 现值（宽容臂：TDZ 落哨兵，
        // eval 帧读取时惰性抛）；写回经 STORE_UPVALUE 写共享 cell。已在条目集的名
        // （本帧自有作用域遮蔽）与合成形参名跳过。
        let mut uv_entries: Vec<EvalEnvEntry> = Vec::new();
        let uv_names: Vec<(String, bool)> = ctx
            .current_upvalue_captures
            .iter()
            .map(|u| (u.name.clone(), ctx.lookup_const_flag(&u.name)))
            .collect();
        for (name, is_const) in uv_names {
            if entries.iter().any(|(n, ..)| n == &name) {
                continue;
            }
            if Some(name.as_str()) == ctx.eval_env_param.as_deref() {
                continue;
            }
            // 全局层名不进环境对象（与绑定条目同规则）：顶层 var/函数声明的唯一
            // 存储是全局对象属性，eval 帧回退全局解析正确；全局词法镜像名真源在
            // 镜像，upvalue cell 可能从未初始化（var 捕获 cell 无声明点写）。
            if ctx.decl.global_tier_names.contains(name.as_str()) {
                continue;
            }
            if ctx.global_lexical_root && ctx.bindings.inherited_outer_names.get(name.as_str()) == Some(&0) {
                continue;
            }
            let reg = ctx.alloc_reg();
            uv_entries.push((name, reg, true, true, None, true, is_const, ctx.frame_env()));
        }
        entries.extend(uv_entries);
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        // 链内标记：调用点 with 栈最内非环境层为帧自有 with 语句（Frame 层且深度
        // >= 1）时，with 对象在调用方帧环境之内，环境对象挂真值；动态编译入口读取
        // 它决定 eval 帧环境层/链层压栈序。继承层（Upvalue 或物化深度 0）不挂
        // （缺省假，环境层最内）。
        let env_end = if ctx.is_eval_script_with_env {
            ctx.control_flow.with_stack.len().saturating_sub(1)
        } else {
            ctx.control_flow.with_stack.len()
        };
        let chain_inner = env_end > 0
            && matches!(ctx.control_flow.with_stack[env_end - 1].1, WithSrc::Frame { .. })
            && ctx.control_flow.with_stack[env_end - 1].3 >= 1;
        // 链内形态拆分物化：块级绑定（作用域下标 > own_scope_floor）入块对象，帧级
        // 绑定留在环境对象。链数组按 [环境对象, with 链层, 块对象] 排布：块对象最
        // 内，块级词法绑定先于 with 对象命中，与 node 的块环境在 with 对象之内
        // 一致；帧级绑定被 with 对象遮蔽（with 对象环境记录在函数环境之内）。
        // 继承形态保持单对象（环境层最内）。
        // partition 首元素为谓词真侧：块环境条目入块对象，帧环境条目留环境对象。
        let (block_entries, frame_entries): (Vec<_>, Vec<_>) = if chain_inner {
            entries
                .into_iter()
                .partition(|(_, _, _, _, _, _, _, env)| ctx.is_block_env(*env))
        } else {
            (Vec::new(), entries)
        };

        // 空绑定集：调用方帧存在（函数帧或 eval 脚本帧）时物化空对象——has_env
        // 成立，声明落环境对象与 overlay（node 把 sloppy eval 的 var 落调用方变量
        // 环境，全局对象不动），调用返回后的读取经 overlay 见声明值。顶层脚本域
        // （无帧）仍写 undefined：eval 代码自由标识符按全局解析，行为不变。
        if frame_entries.is_empty() && block_entries.is_empty() {
            if !ctx.is_global_scope || ctx.is_eval_script {
                ctx.inst(Inst::new(OpCode::NEW_OBJECT, Operand::Reg(dst_reg), Operand::None, Operand::None));
                self.emit_eval_name_array(lex_reg, &[], ctx);
                self.emit_eval_name_array(nodel_reg, &[], ctx);
                self.emit_eval_name_map(const_reg, &[], ctx);
                ctx.inst(Inst::new(OpCode::NEW_OBJECT, Operand::Reg(overlay_reg), Operand::None, Operand::None));
                return Ok(EvalEnvMaterialized {
                    writeback: Vec::new(),
                    chain_wrap: None,
                    overlay: overlay_reg,
                    lex: lex_reg,
                    nodel: nodel_reg,
                    const_map: const_reg,
                    push_overlay: true,
                });
            }
            let idx = ctx.add_constant(Constant::Undefined);
            for reg in [dst_reg, lex_reg, nodel_reg, const_reg, overlay_reg] {
                ctx.inst(Inst::load_const(Operand::Reg(reg), idx));
            }
            return Ok(EvalEnvMaterialized {
                writeback: Vec::new(),
                chain_wrap: None,
                overlay: overlay_reg,
                lex: lex_reg,
                nodel: nodel_reg,
                const_map: const_reg,
                push_overlay: false,
            });
        }

        // 物化助手按（名, 寄存器, 占位, 继承, cell, 初始化, const）七元组消费；
        // 作用域下标仅用于上面的拆分，剥离后传入。
        let strip_scope = |entries: Vec<EvalEnvEntry>| {
            entries
                .into_iter()
                .map(|(name, reg, placeholder, inherited, cell_idx, initialized, is_const, _)| {
                    (name, reg, placeholder, inherited, cell_idx, initialized, is_const)
                })
                .collect::<Vec<_>>()
        };
        let mut writeback = self.materialize_eval_entries(strip_scope(frame_entries), dst_reg, ctx);
        let block_reg = if block_entries.is_empty() {
            None
        } else {
            let r = ctx.alloc_reg();
            writeback.extend(self.materialize_eval_entries(strip_scope(block_entries), r, ctx));
            Some(r)
        };
        // 词法名集数组进 lex 合成形参寄存器：撞词法检查与快照成员探测的扫描素材。
        self.emit_eval_name_array(lex_reg, &lexical_names, ctx);
        // nodel/const 寄存器承载环境对象物化挂出的同对象（帧级数组/映射），嵌套
        // eval 经寄存器就地并集刷新对外层可见；E1 未挂（帧级无该类名）时寄存器
        // 为 undefined，内层探测与写门宽容。
        let fetch_obj_prop = |obj: u32, key: &str, dst: u32, ctx: &mut CompileCtx| {
            let key_reg = ctx.alloc_reg();
            let key_idx = ctx.add_constant(Constant::String(key.to_string()));
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));
            ctx.inst(Inst::new(OpCode::GET_PROP, Operand::Reg(obj), Operand::Reg(dst), Operand::Reg(key_reg)));
        };
        fetch_obj_prop(dst_reg, "nodel", nodel_reg, ctx);
        fetch_obj_prop(dst_reg, "const", const_reg, ctx);
        // 声明 overlay：本次 eval 的 var/函数声明追加落点，NEW_OBJECT 新建。
        ctx.inst(Inst::new(OpCode::NEW_OBJECT, Operand::Reg(overlay_reg), Operand::None, Operand::None));
        // @@eval_lexical 名集挂环境对象隐藏属性（旧协议并行）：NEW_ARRAY 预置个数，
        // SET_ELEM 逐名写入，SET_PROP_DYNAMIC 挂在属性区尾部。
        if !lexical_names.is_empty() {
            let arr_reg = ctx.alloc_reg();
            self.emit_eval_name_array(arr_reg, &lexical_names, ctx);
            let key_reg = ctx.alloc_reg();
            let lex_key_idx = ctx.add_constant(Constant::String(oxide_bytecode::opcode::EVAL_LEXICAL_KEY.to_string()));
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), lex_key_idx));
            ctx.inst(Inst::new(
                OpCode::SET_PROP_DYNAMIC,
                Operand::Reg(dst_reg),
                Operand::Reg(key_reg),
                Operand::Reg(arr_reg),
            ));
        }
        // 链内标记挂环境对象（旧协议并行）：动态编译入口读取它决定 eval 帧的链包裹压栈序。
        if chain_inner {
            let key_reg = ctx.alloc_reg();
            let key_idx = ctx.add_constant(Constant::String(oxide_bytecode::opcode::EVAL_CHAIN_INNER_KEY.to_string()));
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));
            let val_reg = ctx.alloc_reg();
            let true_idx = ctx.add_constant(Constant::Boolean(true));
            ctx.inst(Inst::load_const(Operand::Reg(val_reg), true_idx));
            ctx.inst(Inst::new(
                OpCode::SET_PROP_DYNAMIC,
                Operand::Reg(dst_reg),
                Operand::Reg(key_reg),
                Operand::Reg(val_reg),
            ));
        }
        Ok(EvalEnvMaterialized {
            writeback,
            chain_wrap: chain_inner.then_some((dst_reg, block_reg)),
            overlay: overlay_reg,
            lex: lex_reg,
            nodel: nodel_reg,
            const_map: const_reg,
            push_overlay: true,
        })
    }

    /// 名字集数组发射：NEW_ARRAY 预置个数，SET_ELEM 逐名写入。
    fn emit_eval_name_array(&self, dst: u32, names: &[String], ctx: &mut CompileCtx) {
        ctx.inst(Inst::new(
            OpCode::NEW_ARRAY,
            Operand::Reg(dst),
            Operand::Imm(names.len() as u16),
            Operand::None,
        ));
        for (i, name) in names.iter().enumerate() {
            let val_reg = ctx.alloc_reg();
            let name_idx = ctx.add_constant(Constant::String(name.clone()));
            ctx.inst(Inst::load_const(Operand::Reg(val_reg), name_idx));
            let idx_reg = ctx.alloc_reg();
            let idx_const = ctx.add_constant(Constant::Int(i as i32));
            ctx.inst(Inst::load_const(Operand::Reg(idx_reg), idx_const));
            ctx.inst(Inst::new(
                OpCode::SET_ELEM,
                Operand::Reg(dst),
                Operand::Reg(idx_reg),
                Operand::Reg(val_reg),
            ));
        }
    }

    /// const 名映射发射：NEW_OBJECT 键常量表一次预建 shape，逐条目 SET_PROP_BATCH
    /// 写 true。
    fn emit_eval_name_map(&self, dst: u32, names: &[String], ctx: &mut CompileCtx) {
        let key_idxs: Vec<u32> = names
            .iter()
            .map(|n| u32::from(ctx.add_constant(Constant::String(n.clone()))))
            .collect();
        ctx.inst(Inst::new_object(Operand::Reg(dst), key_idxs.len() as u32, &key_idxs));
        let true_reg = ctx.alloc_reg();
        let true_idx = ctx.add_constant(Constant::Boolean(true));
        ctx.inst(Inst::load_const(Operand::Reg(true_reg), true_idx));
        for i in 0..names.len() {
            ctx.inst(Inst::set_prop_batch(Operand::Reg(dst), Operand::Reg(true_reg), i as u16));
        }
    }

    /// 帧入口预置 eval 声明 overlay cell：保留一个 cell 并把空对象放入。
    ///
    /// # 步骤
    /// 1. 分配 cell 下标（须在捕获集定号之后调用，避免与捕获 cell 撞号）。
    /// 2. 发射 NEW_OBJECT 空对象 + MAKE_CELL_FRESH 放入该 cell。
    ///
    /// # 边界与前提
    /// - 在帧指令流最前段调用（dominate 全帧）：overlay 的调用点压栈可被分支
    ///   跳转跳过（switch case 等），入口预置保证消费端 CELL_GET 时 cell 恒已
    ///   初始化；跳过路径读到空对象（无声明落下，语义正确）。
    /// - 幂等：一帧只预置一次，多个 eval 调用点共享同一 cell（调用点 CELL_SET
    ///   原位覆写为真实 overlay 对象，cell 身份不变，闭包捕获保值）。
    pub(crate) fn emit_eval_overlay_cell_init(&self, ctx: &mut CompileCtx) {
        if ctx.eval_overlay_cell.is_some() {
            return;
        }
        let cell_idx = ctx.alloc_cell_idx();
        let tmp = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::NEW_OBJECT, Operand::Reg(tmp), Operand::None, Operand::None));
        ctx.inst(Inst::new(
            OpCode::MAKE_CELL_FRESH,
            Operand::Reg(tmp),
            Operand::Imm(cell_idx as u16),
            Operand::None,
        ));
        ctx.eval_overlay_cell = Some(cell_idx);
    }

    /// 把一组 eval 环境条目物化成对象：NEW_OBJECT 键常量表一次预建 shape，逐条目
    /// SET_PROP_BATCH 写值，构建写回名单并挂 @@eval_const 隐藏属性。
    ///
    /// # 步骤
    /// 1. 值来源按绑定类别分流：继承条目优先读 upvalue cell 现值（TDZ 交给 cell
    ///    的运行期语义：未初始化 cell 抛 ReferenceError）；upvalue 表未命中回退既有
    ///    分流——TDZ 绑定写哨兵串（内层 eval 帧读到按 TDZ 语义抛 ReferenceError），
    ///    cell 承载的已初始化条目读 cell 现值，其余写寄存器值。
    /// 2. 写回条目（键常量下标，绑定寄存器，cell 索引，目标对象寄存器）：寄存器
    ///    不低于 reserved_reg_start 且已初始化者入列；cell 条目由调用点读回进
    ///    cell（TDZ 哨兵守卫），物化侧对已初始化 cell 条目读 cell 现值，读回写
    ///    cell 无副作用。
    /// 3. const 名集非空时建 @@eval_const 对象（名 → true）挂目标对象隐藏属性：
    ///    eval 帧动态写路径命中对象且名在集内抛 TypeError（node 的
    ///    Assignment to constant variable）。链对象不携该属性，写侧检查经 nullish
    ///    跳过。
    /// 4. 名集非空时建 @@eval_no_del 名字集数组挂目标对象隐藏属性：eval 帧内
    ///    delete 命中名集空操作返回 false 且属性保留（node 对调用方帧绑定是上下文
    ///    槽，delete 空操作、值保留）。帧级与块级对象各挂各的。
    ///
    /// # 副作用
    /// 指令流追加 NEW_OBJECT + 逐条目 SET_PROP_BATCH（+ @@eval_const 与
    /// @@eval_no_del 序列）；目标寄存器由调用方给定。
    fn materialize_eval_entries(
        &self, entries: Vec<EvalMaterializeEntry>, dst_reg: u32, ctx: &mut CompileCtx,
    ) -> Vec<EvalWritebackEntry> {
        let const_names: Vec<String> = entries
            .iter()
            .filter(|(_, _, _, _, _, _, is_const)| *is_const)
            .map(|(name, ..)| name.clone())
            .collect();
        // 删除保护名集：本对象全部条目名（调用方帧绑定随环境对象物化）。
        let no_del_names: Vec<String> = entries.iter().map(|(name, ..)| name.clone()).collect();
        // 建对象：键常量表随 NEW_OBJECT 一次预建 shape。
        let key_idxs: Vec<u32> = entries
            .iter()
            .map(|(name, ..)| u32::from(ctx.add_constant(Constant::String(name.clone()))))
            .collect();
        ctx.inst(Inst::new_object(Operand::Reg(dst_reg), key_idxs.len() as u32, &key_idxs));

        // 逐绑定写属性：值来源按绑定类别分流。
        let mut writeback: Vec<EvalWritebackEntry> = Vec::new();
        for (i, (name, reg, placeholder, inherited, cell_idx, initialized, _is_const)) in
            entries.into_iter().enumerate()
        {
            let uv_pos = inherited
                .then(|| ctx.current_upvalue_captures.iter().position(|u| u.name == name))
                .flatten();
            let val_reg = match uv_pos {
                Some(pos) => {
                    let tmp = ctx.alloc_reg();
                    // 占位条目（编译期 TDZ 的继承词法名）走宽容臂：cell 未初始化
                    // 落 TDZ 哨兵串，eval 未引用该名时调用点静默、引用时由 eval 帧
                    // 动态读抛 ReferenceError（node 惰性读取口径）；已初始化条目走
                    // 严格臂取 cell 现值。
                    let op = if placeholder { OpCode::LOAD_UPVALUE_TOLERANT } else { OpCode::LOAD_UPVALUE };
                    ctx.inst(Inst::new(op, Operand::Reg(tmp), Operand::Imm(pos as u16), Operand::None));
                    tmp
                }
                None => {
                    if !initialized {
                        // TDZ 条目写哨兵串：内层 eval 帧的环境层读到哨兵按 TDZ 语义
                        // 抛 ReferenceError（node 对调用方环境的惰性读取口径：引用的
                        // TDZ 名在读取时抛）。
                        let idx =
                            ctx.add_constant(Constant::String(oxide_bytecode::opcode::EVAL_TDZ_SENTINEL.to_string()));
                        let tmp = ctx.alloc_reg();
                        ctx.inst(Inst::load_const(Operand::Reg(tmp), idx));
                        tmp
                    } else if let Some(ci) = cell_idx {
                        // cell 承载的已初始化绑定（如被嵌套闭包捕获的模块顶层词法名）：
                        // 寄存器不是真源，物化 cell 现值。运行期 cell 可能未初始化
                        // （调用点发射在声明点后、运行在初始化前，如 switch 跳 case）：
                        // 走宽容臂落 TDZ 哨兵串，eval 未引用该名时调用点静默、引用时
                        // 由 eval 帧动态读按 TDZ 语义抛错（node 的惰性读取口径）。
                        let tmp = ctx.alloc_reg();
                        ctx.inst(Inst::new(
                            OpCode::CELL_GET_TOLERANT,
                            Operand::Reg(tmp),
                            Operand::Reg(reg),
                            Operand::Imm(ci as u16),
                        ));
                        tmp
                    } else {
                        reg
                    }
                }
            };
            ctx.inst(Inst::set_prop_batch(Operand::Reg(dst_reg), Operand::Reg(val_reg), i as u16));
            // 继承条目恒入写回名单：编译期初始化标志是拷贝时刻的陈旧值（父帧
            // 声明点前编译的子帧见 false），运行期 cell 可能已初始化；值经 upvalue
            // 通道，写回经 STORE_UPVALUE 落共享 cell，与绑定寄存器号无关。非继承
            // 条目沿用寄存器与初始化判据。
            if inherited || (reg >= ctx.reserved_reg_start && initialized) {
                writeback.push((key_idxs[i] as u16, reg, cell_idx, dst_reg, uv_pos.map(|p| p as u16)));
            }
        }
        // @@eval_no_del 保护名集：eval 帧内 delete 命中名集时空操作返回 false 且属性
        // 保留（node 对调用方帧绑定是上下文槽，delete 空操作、值保留），写回读现值
        // 无副作用。eval 帧自有声明不进调用方物化，不在集内，delete 照常。
        if !no_del_names.is_empty() {
            let arr_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::NEW_ARRAY,
                Operand::Reg(arr_reg),
                Operand::Imm(no_del_names.len() as u16),
                Operand::None,
            ));
            for (i, name) in no_del_names.iter().enumerate() {
                let val_reg = ctx.alloc_reg();
                let name_idx = ctx.add_constant(Constant::String(name.clone()));
                ctx.inst(Inst::load_const(Operand::Reg(val_reg), name_idx));
                let idx_reg = ctx.alloc_reg();
                let idx_const = ctx.add_constant(Constant::Int(i as i32));
                ctx.inst(Inst::load_const(Operand::Reg(idx_reg), idx_const));
                ctx.inst(Inst::new(
                    OpCode::SET_ELEM,
                    Operand::Reg(arr_reg),
                    Operand::Reg(idx_reg),
                    Operand::Reg(val_reg),
                ));
            }
            let key_reg = ctx.alloc_reg();
            let no_del_key_idx =
                ctx.add_constant(Constant::String(oxide_bytecode::opcode::EVAL_NO_DEL_KEY.to_string()));
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), no_del_key_idx));
            ctx.inst(Inst::new(
                OpCode::SET_PROP_DYNAMIC,
                Operand::Reg(dst_reg),
                Operand::Reg(key_reg),
                Operand::Reg(arr_reg),
            ));
        }
        // @@eval_const 隐藏属性：const 名 → true 的映射对象。
        if !const_names.is_empty() {
            let map_key_idxs: Vec<u32> = const_names
                .iter()
                .map(|n| u32::from(ctx.add_constant(Constant::String(n.clone()))))
                .collect();
            let map_reg = ctx.alloc_reg();
            ctx.inst(Inst::new_object(Operand::Reg(map_reg), map_key_idxs.len() as u32, &map_key_idxs));
            let true_reg = ctx.alloc_reg();
            let true_idx = ctx.add_constant(Constant::Boolean(true));
            ctx.inst(Inst::load_const(Operand::Reg(true_reg), true_idx));
            for i in 0..const_names.len() {
                ctx.inst(Inst::set_prop_batch(Operand::Reg(map_reg), Operand::Reg(true_reg), i as u16));
            }
            let key_reg = ctx.alloc_reg();
            let const_key_idx = ctx.add_constant(Constant::String(oxide_bytecode::opcode::EVAL_CONST_KEY.to_string()));
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), const_key_idx));
            ctx.inst(Inst::new(
                OpCode::SET_PROP_DYNAMIC,
                Operand::Reg(dst_reg),
                Operand::Reg(key_reg),
                Operand::Reg(map_reg),
            ));
        }
        writeback
    }

    /// 直接 eval 调用点的调用方 with 链打包：把调用点 with 栈各层域对象按栈序
    /// （最外在前）逐层取运行期现值，物化成数组寄存器返回；栈空写 undefined。
    /// 数组经隐藏实参通道到达 eval 帧，预置时逐元素物化进环境 cell 压成 with 层。
    ///
    /// # 边界与前提
    /// - 嵌套帧（带环境的 eval 帧）跳过最内层环境层：环境层的域对象是合成形参
    ///   寄存器，由环境实参自载，重复打包会在 eval 帧形成双层环境查询。链层按
    ///   栈序（最外在前）打包。
    /// - 逐层取值经 `fetch_with_obj_at`：Frame 层发 CELL_GET 取环境 cell 现值，
    ///   Upvalue 层发 LOAD_UPVALUE，发射序即数组下标序。
    ///
    /// # 副作用
    /// - 指令流追加逐层取值与 NEW_ARRAY/SET_ELEM 打包序列；消耗若干临时寄存器。
    fn emit_eval_with_chain(&self, ctx: &mut CompileCtx, chain_wrap: Option<(u32, Option<u32>)>, dst: u32) -> u32 {
        // 环境层位置由链内标记决定（[`CompileCtx::eval_env_outermost`]）：调用方帧
        // 自有 with 语句把链层压在环境层之内时环境层在 0 号（最外），否则恒在最内
        // （最后压入）。链内嵌套打包把环境对象（0 号槽）纳入内层链首，内层 chain
        // 0 号槽与环境指针相同即判链内；继承形态环境层在最内，打包跳过它。
        let (start, end) = if ctx.is_eval_script_with_env {
            if ctx.eval_env_outermost {
                (0usize, ctx.control_flow.with_stack.len())
            } else {
                (0usize, ctx.control_flow.with_stack.len().saturating_sub(1))
            }
        } else {
            (0usize, ctx.control_flow.with_stack.len())
        };
        let count = end - start;
        // 链内包裹：环境对象占 0 号槽（最外），块对象占末槽（最内），with 链层居中。
        // 无包裹（继承形态）时链层独占全部槽位。
        let wrap_extra = match &chain_wrap {
            Some((_, block)) => 1 + usize::from(block.is_some()),
            None => 0,
        };
        let total = count + wrap_extra;
        if total == 0 {
            let idx = ctx.add_constant(Constant::Undefined);
            ctx.inst(Inst::load_const(Operand::Reg(dst), idx));
            return dst;
        }
        ctx.inst(Inst::new(OpCode::NEW_ARRAY, Operand::Reg(dst), Operand::Imm(total as u16), Operand::None));
        let mut slot = 0usize;
        if let Some((frame_reg, _)) = chain_wrap {
            self.emit_chain_slot(dst, slot, frame_reg, ctx);
            slot += 1;
        }
        for level in start..end {
            let obj_reg = self.fetch_with_obj_at(ctx, level);
            self.emit_chain_slot(dst, slot, obj_reg, ctx);
            slot += 1;
        }
        if let Some((_, Some(block_reg))) = chain_wrap {
            self.emit_chain_slot(dst, slot, block_reg, ctx);
        }
        dst
    }

    /// 链数组单槽写入：槽下标常量 + SET_ELEM。
    fn emit_chain_slot(&self, dst: u32, slot: usize, val_reg: u32, ctx: &mut CompileCtx) {
        let idx_const = ctx.add_constant(Constant::Int(slot as i32));
        let idx_reg = ctx.alloc_reg();
        ctx.inst(Inst::load_const(Operand::Reg(idx_reg), idx_const));
        ctx.inst(Inst::new(
            OpCode::SET_ELEM,
            Operand::Reg(dst),
            Operand::Reg(idx_reg),
            Operand::Reg(val_reg),
        ));
    }

    /// 嵌套直接 eval 的环境继承：调用点处于带调用方环境的 eval 帧内时，内层
    /// eval 的调用方环境对象就是外层环境对象 E1（合成形参寄存器）本身。E1 已承载
    /// 调用方帧绑定快照与本帧（外层 eval）的全部声明写，继承它即让内层 eval 同时
    /// 看到调用方绑定与外层 eval 的声明，不新建物化对象。
    ///
    /// # 步骤
    /// 1. 收集本帧可见绑定：排除合成形参名与隐式全局槽；eval 帧无继承条目
    ///    （调用方帧的名字只存在于 E1 属性，不进本帧符号表），收集结果即本帧
    ///    自身声明与块级绑定。按名字排序得到稳定发射序。
    /// 2. dst_reg 拷贝 E1（MOV），经隐藏实参通道传给内层 eval。
    /// 3. 逐绑定刷新 E1 属性：已捕获且已初始化读 cell 现值（CELL_GET），未初始化
    ///    （TDZ 占位）写 undefined，其余写寄存器现值。本帧声明写在声明点已过时
    ///    （寄存器更值不落 E1），调用点刷新保证内层 eval 读到最新值；E1 既有同名
    ///    属性（调用方快照与本帧声明写）经 SET_PROP_DYNAMIC 的 PutValue 语义一律更值。
    /// 4. 构建写回名单：寄存器不低于 reserved_reg_start、已初始化且非 cell 的条目。
    ///    eval 帧自身声明经内部绑定判定走寄存器静态读，内层 eval 对 E1 属性的更值
    ///    须经读回刷新寄存器；cell 条目跳过（与物化路径同规则，防 undefined 占位
    ///    清掉 cell 现值——本路径 E1 持现值，cell 绑定静态读本就走 cell）。
    ///
    /// # 边界与前提
    /// - 仅 `is_eval_script_with_env` 为真（E1 恒为对象）时进入本分支；间接 eval
    ///   与无环境直接 eval 维持物化路径。
    /// - 块级绑定的持久偏差：块退出后其 E1 属性不删除，块外的后续内层 eval 仍能
    ///   读到（node 的块环境已弹出，读应抛 ReferenceError）。
    /// - 内层 eval 新声明的名不在写回名单（本帧符号表无该项），外层帧寄存器不更新；
    ///   外层帧自由名解析走 E1 层，现值可见。
    ///
    /// # 副作用
    /// - 指令流追加一条 MOV 与逐条目刷新序列（键常量 + 值源指令 + SET_PROP_DYNAMIC）；
    ///   写回名单返回调用方发射，本函数不发读回指令。
    fn emit_nested_eval_env(
        &self, dst_reg: u32, lex_reg: u32, nodel_reg: u32, const_reg: u32, overlay_reg: u32, e1_reg: u32,
        ctx: &mut CompileCtx,
    ) -> Result<EvalEnvMaterialized, CompileError> {
        let bindings = ctx.scopes.symbols.collect_visible_bindings_with_env();
        // 合成形参名排除谓词：eval 帧符号表作用域 0 登记了六个辅助合成形参，
        // 它们不是用户绑定，不进环境对象、名集与写回名单。
        let is_aux = |name: &str| {
            Some(name) == ctx.eval_env_param.as_deref()
                || Some(name) == ctx.eval_with_chain_param.as_deref()
                || name == crate::EVAL_LEX_PARAM_NAME
                || name == crate::EVAL_NODEL_PARAM_NAME
                || name == crate::EVAL_CONST_PARAM_NAME
                || name == crate::EVAL_OVERLAY_PARAM_NAME
        };
        // 本帧词法名与 E1 既有名集的并集素材：内层 eval 的撞词法检查须同时看到调用方
        // 绑定（E1 既有属性）与外层 eval 代码自身的 let/const。eval 帧无继承条目，
        // 词法族绑定即外层 eval 代码的自顶层声明，收集不按环境过滤；
        // 合成形参名与隐式全局槽排除。
        let mut frame_lexical: Vec<String> = bindings
            .iter()
            .filter(|(name, binding, _, _)| {
                binding.decl == BindingDecl::Lexical
                    && !ctx.is_implicit_global_reg(binding.reg)
                    && !is_aux(name.as_str())
            })
            .map(|(name, _, _, _)| name.clone())
            .collect();
        frame_lexical.sort();
        frame_lexical.dedup();
        // 嵌套删除保护并入名集：eval 帧自有绑定中 node 上下文槽等价者（词法、cell
        // 承载、块环境）并入名集——内层 eval delete 命中时
        // 空操作返回 false 且属性保留。帧级 var/函数（varEnv 形态）不并入，
        // delete 照常探针全局属性（node 对 eval 自有 var 声明判可删）。
        let mut nested_no_del: Vec<String> = bindings
            .iter()
            .filter(|(name, binding, _, env)| {
                (binding.decl == BindingDecl::Lexical || binding.cell_idx.is_some() || ctx.is_block_env(*env))
                    && !is_aux(name.as_str())
            })
            .map(|(name, _, _, _)| name.clone())
            .collect();
        nested_no_del.sort();
        nested_no_del.dedup();
        let mut entries: Vec<(String, u32, bool, bool, Option<u8>, EnvRecordId)> = bindings
            .into_iter()
            .filter(|(name, _, _, _)| !is_aux(name.as_str()))
            .filter(|(_, binding, _, _)| !ctx.is_implicit_global_reg(binding.reg))
            .map(|(name, binding, _, env)| {
                (name, binding.reg, binding.initialized, binding.is_const, binding.cell_idx, env)
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        // E1 自有 with 层：深度 >= 1 的 Frame 层（预置链层深度 0，唤醒快照层为
        // Upvalue）；链内形态无独立环境层，非链内形态的最内层环境层（Frame 深度
        // >= 1）从扫描范围排除。
        let env_layer_present = !ctx.eval_env_outermost;
        let scan_end = ctx.control_flow.with_stack.len().saturating_sub(usize::from(env_layer_present));
        let e1_own_with = ctx.control_flow.with_stack[..scan_end]
            .iter()
            .any(|(_, src, _, depth)| matches!(src, WithSrc::Frame { .. }) && *depth >= 1);
        // 链内形态块级拆分：E1 块环境绑定物化进块对象（内层 eval 的最内层），
        // E1 对象继续承载全部声明刷新与
        // 调用方快照（帧级解析与撞词法检查的既有消费面不变）。
        let block_source: Vec<(String, u32, bool, bool, Option<u8>, EnvRecordId)> = entries
            .iter()
            .filter(|(_, _, _, _, _, env)| ctx.is_block_env(*env))
            .cloned()
            .collect();

        // dst_reg 承载 E1：隐藏实参通道与调用后读回序列都以该寄存器为环境对象。
        ctx.inst(Inst::inst_mov(Operand::Reg(dst_reg), Operand::Reg(e1_reg)));
        // lex/nodel/const/overlay 四个辅助寄存器：继承外层帧的合成形参寄存器
        // （同一容器对象跨嵌套层共享，并集刷新就地变更对外层可见）。外层帧恒有
        // 这四个寄存器；缺失时（理论不可达）建空容器兜底，内层帧探测宽容。
        match ctx.eval_lex_reg() {
            Some(s) => ctx.inst(Inst::inst_mov(Operand::Reg(lex_reg), Operand::Reg(s))),
            None => self.emit_eval_name_array(lex_reg, &[], ctx),
        }
        match ctx.eval_nodel_reg() {
            Some(s) => ctx.inst(Inst::inst_mov(Operand::Reg(nodel_reg), Operand::Reg(s))),
            None => self.emit_eval_name_array(nodel_reg, &[], ctx),
        }
        match ctx.eval_const_reg() {
            Some(s) => ctx.inst(Inst::inst_mov(Operand::Reg(const_reg), Operand::Reg(s))),
            None => self.emit_eval_name_map(const_reg, &[], ctx),
        }
        match ctx.eval_overlay_reg() {
            Some(s) => ctx.inst(Inst::inst_mov(Operand::Reg(overlay_reg), Operand::Reg(s))),
            None => ctx.inst(Inst::new(OpCode::NEW_OBJECT, Operand::Reg(overlay_reg), Operand::None, Operand::None)),
        }

        // E1 的 const 名集（帧级与块级都刷新进 E1）：@@eval_const 合并素材。
        let const_names: Vec<String> = entries
            .iter()
            .filter(|(_, _, _, is_const, _, _)| *is_const)
            .map(|(name, ..)| name.clone())
            .collect();

        let mut writeback: Vec<EvalWritebackEntry> = Vec::new();
        for (name, reg, initialized, _is_const, cell_idx, _scope_idx) in entries {
            let key_idx = ctx.add_constant(Constant::String(name.clone()));
            // 值源分流：未初始化写 TDZ 哨兵串（内层 eval 帧读到按 TDZ 语义抛
            // ReferenceError）；已捕获且已初始化读 cell 现值；其余写寄存器现值。
            let val_reg = if !initialized {
                let idx = ctx.add_constant(Constant::String(oxide_bytecode::opcode::EVAL_TDZ_SENTINEL.to_string()));
                let tmp = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(tmp), idx));
                tmp
            } else if let Some(ci) = cell_idx {
                let tmp = ctx.alloc_reg();
                ctx.inst(Inst::new(OpCode::CELL_GET, Operand::Reg(tmp), Operand::Reg(reg), Operand::Imm(ci as u16)));
                tmp
            } else {
                reg
            };
            let key_reg = ctx.alloc_reg();
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));
            ctx.inst(Inst::new(
                OpCode::SET_PROP_DYNAMIC,
                Operand::Reg(e1_reg),
                Operand::Reg(key_reg),
                Operand::Reg(val_reg),
            ));
            // 写回名单含 cell 条目：调用方（外层 eval 帧）侧写回发射对 cell 条目读回
            // 进 cell（TDZ 哨兵守卫），内层 eval 对 E1 属性的写入由此回流外层 eval 帧
            // 的捕获绑定（块级 let 被 eval 代码内闭包捕获的形态）。
            if reg >= ctx.reserved_reg_start && initialized {
                writeback.push((key_idx, reg, cell_idx, e1_reg, None));
            }
        }
        // 合成形参寄存器并集刷新：lex/nodel 名集数组从逻辑长度起就地追加本帧名，
        // const 映射逐名并入。寄存器现值即外层帧的数组/映射对象，就地变更对外层
        // 帧与更内层嵌套可见。
        self.emit_eval_union_array(lex_reg, &frame_lexical, ctx);
        self.emit_eval_union_array(nodel_reg, &nested_no_del, ctx);
        self.emit_eval_merge_const_map(const_reg, &const_names, ctx);
        // @@eval_no_del 合并：E1 既有名集（调用方物化挂出）在场则从逻辑长度起就地
        // 追加本帧名（SET_ELEM 越界写扩元素区），缺失（旧编译产物的环境对象无此属性）
        // 则新建本帧名的数组挂上。调用方物化名已在集内，并集只增不减。
        if !nested_no_del.is_empty() {
            let key_reg = ctx.alloc_reg();
            let key_idx = ctx.add_constant(Constant::String(oxide_bytecode::opcode::EVAL_NO_DEL_KEY.to_string()));
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));
            let arr_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::GET_PROP,
                Operand::Reg(e1_reg),
                Operand::Reg(arr_reg),
                Operand::Reg(key_reg),
            ));
            let missing_label = ctx.next_label_id();
            ctx.inst(Inst::jmp_if_nullish(arr_reg, missing_label));
            // 在场臂：从逻辑长度起就地追加本帧名。
            let len_key_reg = ctx.alloc_reg();
            let len_idx = ctx.add_constant(Constant::String("length".to_string()));
            ctx.inst(Inst::load_const(Operand::Reg(len_key_reg), len_idx));
            let cur_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::GET_PROP,
                Operand::Reg(arr_reg),
                Operand::Reg(cur_reg),
                Operand::Reg(len_key_reg),
            ));
            let one_reg = ctx.alloc_reg();
            let one_idx = ctx.add_constant(Constant::Int(1));
            ctx.inst(Inst::load_const(Operand::Reg(one_reg), one_idx));
            for name in &nested_no_del {
                let val_reg = ctx.alloc_reg();
                let name_idx = ctx.add_constant(Constant::String(name.clone()));
                ctx.inst(Inst::load_const(Operand::Reg(val_reg), name_idx));
                ctx.inst(Inst::new(
                    OpCode::SET_ELEM,
                    Operand::Reg(arr_reg),
                    Operand::Reg(cur_reg),
                    Operand::Reg(val_reg),
                ));
                ctx.inst(Inst::new(
                    OpCode::ADD,
                    Operand::Reg(cur_reg),
                    Operand::Reg(cur_reg),
                    Operand::Reg(one_reg),
                ));
            }
            let end_label = ctx.next_label_id();
            ctx.inst(Inst::jmp(end_label));
            // 缺失臂：新建本帧名的数组挂 E1。
            ctx.labels.set_label_pos(missing_label, ctx.insts.len());
            let fresh_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::NEW_ARRAY,
                Operand::Reg(fresh_reg),
                Operand::Imm(nested_no_del.len() as u16),
                Operand::None,
            ));
            for (i, name) in nested_no_del.iter().enumerate() {
                let val_reg = ctx.alloc_reg();
                let name_idx = ctx.add_constant(Constant::String(name.clone()));
                ctx.inst(Inst::load_const(Operand::Reg(val_reg), name_idx));
                let idx_reg = ctx.alloc_reg();
                let idx_const = ctx.add_constant(Constant::Int(i as i32));
                ctx.inst(Inst::load_const(Operand::Reg(idx_reg), idx_const));
                ctx.inst(Inst::new(
                    OpCode::SET_ELEM,
                    Operand::Reg(fresh_reg),
                    Operand::Reg(idx_reg),
                    Operand::Reg(val_reg),
                ));
            }
            ctx.inst(Inst::new(
                OpCode::SET_PROP_DYNAMIC,
                Operand::Reg(e1_reg),
                Operand::Reg(key_reg),
                Operand::Reg(fresh_reg),
            ));
            ctx.labels.set_label_pos(end_label, ctx.insts.len());
        }
        // @@eval_lexical 并集刷新：读 E1 既有名集，在场则从逻辑长度起就地追加本帧名
        // （SET_ELEM 越界写扩元素区），缺失（旧编译产物的环境对象无此属性）则新建本帧
        // 名的数组挂上。并集仅被 CHECK_VAR_LEX_COLLISION_ENV 线性扫描消费，重复与顺序
        // 无关；本帧词法名为空时既有并集即全集，无刷新必要。
        if !frame_lexical.is_empty() {
            let lex_key_reg = ctx.alloc_reg();
            let lex_key_idx = ctx.add_constant(Constant::String(oxide_bytecode::opcode::EVAL_LEXICAL_KEY.to_string()));
            ctx.inst(Inst::load_const(Operand::Reg(lex_key_reg), lex_key_idx));
            let arr_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::GET_PROP,
                Operand::Reg(e1_reg),
                Operand::Reg(arr_reg),
                Operand::Reg(lex_key_reg),
            ));
            let missing_label = ctx.next_label_id();
            ctx.inst(Inst::jmp_if_nullish(arr_reg, missing_label));
            // 在场臂：从逻辑长度起就地追加本帧名。
            let len_key_reg = ctx.alloc_reg();
            let len_idx = ctx.add_constant(Constant::String("length".to_string()));
            ctx.inst(Inst::load_const(Operand::Reg(len_key_reg), len_idx));
            let cur_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::GET_PROP,
                Operand::Reg(arr_reg),
                Operand::Reg(cur_reg),
                Operand::Reg(len_key_reg),
            ));
            let one_reg = ctx.alloc_reg();
            let one_idx = ctx.add_constant(Constant::Int(1));
            ctx.inst(Inst::load_const(Operand::Reg(one_reg), one_idx));
            for name in &frame_lexical {
                let val_reg = ctx.alloc_reg();
                let name_idx = ctx.add_constant(Constant::String(name.clone()));
                ctx.inst(Inst::load_const(Operand::Reg(val_reg), name_idx));
                ctx.inst(Inst::new(
                    OpCode::SET_ELEM,
                    Operand::Reg(arr_reg),
                    Operand::Reg(cur_reg),
                    Operand::Reg(val_reg),
                ));
                ctx.inst(Inst::new(
                    OpCode::ADD,
                    Operand::Reg(cur_reg),
                    Operand::Reg(cur_reg),
                    Operand::Reg(one_reg),
                ));
            }
            let end_label = ctx.next_label_id();
            ctx.inst(Inst::jmp(end_label));
            // 缺失臂：新建本帧名的数组挂 E1。
            ctx.labels.set_label_pos(missing_label, ctx.insts.len());
            let fresh_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::NEW_ARRAY,
                Operand::Reg(fresh_reg),
                Operand::Imm(frame_lexical.len() as u16),
                Operand::None,
            ));
            for (i, name) in frame_lexical.iter().enumerate() {
                let val_reg = ctx.alloc_reg();
                let name_idx = ctx.add_constant(Constant::String(name.clone()));
                ctx.inst(Inst::load_const(Operand::Reg(val_reg), name_idx));
                let idx_reg = ctx.alloc_reg();
                let idx_const = ctx.add_constant(Constant::Int(i as i32));
                ctx.inst(Inst::load_const(Operand::Reg(idx_reg), idx_const));
                ctx.inst(Inst::new(
                    OpCode::SET_ELEM,
                    Operand::Reg(fresh_reg),
                    Operand::Reg(idx_reg),
                    Operand::Reg(val_reg),
                ));
            }
            ctx.inst(Inst::new(
                OpCode::SET_PROP_DYNAMIC,
                Operand::Reg(e1_reg),
                Operand::Reg(lex_key_reg),
                Operand::Reg(fresh_reg),
            ));
            ctx.labels.set_label_pos(end_label, ctx.insts.len());
        }
        // @@eval_const 合并：E1 既有 const 名集在场则逐名并入（name → true），缺失
        // 则新建本帧 const 名映射挂 E1。内层 eval 动态写侧据此对 const 写抛
        // TypeError。
        if !const_names.is_empty() {
            let const_key_reg = ctx.alloc_reg();
            let const_key_idx = ctx.add_constant(Constant::String(oxide_bytecode::opcode::EVAL_CONST_KEY.to_string()));
            ctx.inst(Inst::load_const(Operand::Reg(const_key_reg), const_key_idx));
            let cmap_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::GET_PROP,
                Operand::Reg(e1_reg),
                Operand::Reg(cmap_reg),
                Operand::Reg(const_key_reg),
            ));
            let missing_label = ctx.next_label_id();
            ctx.inst(Inst::jmp_if_nullish(cmap_reg, missing_label));
            // 在场臂：本帧 const 名逐个并入既有映射。
            let true_reg = ctx.alloc_reg();
            let true_idx = ctx.add_constant(Constant::Boolean(true));
            ctx.inst(Inst::load_const(Operand::Reg(true_reg), true_idx));
            for name in &const_names {
                let name_key_reg = ctx.alloc_reg();
                let name_idx = ctx.add_constant(Constant::String(name.clone()));
                ctx.inst(Inst::load_const(Operand::Reg(name_key_reg), name_idx));
                ctx.inst(Inst::new(
                    OpCode::SET_PROP_DYNAMIC,
                    Operand::Reg(cmap_reg),
                    Operand::Reg(name_key_reg),
                    Operand::Reg(true_reg),
                ));
            }
            let end_label = ctx.next_label_id();
            ctx.inst(Inst::jmp(end_label));
            // 缺失臂：新建本帧 const 名映射挂 E1。
            ctx.labels.set_label_pos(missing_label, ctx.insts.len());
            let map_key_idxs: Vec<u32> = const_names
                .iter()
                .map(|n| u32::from(ctx.add_constant(Constant::String(n.clone()))))
                .collect();
            let fresh_reg = ctx.alloc_reg();
            ctx.inst(Inst::new_object(Operand::Reg(fresh_reg), map_key_idxs.len() as u32, &map_key_idxs));
            let true_reg = ctx.alloc_reg();
            let true_idx = ctx.add_constant(Constant::Boolean(true));
            ctx.inst(Inst::load_const(Operand::Reg(true_reg), true_idx));
            for i in 0..const_names.len() {
                ctx.inst(Inst::set_prop_batch(Operand::Reg(fresh_reg), Operand::Reg(true_reg), i as u16));
            }
            ctx.inst(Inst::new(
                OpCode::SET_PROP_DYNAMIC,
                Operand::Reg(e1_reg),
                Operand::Reg(const_key_reg),
                Operand::Reg(fresh_reg),
            ));
            ctx.labels.set_label_pos(end_label, ctx.insts.len());
        }
        // 链内形态：E1 自有 with 层 → E1 挂链内真值（内层 eval 预置按链包裹），块级
        // 绑定物化进块对象（内层 eval 的最内层），E1 对象居链数组 0 号槽（最外）。
        let mut block_reg = None;
        if e1_own_with {
            if !block_source.is_empty() {
                let r = ctx.alloc_reg();
                let mut block_entries: Vec<EvalMaterializeEntry> = block_source
                    .into_iter()
                    .map(|(name, reg, initialized, is_const, cell_idx, _scope_idx)| {
                        (name, reg, cell_idx.is_some() || !initialized, false, cell_idx, initialized, is_const)
                    })
                    .collect();
                block_entries.sort_by(|a, b| a.0.cmp(&b.0));
                writeback.extend(self.materialize_eval_entries(block_entries, r, ctx));
                block_reg = Some(r);
            }
            let key_reg = ctx.alloc_reg();
            let key_idx = ctx.add_constant(Constant::String(oxide_bytecode::opcode::EVAL_CHAIN_INNER_KEY.to_string()));
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));
            let val_reg = ctx.alloc_reg();
            let true_idx = ctx.add_constant(Constant::Boolean(true));
            ctx.inst(Inst::load_const(Operand::Reg(val_reg), true_idx));
            ctx.inst(Inst::new(
                OpCode::SET_PROP_DYNAMIC,
                Operand::Reg(dst_reg),
                Operand::Reg(key_reg),
                Operand::Reg(val_reg),
            ));
        }
        Ok(EvalEnvMaterialized {
            writeback,
            chain_wrap: e1_own_with.then_some((dst_reg, block_reg)),
            overlay: overlay_reg,
            lex: lex_reg,
            nodel: nodel_reg,
            const_map: const_reg,
            push_overlay: true,
        })
    }

    /// 名字集数组寄存器并集刷新：寄存器现值为数组时从逻辑长度起就地追加 names
    /// （SET_ELEM 越界写扩元素区）；undefined（旧产物缺位）时新建数组落寄存器。
    fn emit_eval_union_array(&self, reg: u32, names: &[String], ctx: &mut CompileCtx) {
        if names.is_empty() {
            return;
        }
        let missing_label = ctx.next_label_id();
        ctx.inst(Inst::jmp_if_nullish(reg, missing_label));
        // 在场臂：从逻辑长度起就地追加。
        let len_reg = ctx.alloc_reg();
        let len_key_reg = ctx.alloc_reg();
        let len_idx = ctx.add_constant(Constant::String("length".to_string()));
        ctx.inst(Inst::load_const(Operand::Reg(len_key_reg), len_idx));
        ctx.inst(Inst::new(
            OpCode::GET_PROP,
            Operand::Reg(reg),
            Operand::Reg(len_reg),
            Operand::Reg(len_key_reg),
        ));
        let one_reg = ctx.alloc_reg();
        let one_idx = ctx.add_constant(Constant::Int(1));
        ctx.inst(Inst::load_const(Operand::Reg(one_reg), one_idx));
        for name in names {
            let val_reg = ctx.alloc_reg();
            let name_idx = ctx.add_constant(Constant::String(name.clone()));
            ctx.inst(Inst::load_const(Operand::Reg(val_reg), name_idx));
            ctx.inst(Inst::new(
                OpCode::SET_ELEM,
                Operand::Reg(reg),
                Operand::Reg(len_reg),
                Operand::Reg(val_reg),
            ));
            ctx.inst(Inst::new(
                OpCode::ADD,
                Operand::Reg(len_reg),
                Operand::Reg(len_reg),
                Operand::Reg(one_reg),
            ));
        }
        let end_label = ctx.next_label_id();
        ctx.inst(Inst::jmp(end_label));
        // 缺失臂：新建数组落寄存器。
        ctx.labels.set_label_pos(missing_label, ctx.insts.len());
        self.emit_eval_name_array(reg, names, ctx);
        ctx.labels.set_label_pos(end_label, ctx.insts.len());
    }

    /// const 名映射寄存器并集刷新：寄存器现值为映射时逐名并入（name → true）；
    /// undefined 时新建映射落寄存器。
    fn emit_eval_merge_const_map(&self, reg: u32, names: &[String], ctx: &mut CompileCtx) {
        if names.is_empty() {
            return;
        }
        let missing_label = ctx.next_label_id();
        ctx.inst(Inst::jmp_if_nullish(reg, missing_label));
        let true_reg = ctx.alloc_reg();
        let true_idx = ctx.add_constant(Constant::Boolean(true));
        ctx.inst(Inst::load_const(Operand::Reg(true_reg), true_idx));
        for name in names {
            let name_key_reg = ctx.alloc_reg();
            let name_idx = ctx.add_constant(Constant::String(name.clone()));
            ctx.inst(Inst::load_const(Operand::Reg(name_key_reg), name_idx));
            ctx.inst(Inst::new(
                OpCode::SET_PROP_DYNAMIC,
                Operand::Reg(reg),
                Operand::Reg(name_key_reg),
                Operand::Reg(true_reg),
            ));
        }
        let end_label = ctx.next_label_id();
        ctx.inst(Inst::jmp(end_label));
        ctx.labels.set_label_pos(missing_label, ctx.insts.len());
        self.emit_eval_name_map(reg, names, ctx);
        ctx.labels.set_label_pos(end_label, ctx.insts.len());
    }
}

impl Emitter {
    /// 收集调用实参为有序实参字（保持源码求值序）：静态实参 = 寄存器号，
    /// spread 源 = `0x8000_0000 | 寄存器号`（高位标记区分）。
    pub(crate) fn emit_call_args(
        &self, args: &[oxide_parser::Argument], ctx: &mut CompileCtx,
    ) -> Result<Vec<u32>, CompileError> {
        let mut words = Vec::new();
        for arg in args {
            if let Some(expr) = arg.as_expression() {
                words.push(self.emit_expression(expr, ctx)?);
            } else if let oxide_parser::Argument::SpreadElement(sp) = arg {
                words.push(0x8000_0000 | self.emit_expression(&sp.argument, ctx)?);
            }
        }
        Ok(words)
    }
}
