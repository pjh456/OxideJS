//! 函数声明语句 emit：`emit_function_declaration_statement` 创建闭包并绑定函数名。

use crate::{CompileCtx, Emitter, FunctionBodyContext, FunctionFlags, ParamSpec};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::Statement;

impl Emitter {
    pub(crate) fn emit_function_declaration_statement(
        &self, stmt: &Statement, ctx: &mut CompileCtx,
    ) -> Result<Option<u32>, CompileError> {
        let Statement::FunctionDeclaration(fd) = stmt else {
            return Err(CompileError::Unsupported {
                detail: "FunctionDeclaration without name".into(),
            });
        };
        self.emit_function_declaration(fd, ctx)
    }

    /// 函数声明本体：供 export 声明复用（导出声明先按普通声明 emit，再就地注册导出值）。
    pub(crate) fn emit_function_declaration(
        &self, fd: &oxide_parser::Function, ctx: &mut CompileCtx,
    ) -> Result<Option<u32>, CompileError> {
        let name = if let Some(id) = &fd.id {
            id.name.to_string()
        } else {
            return Err(CompileError::Unsupported {
                detail: "FunctionDeclaration without name".into(),
            });
        };
        // 块级函数声明按入口物化状态三分（块槽预声明 Let 绑定）：
        // - 本声明已入口物化（块直接子/标签直接子体）：块槽持有本声明闭包，
        //   复用槽位保闭包同一，不重编；
        // - 同名直接子已入口物化（支臂与直接子共享块槽）：支臂声明只更新外层
        //   var 绑定、块绑定不动（V8 双绑定面，引擎以块槽 + 外层 var 两槽模拟），
        //   闭包落 fresh 寄存器写回外层 var；
        // - 其余（支臂首次求值）：执行期自物化闭包写入块槽。
        // 非块路径（顶层/函数作用域声明点）恒自物化。
        let node = fd as *const _ as *const ();
        // 块级普通函数声明（Annex B.3.3）：块槽 Let 绑定承载块函数，函数名绑定
        // 为可变 var 绑定（体内容器内 `f = 123` 可覆写块绑定）；非块路径恒不可写。
        // 判定依据提升 sub-pass 标志：首个 sub-pass 发顶层函数声明（恒不可写），
        // 其余 sub-pass 发的函数声明皆为块级（if/while/for/switch/try 支臂与块直接子）。
        let is_block_function = !ctx.decl.in_hoisting_subpass;
        let var_reg = if is_block_function {
            if ctx.is_eval_early_error_suppressed(&name)
                || ctx.decl.if_arm_lex_suppressed_nodes.contains(&(node as usize))
            {
                // 早期错误跳过（Annex B.3.3.3）与非 eval 位置词法压掉（门控登记）：
                // 不写入任何绑定，函数体只求值副作用（CREATE_CLOSURE 照发，结果
                // 寄存器丢弃，不发 STORE_VAR）。
                self.materialize_function_declaration_var_only(fd, &name, ctx, true)?
            } else {
                match ctx.decl.block_fn_entry_mats.last().and_then(|m| m.get(&name)) {
                    Some(&m) if m == node => ctx.lookup(&name)?,
                    Some(_) => self.materialize_function_declaration_var_only(fd, &name, ctx, true)?,
                    None => self.materialize_function_declaration(fd, &name, ctx, true)?,
                }
            }
        } else {
            self.materialize_function_declaration(fd, &name, ctx, false)?
        };
        // sloppy 模式下按 Annex B.3.3 为块级普通函数声明建外层 var 绑定并写回：
        // 预声明期为该名实例化的函数作用域 var 绑定在此写入块槽位里的函数对象，
        // 求值一次写回一次（循环体内每迭代覆写头绑定）。
        //
        // async 函数、生成器与 async 生成器是块级词法绑定，不在 Annex B.3.3 改写
        // 范围，块外不可见，不写回外层 var。
        //
        // 形参（`param_names`，var kind 不入词法谓词视野）或位置词法压掉不写回：
        // 该名被同名声明遮蔽。词法半边按「祖先作用域 lexical 绑定 ∧ 扁平抑制集」
        // 合取：扁平集覆盖树内全部 let/const/class/循环头/解构 catch 参数，而
        // 绑定标识符 catch 参数按规范例外条款豁免 var 碰撞（不入扁平集），合取
        // 恰好豁免它；eval 无位置面差异，依扁平抑制集（Annex B.3.3.3）。
        //
        // 顶层不可写内置名不写回：sloppy 下对其赋值（put）永不成功，跳过与执行等价；
        // 顶层情形另补全局对象属性写（与 for-in 循环头的顶层写同形）。
        let writeback_lex_suppressed = ctx.decl.block_fn_suppressed.contains(&name)
            && (ctx.is_eval_script || ctx.has_lexical_binding_in_enclosing_scopes(&name));
        if !ctx.is_strict
            && !fd.generator
            && !fd.r#async
            // 块级函数声明走写回：显式块/switch 支臂（作用域深度 > 1）与 eval 帧裸
            // 支臂块函数（作用域深度 1 但 Annex B 泄漏名仍建外层 var 绑定，需探测恢复
            // 调用方共享值）。顶层函数声明（非块级）不落本臂，走下方全局绑定写。
            && (ctx.scopes.symbols.scopes.len() > 1 || (ctx.is_eval_script && is_block_function))
            && !ctx.param_names.contains(&name)
            && !writeback_lex_suppressed
            && !(ctx.is_global_scope && CompileCtx::is_non_writable_global_builtin(&name))
        {
            // 声明物化镜像：承载与调用方可见的写入取块绑定现值（声明前末次写值），
            // 非恒函数对象。块绑定是洞（未捕获名无 cell）时回退函数对象。块绑定在块
            // 入口初始化为函数对象，声明前的嵌套写覆盖为写值，声明点镜像取写值；声明
            // 后的写不再镜像，承载保持声明时刻值。
            let mirror_reg = match ctx.visible_cell(&name) {
                Some((block_cell, block_reg)) => {
                    let tmp = ctx.alloc_reg();
                    ctx.inst(Inst::new(
                        OpCode::CELL_GET,
                        Operand::Reg(tmp),
                        Operand::Reg(block_reg),
                        Operand::Imm(block_cell as u16),
                    ));
                    tmp
                }
                None => var_reg,
            };
            // 带环境的 eval：函数对象写调用方环境对象与 overlay（sloppy 语义声明落
            // 调用方变量环境）。撞名（顶层 var/function 已有 eval 绑定）时读走静态
            // eval 槽，须同时 STORE_VAR 写回该槽；环境对象写保留供调用返回后的
            // overlay 可见与纯泄漏名的动态读命中。
            if ctx.is_eval_script_with_env {
                let var_target = ctx.scopes.symbols.find_var_target_scope();
                let outer_slot = ctx.scopes.symbols.scopes[var_target]
                    .bindings
                    .get(&name)
                    .map(|b| (b.reg, b.cell_idx));
                // 调用方词法快照成员探测：命中时泄漏名与调用方词法绑定共享（Annex B.3.3.3
                // 的 bindingExists 共享循环），承载取环境对象现值（调用方词法值），函数
                // 对象不可达（node 对照：读取命中调用方词法值）；未命中时承载取声明镜像值，
                // 泄漏名落调用方变量环境。探测前移到写入之前，命中分支以环境对象现值恢复
                // 声明物化已覆写的 eval var 槽与承载 cell。
                if let Some(env_reg) = ctx.eval_env_reg() {
                    let lex_reg = ctx.eval_lex_reg().expect("带环境的 eval 帧 lex 合成形参寄存器须已声明");
                    let member_reg = ctx.alloc_reg();
                    let key_reg = ctx.alloc_reg();
                    let key_idx = ctx.add_constant(Constant::String(name.clone()));
                    ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));
                    ctx.inst(Inst::check_var_lex_env_member(member_reg, lex_reg, key_reg));
                    // 承载寄存器二选一：命中取环境对象现值，未命中取声明镜像值。
                    let carry_reg = ctx.alloc_reg();
                    let miss_label = ctx.next_label_id();
                    ctx.inst(Inst::jmp_if_false(member_reg, miss_label));
                    ctx.inst(Inst::new(
                        OpCode::GET_PROP_DYNAMIC,
                        Operand::Reg(env_reg),
                        Operand::Reg(key_reg),
                        Operand::Reg(carry_reg),
                    ));
                    let carry_end = ctx.next_label_id();
                    ctx.inst(Inst::jmp(carry_end));
                    ctx.labels.set_label_pos(miss_label, ctx.insts.len());
                    ctx.inst(Inst::new(
                        OpCode::STORE_VAR,
                        Operand::Reg(carry_reg),
                        Operand::Reg(mirror_reg),
                        Operand::None,
                    ));
                    ctx.labels.set_label_pos(carry_end, ctx.insts.len());
                    // 单一写入路径：承载写 eval var 槽，被嵌套闭包捕获时同步写穿承载 cell。
                    if let Some((outer_reg, outer_cell)) = outer_slot {
                        ctx.inst(Inst::new(
                            OpCode::STORE_VAR,
                            Operand::Reg(outer_reg),
                            Operand::Reg(carry_reg),
                            Operand::None,
                        ));
                        if let Some(cell_idx) = outer_cell {
                            ctx.inst(Inst::new(
                                OpCode::MAKE_CELL,
                                Operand::Reg(carry_reg),
                                Operand::Imm(cell_idx as u16),
                                Operand::None,
                            ));
                        }
                    }
                    // 环境对象同步仅未命中走（含调用方词法 const 写门）：命中时环境对象
                    // 已持调用方词法值，声明写回跳过，调用返回后的写回保留调用方值。
                    let skip_decl = ctx.next_label_id();
                    ctx.inst(Inst::jmp_if_true(member_reg, skip_decl));
                    self.emit_eval_env_decl_write(&name, mirror_reg, ctx);
                    ctx.labels.set_label_pos(skip_decl, ctx.insts.len());
                } else if let Some((outer_reg, outer_cell)) = outer_slot {
                    // 无环境对象（带环境帧恒有合成形参，理论不可达）：退化为声明镜像写。
                    ctx.inst(Inst::new(
                        OpCode::STORE_VAR,
                        Operand::Reg(outer_reg),
                        Operand::Reg(mirror_reg),
                        Operand::None,
                    ));
                    if let Some(cell_idx) = outer_cell {
                        ctx.inst(Inst::new(
                            OpCode::MAKE_CELL,
                            Operand::Reg(mirror_reg),
                            Operand::Imm(cell_idx as u16),
                            Operand::None,
                        ));
                    }
                }
            } else {
                let var_target = ctx.scopes.symbols.find_var_target_scope();
                let outer_slot = ctx.scopes.symbols.scopes[var_target]
                    .bindings
                    .get(&name)
                    .map(|b| (b.reg, b.cell_idx));
                if let Some((outer_reg, outer_cell)) = outer_slot {
                    ctx.inst(Inst::new(
                        OpCode::STORE_VAR,
                        Operand::Reg(outer_reg),
                        Operand::Reg(mirror_reg),
                        Operand::None,
                    ));
                    // 外层 var 承载 cell 写穿（函数帧）：泄漏块函数名被嵌套闭包捕获时
                    // 承载持 cell，嵌套写入落块绑定 cell，承载 cell 在此写入入口函数值，
                    // 块退出后的读取经承载 cell 见函数对象（node 的 varEnv 绑定不被块内
                    // 修改覆盖）。程序帧 tier 承载无 cell（全局对象属性为唯一存储），
                    // 自然跳过。
                    if let Some(cell_idx) = outer_cell {
                        ctx.inst(Inst::new(
                            OpCode::CELL_SET,
                            Operand::None,
                            Operand::Reg(mirror_reg),
                            Operand::Imm(cell_idx as u16),
                        ));
                    }
                    // 全局对象属性写以「外层绑定的作用域层级是否为 0（全局作用域）」判定，
                    // 不按名字解析：此处块内 Let 绑定已占内层作用域，按名解析
                    // （`is_global_tier_name`）会命中块绑定误判为非顶层；嵌套函数作用域
                    // 的同名局部 var 不在全局 ctx 上，经 `is_global_scope` 门禁不走全局对象写。
                    if ctx.is_global_scope && var_target == 0 && ctx.decl.global_tier_names.contains(&name) {
                        // 全局词法镜像成员探测：命中时泄漏名与调用方（顶层）词法绑定共享，
                        // 函数对象丢弃（node 对照：globalThis 无该属性名，读取命中词法值），
                        // 跳过全局属性写，镜像保留词法值。var/函数声明名的镜像命中已被程序
                        // 入口的撞名检查拦截（间接与顶层直接共用检查），本探测对直接形态的
                        // 泄漏名才实际生效。
                        let member_reg = ctx.alloc_reg();
                        let key_idx = ctx.add_constant(Constant::String(name.clone()));
                        ctx.inst(Inst::check_var_lex_mirror_member(member_reg, key_idx));
                        let skip_label = ctx.next_label_id();
                        ctx.inst(Inst::jmp_if_true(member_reg, skip_label));
                        self.emit_tier_global_write(&name, mirror_reg, ctx);
                        ctx.labels.set_label_pos(skip_label, ctx.insts.len());
                    }
                }
            }
        }
        // 脚本顶层（非块内）函数声明：同步写全局对象，使 globalThis 可反射函数名。
        // 块内声明不走本臂（其全局可见性只经上方外层 var 写回面建立）。
        // 严格 eval 代码的函数声明绑定 eval 自身词法环境、不落全局对象：抑制全局对象属性写
        // （局部绑定读面未暴露），同时避免不可写全局内置名在 `DEFINE_GLOBAL_PROP_C`（`0x98`，
        // 严格 eval 路径经此指令）上误抛 strict `TypeError`。
        // 直接 eval 带调用方词法环境时声明落点改道：写调用方环境对象属性，
        // 不写全局对象。
        // eval 帧裸支臂块函数（作用域深度 1 的块级声明）已由上方写回臂处理（探测恢复
        // 调用方共享值 + 环境对象同步），不落本臂，避免函数对象无条件覆写环境对象。
        if ctx.is_global_scope
            && ctx.scopes.symbols.scopes.len() == 1
            && !(ctx.is_eval_script && ctx.is_strict)
            && !(ctx.is_eval_script && is_block_function)
        {
            if self.emit_eval_env_decl_write(&name, var_reg, ctx) {
                return Ok(None);
            }
            self.emit_global_func_bind_write(&name, var_reg, ctx);
        }
        Ok(None)
    }

    /// 函数声明物化：建形参 spec、编译体为子模块、创建闭包并把函数对象写入
    /// 声明绑定槽（名被捕获时同步建 cell）。顶层声明点与块级块入口初始化共用。
    ///
    /// # 前提
    /// - 声明名已有已初始化绑定（顶层为 var 预声明、块为 Let 预声明）；
    ///   `lookup` 对未声明名失败。
    ///
    /// # 副作用
    /// - 子模块登记进嵌套模块表；当前指令流发 CREATE_CLOSURE（及 MAKE_CELL /
    ///   STORE_VAR）。
    ///
    /// # 注意事项
    /// - 闭包的 upvalue/cell 捕获在函数入口的捕获分析期固定，本调用点的时序
    ///   只决定 CREATE_CLOSURE 在指令流中的落点。
    pub(crate) fn materialize_function_declaration(
        &self, fd: &oxide_parser::Function, name: &str, ctx: &mut CompileCtx, is_block_function: bool,
    ) -> Result<u32, CompileError> {
        let var_reg = ctx.lookup(name)?;
        ctx.reserve_reg(var_reg);
        self.materialize_function_closure(fd, name, var_reg, ctx, true, is_block_function)?;
        Ok(var_reg)
    }

    /// G 形支臂物化变体：闭包落 fresh 寄存器，不写块槽、不建 cell（同名
    /// 直接子占用块槽，嵌套捕获读槽 cell 与 V8 块绑定一致）。调用点经返回
    /// 寄存器把闭包写回外层 var 绑定。
    pub(crate) fn materialize_function_declaration_var_only(
        &self, fd: &oxide_parser::Function, name: &str, ctx: &mut CompileCtx, is_block_function: bool,
    ) -> Result<u32, CompileError> {
        let reg = ctx.alloc_reg();
        self.materialize_function_closure(fd, name, reg, ctx, false, is_block_function)?;
        Ok(reg)
    }

    fn materialize_function_closure(
        &self, fd: &oxide_parser::Function, name: &str, reg: u32, ctx: &mut CompileCtx, write_slot: bool,
        is_block_function: bool,
    ) -> Result<(), CompileError> {
        let mut param_names = Vec::new();
        for (idx, param) in fd.params.items.iter().enumerate() {
            match &param.pattern {
                oxide_parser::BindingPattern::BindingIdentifier(bi) => param_names.push(ParamSpec::Identifier {
                    name: bi.name.to_string(),
                    initializer: param.initializer.as_deref(),
                }),
                pattern => param_names.push(ParamSpec::Pattern {
                    synthetic_name: format!("@@param_{idx}"),
                    pattern,
                    initializer: param.initializer.as_deref(),
                }),
            }
        }
        if let Some(rest) = &fd.params.rest {
            self.push_rest_param(&rest.rest.argument, &mut param_names)?;
        }
        let body_stmts: &[Statement] = if let Some(body) = &fd.body { &body.statements } else { &[] };
        let own_strict = fd.has_use_strict_directive();
        let flags = FunctionFlags {
            is_expression_body: false,
            is_generator: fd.generator,
            is_async: fd.r#async,
            own_strict,
            name: Some(name),
            is_block_function,
        };
        let mut sub_module =
            self.compile_simple_function_body(&param_names, body_stmts, ctx, FunctionBodyContext::Ordinary, flags)?;
        sub_module.function_name = Some(name.to_string());
        ctx.nested.push(sub_module);
        ctx.inst(Inst::create_closure(Operand::Reg(reg), ctx.nested.len() as u16));
        if write_slot {
            if let Some((cell_idx, _)) = ctx.visible_cell(name) {
                ctx.inst(Inst::new(
                    OpCode::MAKE_CELL,
                    Operand::Reg(reg),
                    Operand::Imm(cell_idx as u16),
                    Operand::None,
                ));
            } else {
                ctx.inst(Inst::new(OpCode::STORE_VAR, Operand::Reg(reg), Operand::Reg(reg), Operand::None));
            }
        }
        Ok(())
    }
}
