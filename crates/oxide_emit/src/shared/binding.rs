//! 解构绑定/赋值 emit：数组与对象 pattern 的绑定初始化、rest 收集与解构赋值。
//! 函数：`emit_bind_target`、`emit_binding_pattern`、`emit_array_binding`、
//! `emit_object_binding`、`emit_assign_target` 等。

use crate::{CompileCtx, Emitter};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::{
    ArrayAssignmentTarget, ArrayPattern, AssignmentTarget, AssignmentTargetMaybeDefault, AssignmentTargetProperty,
    BindingPattern, Expression, ObjectAssignmentTarget, ObjectPattern, VariableDeclarationKind,
};

impl Emitter {
    pub(crate) fn emit_default_if_undefined(
        &self, val_reg: u32, default_expr: &Expression, name: Option<&str>, ctx: &mut CompileCtx,
    ) -> Result<u32, CompileError> {
        let undef_reg = self.emit_undefined(ctx);
        let eq_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(
            OpCode::STRICT_EQ,
            Operand::Reg(eq_reg),
            Operand::Reg(val_reg),
            Operand::Reg(undef_reg),
        ));
        // val != undefined（eq 为 false）→ 跳过默认值
        let end_label = ctx.next_label_id();
        ctx.inst(Inst::jmp_if_false(eq_reg, end_label));
        let default_reg = self.emit_expression(default_expr, ctx)?;
        // 默认值表达式是匿名函数/箭头/class 时按绑定名推断 name（SetFunctionName）。
        if let Some(name) = name {
            if crate::is_anonymous_function_definition(default_expr) {
                if let Some(sub_mod) = ctx.nested.last_mut() {
                    if sub_mod.function_name.is_none() {
                        sub_mod.function_name = Some(name.to_string());
                    }
                }
            }
        }
        ctx.inst(Inst::new(
            OpCode::LOAD_VAR,
            Operand::Reg(val_reg),
            Operand::Reg(default_reg),
            Operand::None,
        ));
        ctx.labels.set_label_pos(end_label, ctx.insts.len());
        Ok(val_reg)
    }

    /// 绑定单个标识符到槽位。`fresh_cell` 为 true 时对被捕获绑定用 MAKE_CELL_FRESH
    /// （循环每迭代绑定：无条件新建 cell，本迭代闭包捕获新 cell）。
    ///
    /// # 边界与前提
    /// - 声明撞全局不可写内置（undefined/NaN/Infinity）：sloppy 静默跳过写（槽保留
    ///   入口预载原值），strict 抛 TypeError；局部遮蔽绑定不受影响。
    pub(crate) fn emit_bind_target(
        &self, name: &str, src_reg: u32, kind: VariableDeclarationKind, fresh_cell: bool, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        let target_reg = if matches!(kind, VariableDeclarationKind::Var) {
            // `var` 名已预声明（hoisting），复用预登记槽位而非新分配，使 n_registers 与 let/const 一致。
            if let Some(reg) = ctx.scopes.symbols.lookup_any(name) {
                reg
            } else {
                let var_reg = ctx.alloc_reg();
                ctx.declare(name, var_reg, kind)?;
                var_reg
            }
        } else {
            // let/const：本块预声明（TDZ 占位）则复用预登记槽位，不重复 declare；
            // 否则（for 头等未预声明路径）按原逻辑声明。
            if let Some(reg) = ctx.scopes.symbols.consume_predeclared_slot(name) {
                reg
            } else {
                let var_reg = ctx.alloc_reg();
                ctx.declare(name, var_reg, kind)?;
                var_reg
            }
        };
        // 头名回填：for 头绑定（字段 None）把覆盖 cell 索引写进绑定字段，解析点
        // 按绑定身份取索引。保留集门控：C-for 仅保留头名置位（非保留头名走寄存器
        // 循环，置位会使体区读命中陈旧 cell 致死循环）；for-in/for-of 全头名保留。
        // 深度门控：仅 for 语句自身作用域的声明点是头绑定声明点；体内嵌套作用域
        // 的同名遮蔽声明与 catch 参数不在此深度，不回填（否则遮蔽绑定的追加索引
        // 被头名索引覆写，声明写落入头绑定 cell 污染头值）。
        // 非 for 头绑定（函数级 / 块级 / catch 参数）已由各自路径置位，不在此覆盖。
        if ctx.decl.for_head_keep.contains(name) && ctx.decl.for_head_depth == Some(ctx.scopes.symbols.scopes.len()) {
            if let Some(&idx) = ctx.bindings.captured_bindings.get(name) {
                ctx.set_binding_cell_idx(name, idx);
            }
        }
        if ctx.targets_readonly_builtin(name, target_reg) {
            // 声明撞全局只读内置：eval（严格与 sloppy 同臂）的声明落 eval 自身
            // 声明式环境或调用方变量环境（PerformEval 的 variableEnv），不撞全局
            // 属性，放行到下方正常绑定路径：sloppy 带环境时声明写环境对象与
            // overlay（帧内读与调用返回后的读见声明值），严格 eval 落本地槽。
            // 全局脚本的声明实例化才撞不可写属性：sloppy 静默跳过写（槽保留
            // 入口预载原值），strict 在初始化求值后抛 TypeError。
            if !ctx.is_eval_script {
                if ctx.is_strict {
                    self.emit_throw_error("TypeError", "cannot assign to read-only property", ctx)?;
                }
                return Ok(());
            }
        }
        // 索引按绑定实例取（`resolve_bind_cell_idx` 已含可见性判定）：函数级
        // 绑定走回填索引，块级遮蔽绑定走预声明追加索引，catch 参数等块作用域
        // 就地声明现场追加；词法循环头名走捕获映射回退。
        if let Some(cell_idx) = ctx.resolve_bind_cell_idx(name) {
            // 每迭代 TDZ 占位已建（块入口预声明）时改发原位 MAKE_CELL：占位
            // cell 是本迭代新 cell，声明前创建的闭包（提升函数声明）已捕获它，
            // 原位更新使其跟随初始化；仅体区 fresh cell 场景（循环头绑定，占位
            // 一次性）发替换式 MAKE_CELL_FRESH。
            let op = if fresh_cell && !ctx.bindings.per_iter_predeclared_cells.contains(&cell_idx) {
                OpCode::MAKE_CELL_FRESH
            } else {
                OpCode::MAKE_CELL
            };
            // with 内 var 初始化：建槽与初始化写拆开——槽位先写 undefined，
            // 初始值经动态序写对象（对象有该属性则写对象，否则回退写槽位）。
            if !ctx.control_flow.with_stack.is_empty() && !ctx.is_with_internal_binding(name) {
                let undef_reg = self.emit_undefined(ctx);
                ctx.inst(Inst::new(op, Operand::Reg(undef_reg), Operand::Imm(cell_idx as u16), Operand::None));
                let (key_reg, has_reg, obj_reg) = self.emit_with_has(name, ctx);
                self.emit_with_dynamic_write(name, key_reg, has_reg, obj_reg, src_reg, ctx)?;
            } else {
                ctx.inst(Inst::new(op, Operand::Reg(src_reg), Operand::Imm(cell_idx as u16), Operand::None));
                // C 风格 for 头绑定：cell 之外补写绑定寄存器——循环体/test/update 读寄存器，
                // 每迭代 fresh 拷贝的源也是寄存器（见 `DeclCtx::for_head_store_registers`）。
                if ctx.decl.for_head_store_registers.contains(name) {
                    ctx.inst(Inst::new(
                        OpCode::STORE_VAR,
                        Operand::Reg(target_reg),
                        Operand::Reg(src_reg),
                        Operand::Imm(0),
                    ));
                }
            }
        } else if !ctx.control_flow.with_stack.is_empty() && !ctx.is_with_internal_binding(name) {
            // with 内 var 初始化：对象有该属性则写对象，否则写提升槽（动态解析）；
            // 未声明名经回退臂落隐式全局，与静态写路径同形。
            let (key_reg, has_reg, obj_reg) = self.emit_with_has(name, ctx);
            self.emit_with_dynamic_write(name, key_reg, has_reg, obj_reg, src_reg, ctx)?;
        } else {
            // const 声明路径 STORE_VAR 恒 b=0，不查运行时 guard。
            // guard 读 regs[rd] 判断槽是否已初始化，依赖槽初始为 undefined；
            // 声明冗余检查由编译期 declare() 完成（重复声明编译报错），
            // 运行时 guard 只服务"对 const 再赋值"（赋值路径，见 emit_assign_target）。
            ctx.inst(Inst::new(
                OpCode::STORE_VAR,
                Operand::Reg(target_reg),
                Operand::Reg(src_reg),
                Operand::Imm(0),
            ));
        }
        // 顶层词法双写镜像：宿主脚本（主脚本 + 宿主 evalScript）顶层 let/const 落
        // 全局词法环境，声明点把值写镜像，使跨脚本（间接 eval）读经镜像可见。
        // eval 脚本顶层词法落自身声明环境，不写镜像；块级词法（scope >0）与顶层
        // var 不属全局词法环境，不写镜像。
        self.emit_global_lex_mirror_write(name, src_reg, ctx);
        ctx.init_var(name);
        // 脚本顶层 var：同步写全局对象，使 globalThis.x 反射声明值。
        // with 体内 var 初始化已走动态序（对象属性优先），全局写由动态序回退臂
        // 承担，此处不重复写。
        // 直接 eval 带调用方词法环境时声明落点改道：写调用方环境对象属性，
        // 不写全局对象（声明被调用返回时的窗口回拷覆盖的问题由堆对象绕开）。
        // 严格 eval 的 var 绑定是局部的（eval 自身声明式环境，调用返回即弃），
        // 不落全局对象：全局写跳过，值只在声明绑定寄存器/cell。
        if ctx.is_global_scope
            && matches!(kind, VariableDeclarationKind::Var)
            && (ctx.control_flow.with_stack.is_empty() || ctx.is_with_internal_binding(name))
            && !(ctx.is_eval_script && ctx.is_strict)
        {
            if self.emit_eval_env_decl_write(name, src_reg, ctx) {
                return Ok(());
            }
            if CompileCtx::is_known_builtin(name) {
                // 内置名经同一声明写点落值：普通脚本经顶层 This 的
                // `DEFINE_GLOBAL_PROP`、eval 经 `DEFINE_GLOBAL_PROP_C`；既有可写
                // 属性仅更新值、保留原 e/c 描述符。只读三常量已在上方拦截，
                // 本路径不扩大 strict 抛错面。
                self.emit_global_prop_write(name, src_reg, ctx);
            } else {
                // 用户名的既有属性面：声明带初始化是 PutValue 语义，经
                // `DEFINE_GLOBAL_PROP_C`（`0x98`）并带 strict 分派。
                self.emit_global_put_write(name, src_reg, ctx);
            }
        }
        // REPL 持久模式：let/const 也写全局对象属性，使跨轮次读取可见。
        if ctx.repl_persist && ctx.is_global_scope && !matches!(kind, VariableDeclarationKind::Var) {
            self.emit_global_prop_write(name, src_reg, ctx);
        }
        Ok(())
    }

    pub(crate) fn emit_assign_target(
        &self, target: &AssignmentTarget, src_reg: u32, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        match target {
            AssignmentTarget::AssignmentTargetIdentifier(id) => {
                let name = id.name.as_str();
                // 解构赋值目标：TDZ 写抛 ReferenceError，const 写抛 TypeError（编译期拦截）。
                self.emit_identifier_tdz_guard(name, ctx)?;
                self.emit_const_write_guard(name, ctx)?;
                // 目标若是 upvalue 引用，走 STORE_UPVALUE（与表达式赋值写点同臂序）。
                if let Some(uv_idx) = ctx.current_upvalue_captures.iter().position(|u| u.name == name) {
                    ctx.inst(Inst::new(
                        OpCode::STORE_UPVALUE,
                        Operand::Imm(0),
                        Operand::Reg(src_reg),
                        Operand::Imm(uv_idx as u16),
                    ));
                    self.emit_global_lex_mirror_write(name, src_reg, ctx);
                    self.emit_module_write_through(name, src_reg, ctx)?;
                    return Ok(());
                }
                // 目标若是被捕获 cell，走 CELL_SET；仅当名字当前可解析为真实词法绑定时才写
                // cell，否则落下方全局解析（未声明名不建隐式全局登记）。索引按绑定实例
                // 取（`visible_cell` 已含可见性判定），同名多绑定各写各的 cell。
                if let Some((cell_idx, _)) = ctx.visible_cell(name) {
                    ctx.inst(Inst::new(
                        OpCode::CELL_SET,
                        Operand::None,
                        Operand::Reg(src_reg),
                        Operand::Imm(cell_idx as u16),
                    ));
                    // 带环境 sloppy eval 的 varEnv 驻留名 cell 写同步写回调用方环境
                    // 对象与 overlay，与裸赋值写点同形；eval 自身词法绑定不写回。
                    if ctx.is_eval_env_resident_name(name) {
                        self.emit_eval_env_decl_write(name, src_reg, ctx);
                    }
                    self.emit_global_lex_mirror_write(name, src_reg, ctx);
                    self.emit_module_write_through(name, src_reg, ctx)?;
                    return Ok(());
                }
                let var_reg = ctx.lookup_or_global(name);
                // 严格 eval 自身声明名（eval_local_var_names）是本地绑定：撞只读内置
                // 名不抛（写落本地槽），下方可写内置全局写同步跳过。
                if ctx.targets_readonly_builtin(name, var_reg) && !ctx.is_eval_local_binding(name) {
                    // 全局不可写内置：sloppy 静默跳过写（槽保留入口预载原值）；
                    // strict 抛 TypeError（put 失败）。
                    if ctx.is_strict {
                        self.emit_throw_error("TypeError", "cannot assign to read-only property", ctx)?;
                    }
                    return Ok(());
                }
                let is_tier = self.is_global_tier_name(ctx, name);
                let is_implicit = ctx.is_implicit_global_reg(var_reg);
                if is_tier {
                    // 顶层已声明 var 解构赋值目标：值写入全局对象属性——顶层 var 值的唯一存储是全局对象属性，引擎侧不另存副本。
                    self.emit_tier_global_write(name, src_reg, ctx);
                    return Ok(());
                }
                ctx.inst(Inst::new(
                    OpCode::STORE_VAR,
                    Operand::Reg(var_reg),
                    Operand::Reg(src_reg),
                    Operand::Imm(if ctx.lookup_const_flag(name) { 1 } else { 0 }),
                ));
                if is_implicit {
                    if ctx.is_strict {
                        // 严格未声明写：运行期回退查全局对象自有属性，缺失抛
                        // ReferenceError。
                        self.emit_strict_undeclared_write(name, var_reg, ctx)?;
                    } else {
                        self.emit_implicit_global_write(name, var_reg, ctx);
                    }
                } else if ctx.targets_writable_builtin(name, var_reg) && !ctx.is_eval_local_binding(name) {
                    // 可写内置名：值同步落全局对象属性。严格 eval 自身声明名跳过：
                    // 赋值只落 eval 本地槽，globalThis 保持原生值。
                    self.emit_global_put_write(name, var_reg, ctx);
                }
                // 带环境 sloppy eval 的 varEnv 驻留名写回调用方变量环境，与裸赋值
                // 写点同形；eval 自身词法绑定与隐式全局不写回。
                if ctx.is_eval_env_resident_name(name) && !is_implicit {
                    self.emit_eval_env_decl_write(name, src_reg, ctx);
                }
                // 顶层词法双写镜像：值同步写镜像，使跨脚本（间接 eval）读经镜像见当前值。
                self.emit_global_lex_mirror_write(name, src_reg, ctx);
                // live 模块顶层解构赋值目标同样写穿命名空间条目。
                self.emit_module_write_through(name, src_reg, ctx)?;
                Ok(())
            }
            AssignmentTarget::ArrayAssignmentTarget(ap) => self.emit_array_assignment(ap, src_reg, ctx),
            AssignmentTarget::ObjectAssignmentTarget(op) => self.emit_object_assignment(op, src_reg, ctx),
            _ => Err(CompileError::Unsupported {
                detail: "assignment target not supported".into(),
            }),
        }
    }

    pub(crate) fn emit_binding_pattern(
        &self, pattern: &BindingPattern, src_reg: u32, kind: VariableDeclarationKind, fresh_cell: bool,
        ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        match pattern {
            BindingPattern::BindingIdentifier(bi) => {
                self.emit_bind_target(bi.name.as_str(), src_reg, kind, fresh_cell, ctx)
            }
            BindingPattern::ArrayPattern(ap) => self.emit_array_binding(ap, src_reg, kind, fresh_cell, ctx),
            BindingPattern::ObjectPattern(op) => self.emit_object_binding(op, src_reg, kind, fresh_cell, ctx),
            BindingPattern::AssignmentPattern(ap) => {
                // `[x = fn]`：默认值函数按绑定名推断 name。
                let name = match &ap.left {
                    BindingPattern::BindingIdentifier(bi) => Some(bi.name.as_str()),
                    _ => None,
                };
                let val_reg = self.emit_default_if_undefined(src_reg, &ap.right, name, ctx)?;
                self.emit_binding_pattern(&ap.left, val_reg, kind, fresh_cell, ctx)
            }
        }
    }

    fn emit_array_binding(
        &self, ap: &ArrayPattern, src_reg: u32, kind: VariableDeclarationKind, fresh_cell: bool, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        ctx.inst(Inst::new(OpCode::FOR_OF_INIT, Operand::None, Operand::Reg(src_reg), Operand::None));
        for elem in &ap.elements {
            let has_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(OpCode::FOR_OF_DONE, Operand::Reg(has_reg), Operand::None, Operand::None));
            let val_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(OpCode::FOR_OF_NEXT, Operand::Reg(val_reg), Operand::None, Operand::None));
            if let Some(pattern) = elem {
                self.emit_binding_pattern(pattern, val_reg, kind, fresh_cell, ctx)?;
            }
        }
        if let Some(rest) = &ap.rest {
            let rest_reg = self.emit_collect_rest_array(ctx)?;
            self.emit_binding_pattern(&rest.argument, rest_reg, kind, fresh_cell, ctx)?;
        }
        ctx.inst(Inst::new(OpCode::FOR_OF_CLOSE, Operand::None, Operand::None, Operand::None));
        Ok(())
    }

    fn emit_collect_rest_array(&self, ctx: &mut CompileCtx) -> Result<u32, CompileError> {
        let rest_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::NEW_ARRAY, Operand::Reg(rest_reg), Operand::None, Operand::None));
        let idx_reg = ctx.alloc_reg();
        let zero_idx = ctx.add_constant(Constant::Int(0));
        ctx.inst(Inst::load_const(Operand::Reg(idx_reg), zero_idx));
        let loop_start = ctx.next_label_id();
        let loop_end = ctx.next_label_id();
        ctx.labels.set_label_pos(loop_start, ctx.insts.len());
        let has_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::FOR_OF_DONE, Operand::Reg(has_reg), Operand::None, Operand::None));
        ctx.inst(Inst::jmp_if_false(has_reg, loop_end));
        let val_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::FOR_OF_NEXT, Operand::Reg(val_reg), Operand::None, Operand::None));
        ctx.inst(Inst::new(
            OpCode::SET_ELEM,
            Operand::Reg(rest_reg),
            Operand::Reg(idx_reg),
            Operand::Reg(val_reg),
        ));
        // a 槽别名 rd：增减指令双写合并为一次，idx_reg 新值供下一轮 SET_ELEM 使用。
        ctx.inst(Inst::new(OpCode::INC_PRE, Operand::Reg(idx_reg), Operand::Reg(idx_reg), Operand::None));
        ctx.inst(Inst::jmp(loop_start));
        ctx.labels.set_label_pos(loop_end, ctx.insts.len());
        Ok(rest_reg)
    }

    fn emit_object_binding(
        &self, op: &ObjectPattern, src_reg: u32, kind: VariableDeclarationKind, fresh_cell: bool, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        // 对象解构先 ToObject(rhs)：null/undefined 抛 TypeError（含空 pattern），
        // 原始值包装为对应对象，保证属性读取与 rest 都以对象为源。
        // 写到临时寄存器，保留 src_reg 原值（声明初始化路径的返回值语义）。
        let obj_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(obj_reg), Operand::Reg(src_reg), Operand::None));
        ctx.inst(Inst::new(OpCode::TO_OBJECT, Operand::Reg(obj_reg), Operand::None, Operand::None));
        // 有 rest 时构建运行时 excluded 数组：静态 key 直接 push 常量，computed key 求值结果 push 值。
        let mut excluded = Vec::new();
        let mut excl_arr_reg = None;
        let mut excl_push = 0usize;
        if op.rest.is_some() {
            excl_arr_reg = Some(self.emit_new_excluded_array(ctx));
        }
        for prop in &op.properties {
            let (prop_reg, static_key, key_reg) = self.emit_object_property_read_key(obj_reg, &prop.key, ctx)?;
            if let Some(key) = static_key {
                excluded.push(key.clone());
                if let Some(arr) = excl_arr_reg {
                    self.emit_push_excluded_key(arr, None, &key, excl_push, ctx);
                    excl_push += 1;
                }
            } else if let (Some(arr), Some(key_reg)) = (excl_arr_reg, key_reg) {
                self.emit_push_excluded_key(arr, Some(key_reg), "", excl_push, ctx);
                excl_push += 1;
            }
            self.emit_binding_pattern(&prop.value, prop_reg, kind, fresh_cell, ctx)?;
        }
        if let Some(rest) = &op.rest {
            let rest_reg = ctx.alloc_reg();
            let excluded_idx = ctx.add_constant(Constant::String(excluded.join("\0")));
            ctx.inst(Inst::rest_object(
                Operand::Reg(rest_reg),
                Operand::Reg(obj_reg),
                excluded_idx as u32,
                excl_arr_reg.map(Operand::Reg),
            ));
            self.emit_binding_pattern(&rest.argument, rest_reg, kind, fresh_cell, ctx)?;
        }
        Ok(())
    }

    /// 新建运行时 excluded 数组（NEW_ARRAY），供 REST_OBJECT 排除 computed key。
    fn emit_new_excluded_array(&self, ctx: &mut CompileCtx) -> u32 {
        let arr = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::NEW_ARRAY, Operand::Reg(arr), Operand::None, Operand::None));
        arr
    }

    /// 向 excluded 数组下标 `idx` 写入一个键：`key_val` 为运行时寄存器值，否则用 `key_str` 常量。
    fn emit_push_excluded_key(&self, arr: u32, key_val: Option<u32>, key_str: &str, idx: usize, ctx: &mut CompileCtx) {
        let val_reg = match key_val {
            Some(kv) => kv,
            None => {
                let ki = ctx.add_constant(Constant::String(key_str.to_string()));
                let kr = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(kr), ki));
                kr
            }
        };
        let elem_idx = ctx.alloc_reg();
        let cidx = ctx.add_constant(Constant::Int(idx as i32));
        ctx.inst(Inst::load_const(Operand::Reg(elem_idx), cidx));
        ctx.inst(Inst::new(
            OpCode::SET_ELEM,
            Operand::Reg(arr),
            Operand::Reg(elem_idx),
            Operand::Reg(val_reg),
        ));
    }

    fn emit_assignment_maybe_default(
        &self, target: &AssignmentTargetMaybeDefault, src_reg: u32, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        match target {
            AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(default) => {
                let name = match &default.binding {
                    AssignmentTarget::AssignmentTargetIdentifier(id) => Some(id.name.as_str()),
                    _ => None,
                };
                let val_reg = self.emit_default_if_undefined(src_reg, &default.init, name, ctx)?;
                self.emit_assign_target(&default.binding, val_reg, ctx)
            }
            AssignmentTargetMaybeDefault::ArrayAssignmentTarget(ap) => self.emit_array_assignment(ap, src_reg, ctx),
            AssignmentTargetMaybeDefault::ObjectAssignmentTarget(op) => self.emit_object_assignment(op, src_reg, ctx),
            AssignmentTargetMaybeDefault::AssignmentTargetIdentifier(id) => {
                let name = id.name.as_str();
                // 解构赋值目标：TDZ 写抛 ReferenceError，const 写抛 TypeError（编译期拦截）。
                self.emit_identifier_tdz_guard(name, ctx)?;
                self.emit_const_write_guard(name, ctx)?;
                // 目标若是 upvalue 引用，走 STORE_UPVALUE（与表达式赋值写点同臂序）。
                if let Some(uv_idx) = ctx.current_upvalue_captures.iter().position(|u| u.name == name) {
                    ctx.inst(Inst::new(
                        OpCode::STORE_UPVALUE,
                        Operand::Imm(0),
                        Operand::Reg(src_reg),
                        Operand::Imm(uv_idx as u16),
                    ));
                    self.emit_global_lex_mirror_write(name, src_reg, ctx);
                    self.emit_module_write_through(name, src_reg, ctx)?;
                    return Ok(());
                }
                // 目标若是被捕获 cell，走 CELL_SET；仅当名字当前可解析为真实词法绑定时才写
                // cell，否则落下方全局解析（未声明名不建隐式全局登记）。索引按绑定实例
                // 取（`visible_cell` 已含可见性判定），同名多绑定各写各的 cell。
                if let Some((cell_idx, _)) = ctx.visible_cell(name) {
                    ctx.inst(Inst::new(
                        OpCode::CELL_SET,
                        Operand::None,
                        Operand::Reg(src_reg),
                        Operand::Imm(cell_idx as u16),
                    ));
                    // 带环境 sloppy eval 的 varEnv 驻留名 cell 写同步写回调用方环境
                    // 对象与 overlay，与裸赋值写点同形；eval 自身词法绑定不写回。
                    if ctx.is_eval_env_resident_name(name) {
                        self.emit_eval_env_decl_write(name, src_reg, ctx);
                    }
                    self.emit_global_lex_mirror_write(name, src_reg, ctx);
                    self.emit_module_write_through(name, src_reg, ctx)?;
                    return Ok(());
                }
                let var_reg = ctx.lookup_or_global(name);
                // 严格 eval 自身声明名（eval_local_var_names）是本地绑定：撞只读内置
                // 名不抛（写落本地槽），下方可写内置全局写同步跳过。
                if ctx.targets_readonly_builtin(name, var_reg) && !ctx.is_eval_local_binding(name) {
                    // 全局不可写内置：sloppy 静默跳过写（槽保留入口预载原值）；
                    // strict 抛 TypeError（put 失败）。
                    if ctx.is_strict {
                        self.emit_throw_error("TypeError", "cannot assign to read-only property", ctx)?;
                    }
                    return Ok(());
                }
                let is_tier = self.is_global_tier_name(ctx, name);
                let is_implicit = ctx.is_implicit_global_reg(var_reg);
                if is_tier {
                    // 顶层已声明 var 解构赋值目标：值写入全局对象属性——顶层 var 值的唯一存储是全局对象属性，引擎侧不另存副本。
                    self.emit_tier_global_write(name, src_reg, ctx);
                    return Ok(());
                }
                ctx.inst(Inst::new(
                    OpCode::STORE_VAR,
                    Operand::Reg(var_reg),
                    Operand::Reg(src_reg),
                    Operand::Imm(if ctx.lookup_const_flag(name) { 1 } else { 0 }),
                ));
                if is_implicit {
                    if ctx.is_strict {
                        // 严格未声明写：运行期回退查全局对象自有属性，缺失抛
                        // ReferenceError。
                        self.emit_strict_undeclared_write(name, var_reg, ctx)?;
                    } else {
                        self.emit_implicit_global_write(name, var_reg, ctx);
                    }
                } else if ctx.targets_writable_builtin(name, var_reg) && !ctx.is_eval_local_binding(name) {
                    // 可写内置名：值同步落全局对象属性。严格 eval 自身声明名跳过：
                    // 赋值只落 eval 本地槽，globalThis 保持原生值。
                    self.emit_global_put_write(name, var_reg, ctx);
                }
                // 带环境 sloppy eval 的 varEnv 驻留名写回调用方变量环境，与裸赋值
                // 写点同形；eval 自身词法绑定与隐式全局不写回。
                if ctx.is_eval_env_resident_name(name) && !is_implicit {
                    self.emit_eval_env_decl_write(name, src_reg, ctx);
                }
                // 顶层词法双写镜像：值同步写镜像，使跨脚本（间接 eval）读经镜像见当前值。
                self.emit_global_lex_mirror_write(name, src_reg, ctx);
                // live 模块顶层解构赋值目标同样写穿命名空间条目。
                self.emit_module_write_through(name, src_reg, ctx)?;
                Ok(())
            }
            _ => Err(CompileError::Unsupported {
                detail: "assignment target not supported".into(),
            }),
        }
    }

    pub(crate) fn emit_array_assignment(
        &self, ap: &ArrayAssignmentTarget, src_reg: u32, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        ctx.inst(Inst::new(OpCode::FOR_OF_INIT, Operand::None, Operand::Reg(src_reg), Operand::None));
        for elem in &ap.elements {
            let has_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(OpCode::FOR_OF_DONE, Operand::Reg(has_reg), Operand::None, Operand::None));
            let val_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(OpCode::FOR_OF_NEXT, Operand::Reg(val_reg), Operand::None, Operand::None));
            if let Some(target) = elem {
                self.emit_assignment_maybe_default(target, val_reg, ctx)?;
            }
        }
        if let Some(rest) = &ap.rest {
            let rest_reg = self.emit_collect_rest_array(ctx)?;
            self.emit_assign_target(&rest.target, rest_reg, ctx)?;
        }
        ctx.inst(Inst::new(OpCode::FOR_OF_CLOSE, Operand::None, Operand::None, Operand::None));
        Ok(())
    }

    pub(crate) fn emit_object_assignment(
        &self, op: &ObjectAssignmentTarget, src_reg: u32, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        // 对象解构先 ToObject(rhs)：null/undefined 抛 TypeError（含空 pattern），
        // 原始值包装为对应对象，保证属性读取与 rest 都以对象为源。
        // 写到临时寄存器，保留 src_reg 原值（解构赋值表达式返回值 = rhs）。
        let obj_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(obj_reg), Operand::Reg(src_reg), Operand::None));
        ctx.inst(Inst::new(OpCode::TO_OBJECT, Operand::Reg(obj_reg), Operand::None, Operand::None));
        let mut excluded = Vec::new();
        let mut excl_arr_reg = None;
        let mut excl_push = 0usize;
        if op.rest.is_some() {
            excl_arr_reg = Some(self.emit_new_excluded_array(ctx));
        }
        for prop in &op.properties {
            match prop {
                AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(id) => {
                    let key = id.binding.name.as_str().to_string();
                    excluded.push(key.clone());
                    if let Some(arr) = excl_arr_reg {
                        self.emit_push_excluded_key(arr, None, &key, excl_push, ctx);
                        excl_push += 1;
                    }
                    let mut prop_reg = self.emit_object_property_read(obj_reg, &key, ctx);
                    if let Some(default_expr) = &id.init {
                        let name = id.binding.name.as_str();
                        prop_reg = self.emit_default_if_undefined(prop_reg, default_expr, Some(name), ctx)?;
                    }
                    let name = id.binding.name.as_str();
                    // 解构赋值目标：TDZ 写抛 ReferenceError，const 写抛 TypeError（编译期拦截）。
                    self.emit_identifier_tdz_guard(name, ctx)?;
                    self.emit_const_write_guard(name, ctx)?;
                    // 目标若是 upvalue 引用，走 STORE_UPVALUE（与表达式赋值写点同臂序）。
                    if let Some(uv_idx) = ctx.current_upvalue_captures.iter().position(|u| u.name == name) {
                        ctx.inst(Inst::new(
                            OpCode::STORE_UPVALUE,
                            Operand::Imm(0),
                            Operand::Reg(prop_reg),
                            Operand::Imm(uv_idx as u16),
                        ));
                        self.emit_global_lex_mirror_write(name, prop_reg, ctx);
                        self.emit_module_write_through(name, prop_reg, ctx)?;
                        continue;
                    }
                    // 目标若是被捕获 cell，走 CELL_SET；仅当名字当前可解析为真实词法绑定时才写
                    // cell，否则落下方全局解析（未声明名不建隐式全局登记）。索引按绑定实例
                    // 取（`visible_cell` 已含可见性判定），同名多绑定各写各的 cell。
                    if let Some((cell_idx, _)) = ctx.visible_cell(name) {
                        ctx.inst(Inst::new(
                            OpCode::CELL_SET,
                            Operand::None,
                            Operand::Reg(prop_reg),
                            Operand::Imm(cell_idx as u16),
                        ));
                        // 带环境 sloppy eval 的 varEnv 驻留名 cell 写同步写回调用方环境
                        // 对象与 overlay，与裸赋值写点同形；eval 自身词法绑定不写回。
                        if ctx.is_eval_env_resident_name(name) {
                            self.emit_eval_env_decl_write(name, prop_reg, ctx);
                        }
                        self.emit_global_lex_mirror_write(name, prop_reg, ctx);
                        self.emit_module_write_through(name, prop_reg, ctx)?;
                        continue;
                    }
                    let var_reg = ctx.lookup_or_global(name);
                    // 严格 eval 自身声明名是本地绑定：撞只读内置名不抛（写落本地槽）。
                    if ctx.targets_readonly_builtin(name, var_reg) && !ctx.is_eval_local_binding(name) {
                        // 全局不可写内置：sloppy 静默跳过该属性写（其余属性继续赋值）；
                        // strict 抛 TypeError（put 失败）。
                        if ctx.is_strict {
                            self.emit_throw_error("TypeError", "cannot assign to read-only property", ctx)?;
                        }
                        continue;
                    }
                    let is_tier = self.is_global_tier_name(ctx, name);
                    let is_implicit = ctx.is_implicit_global_reg(var_reg);
                    if is_tier {
                        // 顶层已声明 var 解构赋值目标：值写入全局对象属性——顶层 var 值的唯一存储是全局对象属性，引擎侧不另存副本。
                        self.emit_tier_global_write(name, prop_reg, ctx);
                        continue;
                    }
                    ctx.inst(Inst::new(
                        OpCode::STORE_VAR,
                        Operand::Reg(var_reg),
                        Operand::Reg(prop_reg),
                        Operand::Imm(if ctx.lookup_const_flag(name) { 1 } else { 0 }),
                    ));
                    if is_implicit {
                        if ctx.is_strict {
                            // 严格未声明写：运行期回退查全局对象自有属性，缺失抛
                            // ReferenceError。
                            self.emit_strict_undeclared_write(name, var_reg, ctx)?;
                        } else {
                            self.emit_implicit_global_write(name, var_reg, ctx);
                        }
                    } else if ctx.targets_writable_builtin(name, var_reg) && !ctx.is_eval_local_binding(name) {
                        // 可写内置名：值同步落全局对象属性（其余属性继续赋值）。
                        // 严格 eval 自身声明名跳过：赋值只落 eval 本地槽。
                        self.emit_global_put_write(name, var_reg, ctx);
                    }
                    // 带环境 sloppy eval 的 varEnv 驻留名写回调用方变量环境，与裸赋值
                    // 写点同形；eval 自身词法绑定与隐式全局不写回。
                    if ctx.is_eval_env_resident_name(name) && !is_implicit {
                        self.emit_eval_env_decl_write(name, prop_reg, ctx);
                    }
                    // 顶层词法双写镜像：值同步写镜像，使跨脚本（间接 eval）读经镜像见当前值。
                    self.emit_global_lex_mirror_write(name, prop_reg, ctx);
                    // live 模块顶层解构赋值目标同样写穿命名空间条目。
                    self.emit_module_write_through(name, prop_reg, ctx)?;
                }
                AssignmentTargetProperty::AssignmentTargetPropertyProperty(prop) => {
                    let (prop_reg, static_key, key_reg) =
                        self.emit_object_property_read_key(obj_reg, &prop.name, ctx)?;
                    if let Some(key) = static_key {
                        excluded.push(key.clone());
                        if let Some(arr) = excl_arr_reg {
                            self.emit_push_excluded_key(arr, None, &key, excl_push, ctx);
                            excl_push += 1;
                        }
                    } else if let (Some(arr), Some(key_reg)) = (excl_arr_reg, key_reg) {
                        self.emit_push_excluded_key(arr, Some(key_reg), "", excl_push, ctx);
                        excl_push += 1;
                    }
                    self.emit_assignment_maybe_default(&prop.binding, prop_reg, ctx)?;
                }
            }
        }
        if let Some(rest) = &op.rest {
            let rest_reg = ctx.alloc_reg();
            let excluded_idx = ctx.add_constant(Constant::String(excluded.join("\0")));
            ctx.inst(Inst::rest_object(
                Operand::Reg(rest_reg),
                Operand::Reg(obj_reg),
                excluded_idx as u32,
                excl_arr_reg.map(Operand::Reg),
            ));
            self.emit_assign_target(&rest.target, rest_reg, ctx)?;
        }
        Ok(())
    }
}
