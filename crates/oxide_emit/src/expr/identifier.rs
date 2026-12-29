//! 标识符表达式 emit：按绑定/builtin/全局解析寄存器。
//!
//! with 语句体内，自由标识符（非 with 内部声明的绑定）编译为动态解析：
//! 运行时先查 with 对象是否有该属性，命中则取属性值，否则回退静态解析。

use crate::compile_ctx::WithSrc;
use crate::{CompileCtx, Emitter};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;

impl Emitter {
    /// 静态标识符读取：可重赋依赖导入活读 / upvalue / 被捕获 cell / 全局槽。
    ///
    /// # 注意事项
    /// - 活读映射随函数继承（`function_body` 克隆父 ctx 映射）：嵌套函数内读
    ///   import 名与模块顶层同走命名空间活读。
    fn emit_static_identifier_read(&self, name: &str, ctx: &mut CompileCtx) -> Result<u32, CompileError> {
        // 形参名 TDZ：默认值表达式内引用当前形参与其后形参是形参环境未初始化
        // 绑定，运行期抛 ReferenceError（重名形参无 TDZ，编译期集为空）。判定置于
        // 读入口最前：被捕获参数在默认值发射期经 visible_cell 回退命中 CELL_GET，
        // 判定后置即漏判。
        if ctx.param_tdz_names.contains(name) {
            return self.emit_tdz_throw(&format!("Cannot access '{name}' before initialization"), ctx);
        }

        // 可重赋依赖的命名/默认导入：读点直接查依赖命名空间当前值，跟随源模块重赋。
        if let Some((_dep_ns, exported)) = ctx.module_live_imports.get(name).cloned() {
            let name_reg = self.load_string_const(&exported, ctx);
            // 活读一律按路径解析：命名空间槽可能歧义剔除或占位未初始化，
            // 声明表链解析承担 TDZ 与歧义属主选择。
            let path = ctx.module_live_import_paths.get(name).cloned().unwrap_or_default();
            let path_reg = self.load_string_const(&path, ctx);
            return self.emit_module_call(ctx, "__moduleGetPath", &[path_reg, name_reg]);
        }

        for (uv_idx, up) in ctx.current_upvalue_captures.iter().enumerate() {
            if up.name == name {
                let r = ctx.alloc_reg();
                let idx = uv_idx as u8;
                ctx.inst(Inst::new(OpCode::LOAD_UPVALUE, Operand::Reg(r), Operand::Imm(idx as u16), Operand::None));
                return Ok(r);
            }
        }

        // 捕获集是函数级名字并集：块级 let/const 的 cell 在块退出后仍存留，但名字
        // 已不在作用域链内。仅当名字当前可解析为真实词法绑定时才走 cell（隐式全局
        // 登记不算），否则落下方全局解析（未声明读经 LOAD_GLOBAL 抛 ReferenceError），
        // 不得按名误读已失效的 cell。索引按绑定实例取（`visible_cell` 已含可见性
        // 判定），同名多绑定各读各的 cell。
        if let Some((cell_idx, binding_reg)) = ctx.visible_cell(name) {
            let r = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::CELL_GET,
                Operand::Reg(r),
                Operand::Reg(binding_reg),
                Operand::Imm(cell_idx as u16),
            ));
            return Ok(r);
        }

        let var_reg = match ctx.lookup_or_builtin(name) {
            Ok(reg) => reg,
            Err(err @ CompileError::BeforeInitialization { .. }) => {
                // TDZ：块级预声明占位后，声明点前读取编译为运行时抛 ReferenceError。
                return self.emit_tdz_throw(&err.to_string(), ctx);
            }
            Err(err) => return Err(err),
        };
        let r = ctx.alloc_reg();
        // 顶层已声明 var 裸读与未声明标识符读同形：读全局对象属性（顶层 var 的唯一
        // 存储，引擎侧不保留镜像副本，见 `emit_ctx.rs` 的 `DeclCtx::global_tier_names` 字段
        // 文档），缺失抛 ReferenceError（unresolvable）。tier 名属性由
        // GlobalDeclarationInstantiation（脚本顶层声明实例化）序言创建（仅删除后缺失）；
        // 未声明名属性缺失即 unresolvable。已声明 var 不再落引擎侧镜像副本。
        // 隐式全局槽（读侧登记与写侧登记同属一个槽）同样读全局对象属性：属性是
        // 隐式全局值的唯一真源，嵌套函数内 delete 真删后外层裸读据此可见，引擎侧
        // 镜像槽不反映删除。
        // 已知 builtin 名（非局部遮蔽）同走全局对象属性：镜像槽无法自区分「A 侧
        // 缺位」与「A 侧在位值 undefined」（两者槽值皆 undefined），delete 真删后
        // 裸读须经属性在位判定抛 ReferenceError。
        if self.is_global_tier_name(ctx, name)
            || ctx.is_implicit_global_reg(var_reg)
            || (ctx.is_builtin(name)
                && !ctx.is_local_shadowing_builtin(name)
                // 严格 eval 自身声明名：声明与赋值都落本地槽，读经本地槽见声明值，
                // 全局属性的原生值不遮蔽（自由引用未声明时仍走全局属性臂）。
                && !ctx.is_eval_local_binding(name))
            // 宿主脚本顶层词法绑定（顶层 let/const/class）：镜像是跨脚本真源
            // （间接 eval 写、严格写经全局写臂镜像查询只更新镜像），帧槽仅由
            // 同脚本双写维持，读必须镜像优先才能见跨脚本更新。未捕获绑定无
            // cell/upvalue 路径（已在上方返回），此处即其静态读臂。
            || (ctx.is_global_scope && !ctx.is_eval_script && ctx.is_global_lexical_binding(name))
        {
            // 全局词法环境读：先查镜像（顶层 let/const 真源），未命中回退全局对象属性。
            let key_idx = ctx.add_constant(Constant::String(name.to_string()));
            ctx.inst(Inst::new(
                OpCode::LOAD_GLOBAL_LEX,
                Operand::Reg(r),
                Operand::Const(key_idx),
                Operand::None,
            ));
        } else {
            ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(r), Operand::Reg(var_reg), Operand::None));
        }
        Ok(r)
    }

    /// 取 with 栈指定层的域对象寄存器：本帧对象每次发一条 `CELL_GET` 从环境
    /// cell 取现值；子帧继承的对象先 LOAD_UPVALUE 取捕获 cell 现值落临时寄存器。
    ///
    /// # 注意事项
    /// - 不复用 `TO_OBJECT` 的寄存器：寄存器分配看不到这条跨分支活性，会把
    ///   域内动态读的结果槽映射到同一物理槽，把域对象覆写成读回的值，域内后续
    ///   名字探测全毁。环境 cell 是本帧内的稳定家，每次现取即免疫该复用；
    ///   循环体每轮重入 with 时替换式 `MAKE_CELL_FRESH` 换对象，现取也自然跟随。
    /// - 取回值必然存在：`with` 入口先执行 `MAKE_CELL_FRESH` 建立本 cell，
    ///   `CELL_GET` 的补建分支不会触发。
    /// - eval 环境层（`eval_env_param` 对应层）不建环境 cell：域对象直接取
    ///   合成形参寄存器（压帧实参拷贝写入，调用期稳定），零指令。
    pub(crate) fn fetch_with_obj_at(&self, ctx: &mut CompileCtx, level: usize) -> u32 {
        // eval 环境层：域对象即合成形参寄存器，无需 CELL_GET。环境层位置不固定
        // （eval 体自身 with 语句会在其后压更内层），按来源寄存器同一性匹配。
        if ctx.is_eval_script_with_env {
            if let Some(env_reg) = ctx.eval_env_reg() {
                if let Some(entry) = ctx.control_flow.with_stack.get(level) {
                    if matches!(entry.1, WithSrc::Frame { reg } if reg == env_reg) {
                        return env_reg;
                    }
                }
            }
        }
        let entry = &ctx.control_flow.with_stack[level];
        let src = entry.1;
        let cell_idx = entry.2;
        let tmp = ctx.alloc_reg();
        match src {
            WithSrc::Frame { reg } => {
                ctx.inst(Inst::new(
                    OpCode::CELL_GET,
                    Operand::Reg(tmp),
                    Operand::Reg(reg),
                    Operand::Imm(cell_idx as u16),
                ));
            }
            WithSrc::Upvalue { pos } => {
                ctx.inst(Inst::new(
                    OpCode::LOAD_UPVALUE,
                    Operand::Reg(tmp),
                    Operand::Imm(pos as u16),
                    Operand::None,
                ));
            }
        }
        tmp
    }

    /// with 内动态读取：逐层向外查域对象属性，全部未命中才回退静态解析。
    ///
    /// # 步骤
    /// 1. 用最内层域对象起，逐层向外做 `WITH_HAS` 判定（含原型链与 unscopables 过滤），
    ///    命中即发动态读并返回。
    /// 2. 全部域对象未命中走静态解析回退臂：形参 TDZ、upvalue、被捕获 cell、顶层已声明
    ///    var、已有符号绑定、全局词法环境。
    ///
    /// # 注意事项
    /// - 命中层还需查 `Symbol.unscopables` 过滤：值为对象且 `ToBoolean(Get(unsc, N))`
    ///   为真时该绑定被阻塞，继续向外层域对象查找。
    /// - 命中后补一次 `IN` 复查：`@@unscopables` 取值器可能已删掉属性，复查为假时
    ///   不向外层查找（规范 GetBindingValue 第 4e 步），sloppy 直接读回 undefined，
    ///   strict 抛 ReferenceError。
    ///
    /// # 边界与前提
    /// - 仅在 `with_stack` 非空且名字非 with 内部绑定时调用。
    /// - 对象属性存在性用 `in` 判定（含原型链），与对象环境记录的 HasBinding 一致。
    /// - `typeof_guard` 为真时，最后一支改用不抛的全局值读：`typeof` 对解析不到的引用
    ///   求值 `"undefined"`，不得走抛 ReferenceError 的那条路。普通读取必须抛，
    ///   所以只有 `typeof` 的操作数求值传真。
    pub(crate) fn emit_with_dynamic_read(
        &self, name: &str, ctx: &mut CompileCtx, typeof_guard: bool,
    ) -> Result<u32, CompileError> {
        let (key_reg, has_reg, obj_reg) = self.emit_with_has(name, ctx);

        let fallback_label = ctx.next_label_id();
        let end_label = ctx.next_label_id();
        ctx.inst(Inst::jmp_if_false(has_reg, fallback_label));

        // 命中臂补第 2 次 IN 复查：@@unscopables 的 getter 可能已删掉属性，
        // 复查为假时不向外层查找（规范 GetBindingValue 第 4e 步），sloppy
        // 直接读回 undefined，strict 抛 ReferenceError。
        let recheck_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(
            OpCode::IN,
            Operand::Reg(recheck_reg),
            Operand::Reg(key_reg),
            Operand::Reg(obj_reg),
        ));
        let recheck_false_label = ctx.next_label_id();
        ctx.inst(Inst::jmp_if_false(recheck_reg, recheck_false_label));

        // obj_reg 每次现取自环境 cell，本就是新鲜槽，可直接被 `GET_PROP_DYNAMIC`
        // 的结果覆写，不必再拷一份。
        let result_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(
            OpCode::GET_PROP_DYNAMIC,
            Operand::Reg(obj_reg),
            Operand::Reg(key_reg),
            Operand::Reg(result_reg),
        ));
        // eval 环境层 TDZ 哨兵检查：调用方 TDZ 期的继承条目以哨兵串物化进环境
        // 对象，读到哨兵按 TDZ 语义抛 ReferenceError（node 对调用方环境的惰性
        // 读取口径：引用的 TDZ 名在读取时抛）。带环境的 eval 帧与其嵌套起源帧
        // （is_eval_origin，经 @@with_N upvalue 持环境层）都检查；with 链层的值
        // 是真实域对象属性，恒不携哨兵，检查命中即环境层条目。
        if ctx.is_eval_script_with_env || ctx.is_eval_origin {
            let sentinel_idx =
                ctx.add_constant(Constant::String(oxide_bytecode::opcode::EVAL_TDZ_SENTINEL.to_string()));
            let sentinel_reg = ctx.alloc_reg();
            ctx.inst(Inst::load_const(Operand::Reg(sentinel_reg), sentinel_idx));
            let eq_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::STRICT_EQ,
                Operand::Reg(eq_reg),
                Operand::Reg(result_reg),
                Operand::Reg(sentinel_reg),
            ));
            let not_sentinel_label = ctx.next_label_id();
            ctx.inst(Inst::jmp_if_false(eq_reg, not_sentinel_label));
            let _ = self.emit_tdz_throw(&format!("Cannot access '{name}' before initialization"), ctx);
            ctx.inst(Inst::jmp(end_label));
            ctx.labels.set_label_pos(not_sentinel_label, ctx.insts.len());
        }
        ctx.inst(Inst::jmp(end_label));

        // 第 2 次 IN 复查为假：属性已被取值器删掉，不向外层查找。
        ctx.labels.set_label_pos(recheck_false_label, ctx.insts.len());
        if ctx.is_strict {
            // 严格模式抛 ReferenceError（与全局未声明读同形）。
            let _ = self.emit_tdz_throw(&format!("{name} is not defined"), ctx);
        } else {
            // 非严格模式读回 undefined。
            let undef_idx = ctx.add_constant(Constant::Undefined);
            ctx.inst(Inst::load_const(Operand::Reg(result_reg), undef_idx));
        }
        ctx.inst(Inst::jmp(end_label));

        ctx.labels.set_label_pos(fallback_label, ctx.insts.len());
        // 回退：形参名 TDZ / upvalue / 被捕获 cell / 顶层已声明 var / 已有符号绑定 /
        // 全局词法环境六选一。
        // 读全局词法环境用哪条指令由 `typeof_guard` 决定：typeof 对解析不到的引用求值
        // "undefined" 不得抛，用 `LOAD_GLOBAL_TYPEOF`（缺失属性求值 undefined）；
        // 普通读要按规范抛 ReferenceError，用 `LOAD_GLOBAL_LEX`。
        let global_read_op = if typeof_guard { OpCode::LOAD_GLOBAL_TYPEOF } else { OpCode::LOAD_GLOBAL_LEX };
        // 对象无该属性时才走此处，语义与静态解析一致。TDZ 判定置于回退入口最前：
        // 被捕获参数经 visible_cell 回退命中 CELL_GET，判定后置即漏判。
        self.emit_identifier_tdz_guard(name, ctx)?;
        if let Some((uv_idx, _)) = ctx.current_upvalue_captures.iter().enumerate().find(|(_, u)| u.name == name) {
            ctx.inst(Inst::new(
                OpCode::LOAD_UPVALUE,
                Operand::Reg(result_reg),
                Operand::Imm(uv_idx as u16),
                Operand::None,
            ));
        } else if let Some((cell_idx, binding_reg)) = ctx.visible_cell(name) {
            // 回退分支的捕获 cell 同样只在名字当前可解析为真实词法绑定时才有效；
            // 否则与静态解析一致：顶层 tier 名读全局对象属性，其余读 undefined
            // （with 回退不抛未解析引用）。
            ctx.inst(Inst::new(
                OpCode::CELL_GET,
                Operand::Reg(result_reg),
                Operand::Reg(binding_reg),
                Operand::Imm(cell_idx as u16),
            ));
        } else if self.is_global_tier_name(ctx, name) {
            // 顶层已声明 var：with 对象无该属性时回退读全局词法环境（镜像优先，
            // 未命中回退全局对象属性）。
            let key_idx = ctx.add_constant(Constant::String(name.to_string()));
            ctx.inst(Inst::new(
                global_read_op,
                Operand::Reg(result_reg),
                Operand::Const(key_idx),
                Operand::None,
            ));
        } else if let Some(reg) = ctx.scopes.symbols.lookup_any(name) {
            // 与静态读臂同形：隐式全局槽（宿主注入名）与已知 builtin 名（非局部
            // 遮蔽）都读全局词法环境（镜像优先，未命中回退全局对象属性）；
            // 局部遮蔽绑定保持 LOAD_VAR 读局部槽。严格 eval 自身声明名同静态读臂
            // 走本地槽（全局属性的原生值不遮蔽声明值）。
            if ctx.is_implicit_global_reg(reg)
                || (ctx.is_builtin(name) && !ctx.is_local_shadowing_builtin(name) && !ctx.is_eval_local_binding(name))
            {
                let key_idx = ctx.add_constant(Constant::String(name.to_string()));
                ctx.inst(Inst::new(
                    global_read_op,
                    Operand::Reg(result_reg),
                    Operand::Const(key_idx),
                    Operand::None,
                ));
            } else {
                ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(result_reg), Operand::Reg(reg), Operand::None));
            }
        } else {
            // 静态解析回退：与非 with 的静态读臂同一个解析入口。宿主注入名与未声明名
            // 在符号表里没有绑定，上面几臂都看不到它们，在此登记为隐式全局读槽后读全局
            // 词法环境（镜像优先，未命中回退全局对象属性），因此能读到宿主注入的
            // `console` 一类名字；此前直接落 undefined 会把该名字读成 undefined，
            // 下游按对象取属性即报「IC_GET_PROP on non-object」。
            // 解析失败保留 undefined 语义：with 回退不在编译期抛未解析引用。
            match ctx.lookup_or_builtin(name) {
                Ok(reg)
                    if ctx.is_implicit_global_reg(reg)
                        || (ctx.is_builtin(name) && !ctx.is_local_shadowing_builtin(name)) =>
                {
                    let key_idx = ctx.add_constant(Constant::String(name.to_string()));
                    ctx.inst(Inst::new(
                        global_read_op,
                        Operand::Reg(result_reg),
                        Operand::Const(key_idx),
                        Operand::None,
                    ));
                }
                Ok(reg) => {
                    ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(result_reg), Operand::Reg(reg), Operand::None));
                }
                Err(_) => {
                    let undef_idx = ctx.add_constant(Constant::Undefined);
                    ctx.inst(Inst::load_const(Operand::Reg(result_reg), undef_idx));
                }
            }
        }
        ctx.labels.set_label_pos(end_label, ctx.insts.len());

        Ok(result_reg)
    }

    /// 顶层词法绑定镜像写：写目标是顶层词法绑定（全局词法环境）时把新值同步写
    /// 镜像，使跨脚本（间接 eval）读经镜像见当前值。eval 脚本顶层词法落自身声明
    /// 环境，不写镜像；非顶层词法（块级）与顶层 var/隐式全局不属全局词法环境，
    /// 不写镜像。
    ///
    /// const/class 声明以 const 标志写镜像：运行期把名字登记进镜像隐藏 const 集，
    /// 直接 eval 泄漏名撞顶层 const 的裸写经 DEFINE_GLOBAL_PROP_C 落镜像前查集抛
    /// TypeError（node 的 Assignment to constant variable）。let 无标志，不登记。
    pub(crate) fn emit_global_lex_mirror_write(&self, name: &str, val_reg: u32, ctx: &mut CompileCtx) {
        if ctx.is_global_scope && !ctx.is_eval_script && ctx.is_global_lexical_binding(name) {
            let key_idx = ctx.add_constant(Constant::String(name.to_string()));
            // const 登记判定直查绑定声明 kind，不依赖 initialized 态：声明初始化点
            // 绑定尚未 init_var（在镜像写之后），lookup_const_flag 会因未初始化返回假。
            let is_const = ctx.scopes.symbols.lookup_any_binding(name).is_some_and(|(b, _)| b.is_const);
            if is_const {
                ctx.inst(Inst::store_global_lex_const(Operand::Reg(val_reg), key_idx));
            } else {
                ctx.inst(Inst::store_global_lex(Operand::Reg(val_reg), key_idx));
            }
        }
    }

    /// 发射 with 动态写的属性存在性判定（WITH_HAS），返回 (key_reg, has_reg, obj_reg)。
    /// 规范赋值引用解析先于 RHS 副作用，故在 RHS 求值前调用，key_reg 与 has_reg
    /// 跨 RHS 求值存活。
    ///
    /// # 步骤
    /// 1. 逐层向外查找域对象：最内层对象优先，未命中或被 `Symbol.unscopables`
    ///    阻塞则继续向外。
    /// 2. 命中把命中对象拷入 obj_reg 且 has_reg 为真；全部域对象未命中时
    ///    has_reg 为假，调用方回退外层静态路径。
    ///
    /// # 注意事项
    /// - obj_reg 仅在 has_reg 为真时有效，调用方未命中路径不得读它。
    pub(crate) fn emit_with_has(&self, name: &str, ctx: &mut CompileCtx) -> (u32, u32, u32) {
        let key_idx = ctx.add_constant(Constant::String(name.to_string()));
        let key_reg = ctx.alloc_reg();
        ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));

        let has_reg = ctx.alloc_reg();
        let obj_reg = ctx.alloc_reg();
        let hit_label = ctx.next_label_id();
        let miss_label = ctx.next_label_id();
        let last = ctx.control_flow.with_stack.len() - 1;
        // 从最内层向外逐层查找：下标越大越靠近内层，reverse 后先内层后外层。
        for level in (0..=last).rev() {
            let probe_reg = self.fetch_with_obj_at(ctx, level);
            ctx.inst(Inst::new(
                OpCode::WITH_HAS,
                Operand::Reg(has_reg),
                Operand::Reg(key_reg),
                Operand::Reg(probe_reg),
            ));
            let next_label = ctx.next_label_id();
            ctx.inst(Inst::jmp_if_false(has_reg, if level == 0 { miss_label } else { next_label }));
            // 命中把域对象拷入稳定寄存器供调用方取属性，跳命中入口；未命中继续向外。
            ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::Reg(obj_reg), Operand::Reg(probe_reg), Operand::None));
            ctx.inst(Inst::jmp(hit_label));
            if level > 0 {
                ctx.labels.set_label_pos(next_label, ctx.insts.len());
            }
        }
        // 全部域对象未命中：has_reg 为假，调用方回退外层静态路径。
        ctx.labels.set_label_pos(miss_label, ctx.insts.len());
        ctx.labels.set_label_pos(hit_label, ctx.insts.len());
        (key_reg, has_reg, obj_reg)
    }

    /// with 内动态写入：逐层向外查域对象，命中且未被 `Symbol.unscopables` 阻塞
    /// 则写命中对象，全部未命中才回退静态写入。
    ///
    /// # 边界与前提
    /// - 仅在 `with_stack` 非空且名字非 with 内部绑定时调用。
    /// - 对象属性存在性判定与动态读取一致（WITH_HAS），但写侧有意不复查属性
    ///   存在性（读侧命中后会再复查一次）；复查会把写落到隐式全局属性上。
    /// - 回退目标未在静态作用域声明时落隐式全局（sloppy 物化全局属性，
    ///   strict 抛 ReferenceError），与静态写路径同形。
    pub(crate) fn emit_with_dynamic_write(
        &self, name: &str, key_reg: u32, has_reg: u32, obj_reg: u32, val_reg: u32, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        let fallback_label = ctx.next_label_id();
        let end_label = ctx.next_label_id();
        ctx.inst(Inst::jmp_if_false(has_reg, fallback_label));

        // 写前补第 2 次 IN 复查：赋值右侧的 delete 或 @@unscopables 的 getter
        // 可能已删掉属性，复查为假时 strict 抛 ReferenceError、sloppy 仍 Set
        // （物化属性），不向外层查找。
        let recheck_reg = ctx.alloc_reg();
        ctx.inst(Inst::new(
            OpCode::IN,
            Operand::Reg(recheck_reg),
            Operand::Reg(key_reg),
            Operand::Reg(obj_reg),
        ));
        let recheck_false_label = ctx.next_label_id();
        ctx.inst(Inst::jmp_if_false(recheck_reg, recheck_false_label));

        // eval 环境层 const 写门：仅命中落在调用方环境层 E1 才查。命中对象 obj_reg
        // 与合成形参环境寄存器 env_reg 做 STRICT_EQ 同一性，相等即命中 E1；命中内层
        // with 对象时调用方同名 const 已被遮蔽，跳门直接写该对象属性。const 合成形参
        // 寄存器携本帧 const 名映射（名 → true，调用方 const 与帧自身 const 的并集，
        // 嵌套帧经 upvalue 继承）：名在集内写抛 TypeError（node 的 Assignment to
        // constant variable），映射缺失或名不在集内查得 undefined 跳过。
        if let (Some(cmap_reg), Some(env_reg)) = (ctx.eval_const_reg(), ctx.eval_env_reg()) {
            let e1_eq_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::STRICT_EQ,
                Operand::Reg(e1_eq_reg),
                Operand::Reg(obj_reg),
                Operand::Reg(env_reg),
            ));
            let not_e1_label = ctx.next_label_id();
            ctx.inst(Inst::jmp_if_false(e1_eq_reg, not_e1_label));

            let const_skip_label = ctx.next_label_id();
            ctx.inst(Inst::jmp_if_nullish(cmap_reg, const_skip_label));
            let const_hit_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::GET_PROP,
                Operand::Reg(cmap_reg),
                Operand::Reg(const_hit_reg),
                Operand::Reg(key_reg),
            ));
            ctx.inst(Inst::jmp_if_false(const_hit_reg, const_skip_label));
            let _ = self.emit_throw_error("TypeError", "Assignment to constant variable.", ctx)?;
            ctx.labels.set_label_pos(const_skip_label, ctx.insts.len());
            ctx.labels.set_label_pos(not_e1_label, ctx.insts.len());
        }

        // 写时点 HasProperty 检查（strict 缺失抛 ReferenceError，读侧 getter
        // 副作用可能已删除属性），与复合赋值同形。
        self.emit_put_prop_dynamic(obj_reg, key_reg, val_reg, ctx);
        ctx.inst(Inst::jmp(end_label));

        // 第 2 次 IN 复查为假：属性已被删除，不向外层查找。
        ctx.labels.set_label_pos(recheck_false_label, ctx.insts.len());
        if ctx.is_strict {
            // 严格模式抛 ReferenceError（与全局未声明写同形）。
            let _ = self.emit_tdz_throw(&format!("{name} is not defined"), ctx);
        } else {
            // 非严格模式仍 Set（物化属性）。
            self.emit_put_prop_dynamic(obj_reg, key_reg, val_reg, ctx);
        }
        ctx.inst(Inst::jmp(end_label));

        ctx.labels.set_label_pos(fallback_label, ctx.insts.len());
        // 回退写静态作用域：已声明绑定走常规写路径；未声明名是隐式全局
        // （sloppy 物化全局属性、strict 抛 ReferenceError），与静态写路径同形。
        self.emit_target_identifier_store(name, val_reg, ctx)?;
        ctx.labels.set_label_pos(end_label, ctx.insts.len());
        Ok(())
    }

    pub(crate) fn emit_identifier_expression(
        &self, ident: &oxide_parser::IdentifierReference, ctx: &mut CompileCtx,
    ) -> Result<u32, CompileError> {
        let name = ident.name.as_str();

        // with 体内的自由标识符走动态解析（对象属性优先，回退外层）。
        if !ctx.control_flow.with_stack.is_empty() && !ctx.is_with_internal_binding(name) {
            return self.emit_with_dynamic_read(name, ctx, false);
        }

        self.emit_static_identifier_read(name, ctx)
    }
}
