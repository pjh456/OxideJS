//! 调用表达式 emit：普通/原生/`new`/`super` 调用与调用域分发。
//! 函数：`emit_call_expression`、`emit_call_domain`。

use crate::compile_ctx::WithSrc;
use crate::{CompileCtx, Emitter};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::Expression;

/// 直接 eval 写回名单条目：（键常量下标，绑定寄存器，cell 索引）。
/// cell 索引为 Some 的条目由调用点跳过写回。
type EvalWritebackEntry = (u16, u32, Option<u8>);

impl Emitter {
    fn emit_call_expression(&self, call: &oxide_parser::CallExpression, ctx: &mut CompileCtx) -> Result<u32, String> {
        if matches!(&call.callee, Expression::Super(_)) {
            if !ctx.in_derived_constructor {
                return Err("super() only supported in derived constructors".into());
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
        let (callee_reg, this_reg) = match &call.callee {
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
            _ => {
                let callee_reg = self.emit_expression(&call.callee, ctx)?;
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
            // 直接 eval 的环境寄存器与写回名单：写回名单在调用指令之后发射读回。
            let mut eval_env: Option<(u32, Vec<EvalWritebackEntry>)> = None;
            if is_direct_eval {
                // 直接 eval 帧 this = 调用方帧 this 槽（规范 EvalCallBody 以调用方 this
                // 作新执行上下文 this：严格裸调 undefined、方法调用随 receiver、模块顶层
                // undefined）。裸调 arm 的 this 操作数是 undefined 常量，不携带调用方
                // this，此处重载本帧 this 槽；运行期 dispatch 经该寄存器取调用方 this。
                ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(this_reg), Operand::This, Operand::None));
                let env_reg = ctx.alloc_reg();
                let writeback = self.emit_direct_eval_env(env_reg, ctx)?;
                let with_chain_reg = self.emit_eval_with_chain(ctx);
                static_regs.push(env_reg);
                static_regs.push(with_chain_reg);
                static_regs.push(ctx.alloc_reg());
                eval_env = Some((env_reg, writeback));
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
            // 直接 eval 写回：调用返回后把环境对象属性读回本帧绑定寄存器，eval 内
            // 对调用方绑定的裸写由此对调用方帧可见。写回发射在调用指令之后，靠运行时
            // 顺序在窗口恢复之后执行。cell 路径条目跳过：物化侧对已捕获绑定仍写
            // undefined 占位，写回会把 cell 现值清成 undefined。
            if let Some((env_reg, writeback)) = eval_env {
                for (key_idx, reg, cell_idx) in writeback {
                    if cell_idx.is_some() {
                        continue;
                    }
                    let key_reg = ctx.alloc_reg();
                    ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));
                    ctx.inst(Inst::new(
                        OpCode::GET_PROP,
                        Operand::Reg(env_reg),
                        Operand::Reg(reg),
                        Operand::Reg(key_reg),
                    ));
                }
            }
        }
        let result_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(result_reg), Operand::None, Operand::None));
        Ok(result_reg)
    }

    pub(crate) fn emit_call_domain(&self, expr: &Expression, ctx: &mut CompileCtx) -> Result<u32, String> {
        match expr {
            Expression::CallExpression(call) => self.emit_call_expression(call, ctx),
            _ => self.emit_unsupported_expression(expr, ctx),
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
fn strip_parentheses<'a, 'b>(expr: &'b Expression<'a>) -> &'b Expression<'a> {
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
    ///    绑定）；已捕获绑定写 undefined，TDZ 绑定写哨兵串（内层 eval 帧读到
    ///    哨兵按 TDZ 语义抛 ReferenceError）。
    /// 4. 构建写回名单返回调用方：条目为（键常量下标，绑定寄存器，cell 索引）。
    ///    过滤三条：寄存器低于 reserved_reg_start 的继承副本剔除（本帧死槽，
    ///    活存储在其 cell，写回无意义）；未初始化 TDZ 条目剔除（无值可写回）；
    ///    cell 条目保留并标记，由调用方跳过写回——物化侧对已捕获绑定仍写
    ///    undefined 占位，写回会把 cell 现值清成 undefined。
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
    fn emit_direct_eval_env(&self, dst_reg: u32, ctx: &mut CompileCtx) -> Result<Vec<EvalWritebackEntry>, String> {
        // 嵌套分支：调用点处于带环境的 eval 帧内时，内层 eval 的调用方环境就是
        // 外层环境对象本身（合成形参寄存器），不新建物化对象，见 emit_nested_eval_env。
        if let Some(e1_reg) = ctx.eval_env_reg() {
            return self.emit_nested_eval_env(dst_reg, e1_reg, ctx);
        }
        // 收集可见绑定并过滤，按名字排序得到稳定键序（映射遍历序不稳定）。
        let bindings = ctx.scopes.symbols.collect_visible_bindings();
        // @@eval_lexical 名集：调用方帧的词法绑定（函数自顶层与块级 let/const/class），
        // 供带环境的直接 eval 做 HasLexicalDeclaration 检查。排除：合成形参名、隐式
        // 全局槽与宿主帧的作用域 0（全局层继承拷贝——全局词法环境的真源是镜像，
        // 顶层直接 eval 由 CHECK_VAR_LEX_COLLISION 的全局镜像检查覆盖）。eval 脚本帧
        // 的作用域 0 不排除：其顶层词法声明是 eval 帧自有词法环境的绑定，无镜像
        // 存储，内层 eval 的撞词法检查只能命中这份名集。形参按 Var 种类声明
        // lexical=false 天然排除；TDZ 绑定的词法标志在预声明时就位，TDZ 期碰撞同样命中。
        let mut lexical_names: Vec<String> = bindings
            .iter()
            .filter(|(name, binding, scope_idx)| {
                (*scope_idx > 0 || ctx.is_eval_script)
                    && binding.lexical
                    && !ctx.is_implicit_global_reg(binding.reg)
                    && Some(name.as_str()) != ctx.eval_env_param.as_deref()
            })
            .map(|(name, _, _)| name.clone())
            .collect();
        lexical_names.sort();
        lexical_names.dedup();
        let mut entries: Vec<(String, u32, bool, bool, Option<u8>, bool)> = bindings
            .into_iter()
            .filter(|(name, _, _)| Some(name.as_str()) != ctx.eval_env_param.as_deref())
            .filter(|(_, _, scope_idx)| *scope_idx != 0 || !ctx.is_global_scope || ctx.is_eval_script)
            // eval 脚本帧的作用域 0 不排除：其顶层声明是 eval 帧自声明而非全局层
            // 继承拷贝，真源在 eval 帧自身环境。var/函数名经下方 tier 名集过滤排除，
            // 进入环境对象的恰好是词法名（严格帧为 var 名，严格 eval 的 var 绑定
            // eval 自身声明式环境）。
            // 宿主帧的全局层名不进环境对象：作用域 0 的继承拷贝中，名字在 tier 名集内者
            // （顶层 var/函数声明）的唯一存储是全局对象属性。直接 eval
            // 对这些名字的读写回退全局对象（严格写经运行期自有属性回退，读经
            // 全局词法环境读），不被环境快照遮蔽——快照持调用时刻的陈旧寄存器值。
            .filter(|(name, _, scope_idx)| !(*scope_idx == 0 && ctx.global_tier_names.contains(name.as_str())))
            // 全局层继承词法名不进环境对象：作用域 0 的继承拷贝中带词法标志、且父帧
            // 下标为 0 者（宿主脚本顶层 let/const/class 的继承拷贝）的唯一真源是全局
            // 词法镜像。直接 eval 对这些名字的读写回退全局路径（读经全局词法环境读
            // 命中镜像，写经全局写臂镜像查询落镜像槽位），不被环境快照遮蔽。父帧
            // 自有函数作用域继承来的词法（下标 own_scope_floor，函数帧为 1）无镜像
            // 存储，留在环境对象走快照与 upvalue 注入。eval 脚本与模块的顶层词法
            // 继承名（global_lexical_root 为 false）无镜像存储，保留在环境对象走
            // 快照与写回。
            .filter(|(name, binding, scope_idx)| {
                !(*scope_idx == 0
                    && binding.lexical
                    && ctx.global_lexical_root
                    && ctx.inherited_outer_names.get(name.as_str()) == Some(&0))
            })
            .filter(|(_, binding, _)| !ctx.is_implicit_global_reg(binding.reg))
            .map(|(name, binding, scope_idx)| {
                // 占位标记：cell 承载或未初始化的绑定。写循环据此分流：继承条目
                // 选宽容/严格 upvalue 臂，非继承 TDZ 条目写哨兵串，cell 承载的
                // 已初始化条目读 cell 现值。
                let placeholder = binding.cell_idx.is_some() || !binding.initialized;
                // 继承条目：父帧作用域 0 在本帧符号表中的拷贝，寄存器随父帧调用
                // 失效。值来源优先本帧 upvalue 表（eval 可见继承名注入点），见写循环。
                let inherited = scope_idx == 0 && ctx.inherited_outer_names.contains_key(name.as_str());
                (name, binding.reg, placeholder, inherited, binding.cell_idx, binding.initialized)
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        // 空绑定集写 undefined：eval 代码自由标识符按全局解析，行为不变。
        if entries.is_empty() {
            let idx = ctx.add_constant(Constant::Undefined);
            ctx.inst(Inst::load_const(Operand::Reg(dst_reg), idx));
            return Ok(Vec::new());
        }

        // 建对象：键常量表随 NEW_OBJECT 一次预建 shape。
        let key_idxs: Vec<u32> = entries
            .iter()
            .map(|(name, _, _, _, _, _)| u32::from(ctx.add_constant(Constant::String(name.clone()))))
            .collect();
        ctx.inst(Inst::new_object(Operand::Reg(dst_reg), key_idxs.len() as u32, &key_idxs));

        // 逐绑定写属性：值来源按绑定类别分流。继承条目优先读 upvalue cell 现值
        // （TDZ 交给 cell 的运行期语义：未初始化 cell 抛 ReferenceError）；upvalue
        // 表未命中时回退既有分流——TDZ 绑定写哨兵串（内层 eval 帧读到按 TDZ 语义
        // 抛 ReferenceError），cell 承载的已初始化条目读 cell 现值，其余写寄存器值。
        // 同步构建写回名单：本帧自声明且已初始化的绑定在调用后读回更值寄存器。
        let mut writeback: Vec<EvalWritebackEntry> = Vec::new();
        for (i, (name, reg, placeholder, inherited, cell_idx, initialized)) in entries.into_iter().enumerate() {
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
            if reg >= ctx.reserved_reg_start && initialized {
                writeback.push((key_idxs[i] as u16, reg, cell_idx));
            }
        }
        // @@eval_lexical 名集挂环境对象隐藏属性：NEW_ARRAY 预置个数，SET_ELEM 逐名
        // 写入，SET_PROP_DYNAMIC 挂在属性区尾部。数组仅被 CHECK_VAR_LEX_COLLISION_ENV
        // 线性扫描消费，环境对象不经用户代码可达。
        if !lexical_names.is_empty() {
            let arr_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::NEW_ARRAY,
                Operand::Reg(arr_reg),
                Operand::Imm(lexical_names.len() as u16),
                Operand::None,
            ));
            for (i, name) in lexical_names.iter().enumerate() {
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
            let lex_key_idx = ctx.add_constant(Constant::String(oxide_bytecode::opcode::EVAL_LEXICAL_KEY.to_string()));
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), lex_key_idx));
            ctx.inst(Inst::new(
                OpCode::SET_PROP_DYNAMIC,
                Operand::Reg(dst_reg),
                Operand::Reg(key_reg),
                Operand::Reg(arr_reg),
            ));
        }
        // 链内标记：调用点 with 栈最内非环境层为帧自有 with 语句（Frame 层且深度
        // >= 1）时，with 对象在调用方帧环境之内，环境对象挂真值；动态编译入口读取
        // 它决定 eval 帧环境层/链层压栈序。继承层（Upvalue 或物化深度 0）不挂
        // （缺省假，环境层最内）。
        let env_end = if ctx.is_eval_script_with_env {
            ctx.with_stack.len().saturating_sub(1)
        } else {
            ctx.with_stack.len()
        };
        let chain_inner = env_end > 0
            && matches!(ctx.with_stack[env_end - 1].1, WithSrc::Frame { .. })
            && ctx.with_stack[env_end - 1].3 >= 1;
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
        Ok(writeback)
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
    fn emit_eval_with_chain(&self, ctx: &mut CompileCtx) -> u32 {
        let dst = ctx.alloc_reg();
        // 环境层位置由链内标记决定（[`CompileCtx::eval_env_outermost`]）：调用方帧
        // 自有 with 语句把链层压在环境层之内时环境层在 0 号（最外），否则恒在最内
        // （最后压入）。嵌套打包跳过环境层，链层按栈序（最外在前）全取。
        let (start, end) = if ctx.is_eval_script_with_env {
            if ctx.eval_env_outermost {
                (1usize, ctx.with_stack.len())
            } else {
                (0usize, ctx.with_stack.len().saturating_sub(1))
            }
        } else {
            (0usize, ctx.with_stack.len())
        };
        let count = end - start;
        if count == 0 {
            let idx = ctx.add_constant(Constant::Undefined);
            ctx.inst(Inst::load_const(Operand::Reg(dst), idx));
            return dst;
        }
        let mut obj_regs = Vec::with_capacity(count);
        for level in start..end {
            obj_regs.push(self.fetch_with_obj_at(ctx, level));
        }
        ctx.inst(Inst::new(OpCode::NEW_ARRAY, Operand::Reg(dst), Operand::Imm(count as u16), Operand::None));
        for (i, obj_reg) in obj_regs.into_iter().enumerate() {
            let idx_const = ctx.add_constant(Constant::Int(i as i32));
            let idx_reg = ctx.alloc_reg();
            ctx.inst(Inst::load_const(Operand::Reg(idx_reg), idx_const));
            ctx.inst(Inst::new(
                OpCode::SET_ELEM,
                Operand::Reg(dst),
                Operand::Reg(idx_reg),
                Operand::Reg(obj_reg),
            ));
        }
        dst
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
        &self, dst_reg: u32, e1_reg: u32, ctx: &mut CompileCtx,
    ) -> Result<Vec<EvalWritebackEntry>, String> {
        let bindings = ctx.scopes.symbols.collect_visible_bindings();
        // 本帧词法名与 E1 既有名集的并集素材：内层 eval 的撞词法检查须同时看到调用方
        // 绑定（E1 既有属性）与外层 eval 代码自身的 let/const。eval 帧无继承条目，
        // 作用域 0 的词法绑定即外层 eval 代码的自顶层声明，收集不按作用域过滤；
        // 合成形参名与隐式全局槽排除。
        let mut frame_lexical: Vec<String> = bindings
            .iter()
            .filter(|(name, binding, _)| {
                binding.lexical
                    && !ctx.is_implicit_global_reg(binding.reg)
                    && Some(name.as_str()) != ctx.eval_env_param.as_deref()
            })
            .map(|(name, _, _)| name.clone())
            .collect();
        frame_lexical.sort();
        frame_lexical.dedup();
        let mut entries: Vec<(String, u32, bool, Option<u8>)> = bindings
            .into_iter()
            .filter(|(name, _, _)| Some(name.as_str()) != ctx.eval_env_param.as_deref())
            .filter(|(name, _, _)| Some(name.as_str()) != ctx.eval_with_chain_param.as_deref())
            .filter(|(_, binding, _)| !ctx.is_implicit_global_reg(binding.reg))
            .map(|(name, binding, _)| (name, binding.reg, binding.initialized, binding.cell_idx))
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        // dst_reg 承载 E1：隐藏实参通道与调用后读回序列都以该寄存器为环境对象。
        ctx.inst(Inst::inst_mov(Operand::Reg(dst_reg), Operand::Reg(e1_reg)));

        let mut writeback: Vec<EvalWritebackEntry> = Vec::new();
        for (name, reg, initialized, cell_idx) in entries {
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
            if reg >= ctx.reserved_reg_start && initialized && cell_idx.is_none() {
                writeback.push((key_idx, reg, None));
            }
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
        Ok(writeback)
    }
}

impl Emitter {
    /// 收集调用实参为有序实参字（保持源码求值序）：静态实参 = 寄存器号，
    /// spread 源 = `0x8000_0000 | 寄存器号`（高位标记区分）。
    pub(crate) fn emit_call_args(
        &self, args: &[oxide_parser::Argument], ctx: &mut CompileCtx,
    ) -> Result<Vec<u32>, String> {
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
