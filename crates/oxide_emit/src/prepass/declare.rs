//! emit 前置 pass，声明预登记：函数/var 声明提升预声明、块级函数声明按 ES2015
//! 块绑定预声明、let/const/class 建 TDZ 占位。

use std::collections::HashSet;

use crate::capture::collect_binding_pattern_names;
use crate::symbol_table::ScopeKind;
use crate::{CompileCtx, Emitter};
use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_diag::CompileError;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_parser::{BindingPattern, Declaration, ExportDefaultDeclarationKind, Statement, VariableDeclarationKind};

impl Emitter {
    pub(crate) fn predeclare_function_declarations(&self, statements: &[Statement], ctx: &mut CompileCtx) {
        for statement in statements {
            let function = match statement {
                Statement::FunctionDeclaration(f) => f,
                Statement::ExportNamedDeclaration(exp) => match &exp.declaration {
                    Some(Declaration::FunctionDeclaration(f)) => f,
                    _ => continue,
                },
                // export default function：具名声明名 / 匿名的合成 `*default*` 名
                // 按函数声明提升并预初始化（模块实例化期即绑定函数对象）。
                Statement::ExportDefaultDeclaration(exp) => match &exp.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(f) => f,
                    _ => continue,
                },
                _ => continue,
            };
            let name = match &function.id {
                Some(identifier) => identifier.name.to_string(),
                None => "*default*".to_string(),
            };
            let reg = ctx.alloc_reg();
            let _ = ctx.declare_initialized(name.as_str(), reg, VariableDeclarationKind::Var);
        }
    }

    /// 预声明函数体直接子级中标签链直接包裹的函数声明名（Annex B.3.2 Labelled
    /// Function Declarations）：sloppy 下标签不改变执行流，该声明的名与直接子
    /// 函数声明一样是函数作用域 `var` 绑定，须在入口物化闭包前完成预登记。
    ///
    /// # 边界与前提
    /// - 仅扫描直接子语句（标签链展开后须是函数声明）；标签包块等其它形归块面
    ///   块级函数预声明路径。
    /// - 与块级函数名收集路径可能对同名重复建绑定：`declare_initialized` 命中
    ///   已存在绑定时只补初始化标志，不改变既有寄存器分配，语义幂等。
    pub(crate) fn predeclare_labeled_function_declarations(&self, statements: &[Statement], ctx: &mut CompileCtx) {
        for statement in statements {
            let Some(function) = Self::labeled_function_decl(statement) else {
                continue;
            };
            let Some(identifier) = &function.id else {
                continue;
            };
            let reg = ctx.alloc_reg();
            let _ = ctx.declare_initialized(identifier.name.as_str(), reg, VariableDeclarationKind::Var);
        }
    }

    /// 预声明单个 `var` 名：仅顶层（全局作用域）的内置名落内置镜像槽（预载全局
    /// 属性值的固定寄存器槽，本轮求值开始时预载），使 GlobalDeclarationInstantiation
    /// （脚本顶层声明实例化）序言与声明点同步都用入口原值，而非程序求值前
    /// define-if-absent 序列新建的 undefined 槽，现存值（NaN 等）不被抹；函数体内
    /// 内置名仍是局部 var 遮蔽（新建槽，不命中只读内置拦截）；其余名新建 var 槽。
    pub(crate) fn predeclare_var_name(&self, name: &str, ctx: &mut CompileCtx) {
        if ctx.is_global_scope && CompileCtx::is_known_builtin(name) {
            let _ = ctx.lookup_or_builtin(name);
        } else {
            let reg = ctx.alloc_reg();
            let _ = ctx.declare_initialized(name, reg, VariableDeclarationKind::Var);
        }
    }

    /// 递归预声明 var 解构 pattern 内的全部绑定名（数组/对象/默认值/rest 叶名），
    /// 使解构声明的叶名进入函数/全局 var 预声明集合，入口实例化得以到达它们。
    ///
    /// # 边界与前提
    /// - 叶名走 `predeclare_var_name` 漏斗，保留顶层内置名镜像槽特判，与单绑定
    ///   名行为一致；同 scope 既有 var 同名时经 `declare_initialized` 幂等复用槽。
    fn predeclare_var_pattern(&self, pattern: &BindingPattern, ctx: &mut CompileCtx) {
        match pattern {
            BindingPattern::BindingIdentifier(bi) => {
                self.predeclare_var_name(bi.name.as_str(), ctx);
            }
            BindingPattern::ArrayPattern(ap) => {
                for e in ap.elements.iter().flatten() {
                    self.predeclare_var_pattern(e, ctx);
                }
                if let Some(rest) = &ap.rest {
                    self.predeclare_var_pattern(&rest.argument, ctx);
                }
            }
            BindingPattern::ObjectPattern(op) => {
                for prop in &op.properties {
                    self.predeclare_var_pattern(&prop.value, ctx);
                }
                if let Some(rest) = &op.rest {
                    self.predeclare_var_pattern(&rest.argument, ctx);
                }
            }
            BindingPattern::AssignmentPattern(ap) => {
                self.predeclare_var_pattern(&ap.left, ctx);
            }
        }
    }

    /// 预声明语句列表中的全部 `var` 绑定，使先发的提升函数声明能解析它们。
    /// 顶层 `var` 名在编译闭包捕获它的函数体时必须可见。
    pub(crate) fn predeclare_var_declarations(&self, statements: &[Statement], ctx: &mut CompileCtx) {
        for statement in statements {
            match statement {
                Statement::VariableDeclaration(decl) => {
                    if !matches!(decl.kind, VariableDeclarationKind::Var) {
                        continue;
                    }
                    for d in &decl.declarations {
                        self.predeclare_var_pattern(&d.id, ctx);
                    }
                }
                Statement::BlockStatement(bs) => self.predeclare_var_declarations(&bs.body, ctx),
                Statement::IfStatement(is) => {
                    self.predeclare_var_declarations(std::slice::from_ref(&is.consequent), ctx);
                    if let Some(alt) = &is.alternate {
                        self.predeclare_var_declarations(std::slice::from_ref(alt), ctx);
                    }
                }
                Statement::WhileStatement(wh) => {
                    self.predeclare_var_declarations(std::slice::from_ref(&wh.body), ctx);
                }
                Statement::DoWhileStatement(dw) => {
                    self.predeclare_var_declarations(std::slice::from_ref(&dw.body), ctx);
                }
                Statement::ForStatement(fs) => {
                    if let Some(oxide_parser::ForStatementInit::VariableDeclaration(decl)) = &fs.init {
                        if matches!(decl.kind, VariableDeclarationKind::Var) {
                            for d in &decl.declarations {
                                self.predeclare_var_pattern(&d.id, ctx);
                            }
                        }
                    }
                    self.predeclare_var_declarations(std::slice::from_ref(&fs.body), ctx);
                }
                Statement::ForInStatement(fi) => {
                    // var 头名提升到函数/全局作用域（与 For 臂同规则），先于提升
                    // 函数声明发射预声明，使函数体按既有 var 绑定解析头名；
                    // let/const 头是迭代级绑定，不入提升面。
                    if let oxide_parser::ForStatementLeft::VariableDeclaration(decl) = &fi.left {
                        if matches!(decl.kind, VariableDeclarationKind::Var) {
                            for d in &decl.declarations {
                                self.predeclare_var_pattern(&d.id, ctx);
                            }
                        }
                    }
                    self.predeclare_var_declarations(std::slice::from_ref(&fi.body), ctx);
                }
                Statement::ForOfStatement(fo) => {
                    if let oxide_parser::ForStatementLeft::VariableDeclaration(decl) = &fo.left {
                        if matches!(decl.kind, VariableDeclarationKind::Var) {
                            for d in &decl.declarations {
                                self.predeclare_var_pattern(&d.id, ctx);
                            }
                        }
                    }
                    self.predeclare_var_declarations(std::slice::from_ref(&fo.body), ctx);
                }
                Statement::SwitchStatement(sw) => {
                    for case in &sw.cases {
                        self.predeclare_var_declarations(&case.consequent, ctx);
                    }
                }
                Statement::TryStatement(ts) => {
                    self.predeclare_var_declarations(&ts.block.body, ctx);
                    if let Some(handler) = &ts.handler {
                        self.predeclare_var_declarations(&handler.body.body, ctx);
                    }
                    if let Some(finalizer) = &ts.finalizer {
                        self.predeclare_var_declarations(&finalizer.body, ctx);
                    }
                }
                Statement::LabeledStatement(ls) => {
                    self.predeclare_var_declarations(std::slice::from_ref(&ls.body), ctx);
                }
                Statement::WithStatement(ws) => {
                    self.predeclare_var_declarations(std::slice::from_ref(&ws.body), ctx);
                }
                Statement::ExportNamedDeclaration(exp) => {
                    if let Some(Declaration::VariableDeclaration(decl)) = &exp.declaration {
                        if !matches!(decl.kind, VariableDeclarationKind::Var) {
                            continue;
                        }
                        for d in &decl.declarations {
                            self.predeclare_var_pattern(&d.id, ctx);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// 预声明当前块直接子树中的函数声明（ES2015 块级绑定，kind=Let 落当前块），
    /// 使块内声明点之前的引用在编译期可见。递归进入嵌套块时压/弹作用域，
    /// 与 emit 阶段嵌套块 push_scope 的时机对齐。
    ///
    /// # 边界与前提
    /// - 只处理块内函数声明；switch case 的 CaseBlock 环境由 `emit_switch_statement`
    ///   自行建立并预声明，不在此递归；export 声明不可能出现在块内。
    /// - `if_arm` 标记当前递归是否位于 `if` 支臂隐式块内。Annex B 下该隐式块的
    ///   函数声明名已有外层 var 绑定承载（非 eval 脚本顶层、或 sloppy eval 顶层；
    ///   未被形参/词法同名抑制，且非全局只读三常量）时不建当前块绑定，声明点
    ///   物化进该 var 槽（建当前块 Let 会遮蔽同名 var）；名无外层 var 绑定
    ///   （形参/词法抑制、strict eval 顶层或全局只读三常量）时保留块级绑定承载
    ///   支臂闭包，避免声明点覆写外层绑定。门控只作用于 `if` 支臂下的叶子，
    ///   块直接子不受影响。
    /// - 支臂为容器（循环/`try`/`with`/标签/显式块）时按各自作用域规则继续下钻，
    ///   使嵌套 `if` 支臂的函数声明同样到达门控。
    /// - `carried_lex` 栈（`ctx.decl.block_fn_carried_lex`）携带树根到当前列表外侧
    ///   各层列表的直接词法声明名并集：词法预声明排在函数预声明之后，当前列表
    ///   的词法名不在作用域栈上，须随递归压栈下传（嵌套 if 与容器下钻时并入
    ///   当前列表词法名）。
    /// - 与 lexical 预声明的顺序：本函数在前，`{ let g; function g(){} }` 时
    ///   lexical 的 `declare_predeclared` 命中已存在的函数绑定自然报重复声明错，
    ///   避免函数预声明被 lexical 占位静默覆盖而破坏 let 的 TDZ。
    /// - var 与函数同名（`{ var g; function g(){} }`）：var 落函数作用域、
    ///   函数落当前块，不同 scope 互不冲突。
    /// - 须在 `block_fn_suppressed` 已构建之后调用（函数体/程序声明实例化阶段
    ///   先于任何块 emit）。
    pub(crate) fn predeclare_block_function_declarations(
        &self, statements: &[Statement], ctx: &mut CompileCtx, if_arm: bool,
    ) {
        // 当前列表直接词法名入携带集：词法声明在列表内提升，列表内全部位置
        // （含 if 支臂）同见整份列表词法名。携带集按递归层级压/弹。
        let mut carried: HashSet<String> = ctx.decl.block_fn_carried_lex.last().cloned().unwrap_or_default();
        for statement in statements {
            match statement {
                Statement::VariableDeclaration(vd) => {
                    if !matches!(vd.kind, VariableDeclarationKind::Var) {
                        for d in &vd.declarations {
                            collect_binding_pattern_names(&d.id, &mut carried);
                        }
                    }
                }
                Statement::ClassDeclaration(cd) => {
                    if let Some(id) = &cd.id {
                        carried.insert(id.name.to_string());
                    }
                }
                Statement::ExportNamedDeclaration(exp) => {
                    if let Some(Declaration::VariableDeclaration(vd)) = &exp.declaration {
                        if !matches!(vd.kind, VariableDeclarationKind::Var) {
                            for d in &vd.declarations {
                                collect_binding_pattern_names(&d.id, &mut carried);
                            }
                        }
                    }
                }
                Statement::ExportDefaultDeclaration(exp) => {
                    if let ExportDefaultDeclarationKind::ClassDeclaration(cd) = &exp.declaration {
                        if let Some(id) = &cd.id {
                            carried.insert(id.name.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        ctx.decl.block_fn_carried_lex.push(carried.clone());
        for statement in statements {
            match statement {
                Statement::FunctionDeclaration(f) => {
                    let Some(identifier) = &f.id else {
                        continue;
                    };
                    let name = identifier.name.as_str();
                    if if_arm {
                        if Self::if_arm_has_outer_var_carrier(ctx, name) || ctx.is_eval_early_error_suppressed(name) {
                            continue;
                        }
                        // 位置词法压掉（sloppy Annex B）：祖先作用域链或携带列表
                        // 存在同名 lexical 绑定时，var 承载被早期错误压掉，块级绑定
                        // 也不建——登记节点地址，声明点据此走 var_only 物化丢弃闭包
                        // （与发射侧配对）。strict 帧无 Annex B 改写，if 支臂函数
                        // 是块作用域绑定，不受词法压掉。
                        let carried_hit = ctx.decl.block_fn_carried_lex.last().is_some_and(|c| c.contains(name));
                        if !ctx.is_strict
                            && (carried_hit
                                || ctx.has_lexical_binding_in_scopes(name)
                                || ctx.param_names.contains(name))
                        {
                            ctx.decl
                                .if_arm_lex_suppressed_nodes
                                .insert(&**f as *const _ as *const () as usize);
                            continue;
                        }
                    }
                    let reg = ctx.alloc_reg();
                    let _ = ctx.declare_initialized(name, reg, VariableDeclarationKind::Let);
                    // 块函数绑定 cell：捕获名（被嵌套闭包或 eval 引用）为块绑定追加
                    // 专属 cell，嵌套帧经 upvalue 捕获块绑定、帧内读取见 cell 现值；
                    // 外层 var 承载与全局对象属性保留入口函数值（node 双绑定模型：
                    // 块内修改只动块绑定）。未捕获名不建 cell，维持槽位路径。
                    self.predeclare_block_shadow_cell(name, ctx);
                }
                Statement::BlockStatement(bs) => {
                    ctx.push_scope();
                    self.predeclare_block_function_declarations(&bs.body, ctx, if_arm);
                    ctx.pop_scope();
                }
                Statement::IfStatement(is) => {
                    self.predeclare_block_function_declarations(std::slice::from_ref(&is.consequent), ctx, true);
                    if let Some(alt) = &is.alternate {
                        self.predeclare_block_function_declarations(std::slice::from_ref(alt), ctx, true);
                    }
                }
                Statement::WhileStatement(wh) => {
                    self.predeclare_block_function_declarations(std::slice::from_ref(&wh.body), ctx, if_arm);
                }
                Statement::DoWhileStatement(dw) => {
                    self.predeclare_block_function_declarations(std::slice::from_ref(&dw.body), ctx, if_arm);
                }
                Statement::ForStatement(fs) => {
                    // 循环推独立作用域（头声明所在），函数声明落该作用域与 emit 对齐。
                    ctx.push_scope();
                    self.predeclare_block_function_declarations(std::slice::from_ref(&fs.body), ctx, if_arm);
                    ctx.pop_scope();
                }
                Statement::ForInStatement(fi) => {
                    ctx.push_scope();
                    self.predeclare_block_function_declarations(std::slice::from_ref(&fi.body), ctx, if_arm);
                    ctx.pop_scope();
                }
                Statement::ForOfStatement(fo) => {
                    ctx.push_scope();
                    self.predeclare_block_function_declarations(std::slice::from_ref(&fo.body), ctx, if_arm);
                    ctx.pop_scope();
                }
                Statement::TryStatement(ts) => {
                    ctx.push_scope();
                    self.predeclare_block_function_declarations(&ts.block.body, ctx, if_arm);
                    ctx.pop_scope();
                    if let Some(handler) = &ts.handler {
                        ctx.push_scope();
                        self.predeclare_block_function_declarations(&handler.body.body, ctx, if_arm);
                        ctx.pop_scope();
                    }
                    if let Some(finalizer) = &ts.finalizer {
                        ctx.push_scope();
                        self.predeclare_block_function_declarations(&finalizer.body, ctx, if_arm);
                        ctx.pop_scope();
                    }
                }
                Statement::LabeledStatement(ls) => {
                    self.predeclare_block_function_declarations(std::slice::from_ref(&ls.body), ctx, if_arm);
                }
                Statement::WithStatement(ws) => {
                    self.predeclare_block_function_declarations(std::slice::from_ref(&ws.body), ctx, if_arm);
                }
                _ => {}
            }
        }
        ctx.decl.block_fn_carried_lex.pop();
    }

    /// `if` 支臂裸函数声明的名是否已有外层 var/函数绑定承载：sloppy eval 顶层查
    /// 扁平抑制集（Annex B.3.3.3 口径，树内任一词法声明/形参同名即无承载）；
    /// 非 eval 查位置口径——形参集与「至少一个未压掉位置」集（与承载创建侧同源），
    /// 唯一例外是脚本顶层的只读三常量（全局属性不可配置，声明实例化刻意不建外层
    /// 绑定），其名须退回块级绑定。strict eval 不建外层承载（其块函数绑定 eval
    /// 自身词法环境），与 eval 非顶层同判。
    fn if_arm_has_outer_var_carrier(ctx: &CompileCtx, name: &str) -> bool {
        if ctx.is_eval_script {
            return !ctx.is_strict
                && !ctx.decl.block_fn_suppressed.contains(name)
                && !(ctx.is_global_scope && CompileCtx::is_non_writable_global_builtin(name));
        }
        !ctx.param_names.contains(name)
            && ctx.decl.unsuppressed_block_fn_positions.contains(name)
            && !(ctx.is_global_scope && CompileCtx::is_non_writable_global_builtin(name))
    }

    /// 预声明当前作用域直接子语句中的 `let`/`const`/`class` 绑定（未初始化，
    /// 建立 TDZ 占位）。使声明点之前的读取在编译期可分辨为 TDZ 而非隐式全局，
    /// 声明点复用预登记槽位。
    ///
    /// class 声明绑定外层形态是可变的（`let` 类），`C = null` 合法；类定义期
    /// 类体（方法/构造器/访问器）对类名的引用由类自身注入的独立不可变绑定承载，
    /// 不依赖此预声明标志。
    ///
    /// # 边界与前提
    /// - 只扫描直接子语句；不递归块/if/for/while/switch case/try 区（嵌套块与
    ///   switch CaseBlock 各自预声明；单语句 body 不接受 lexical 声明——lexical
    ///   属 Declaration、非 Statement 子产生式，parser 按语法错误直接拒绝，这些
    ///   形状不会进入 emit）。
    /// - 跳过 for 头声明（循环作用域由 for 分支内联 declare）。
    pub(crate) fn predeclare_lexical_declarations(
        &self, statements: &[Statement], ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        for statement in statements {
            match statement {
                Statement::VariableDeclaration(decl) => {
                    if matches!(decl.kind, VariableDeclarationKind::Var) {
                        continue;
                    }
                    let is_const = matches!(decl.kind, VariableDeclarationKind::Const);
                    for d in &decl.declarations {
                        self.predeclare_lexical_pattern(&d.id, is_const, ctx)?;
                    }
                }
                Statement::ClassDeclaration(cd) => {
                    if let Some(id) = &cd.id {
                        let reg = ctx.alloc_reg();
                        let _ = ctx.declare_predeclared(id.name.as_str(), reg, VariableDeclarationKind::Let);
                        // class 与 let/const 同为词法绑定：块级遮蔽时同样追加绑定级 cell。
                        self.predeclare_block_shadow_cell(id.name.as_str(), ctx);
                    }
                }
                Statement::ExportNamedDeclaration(exp) => {
                    if let Some(decl) = &exp.declaration {
                        match decl {
                            Declaration::VariableDeclaration(vd) => {
                                if matches!(vd.kind, VariableDeclarationKind::Var) {
                                    continue;
                                }
                                let is_const = matches!(vd.kind, VariableDeclarationKind::Const);
                                for d in &vd.declarations {
                                    self.predeclare_lexical_pattern(&d.id, is_const, ctx)?;
                                }
                            }
                            Declaration::ClassDeclaration(cd) => {
                                if let Some(id) = &cd.id {
                                    let reg = ctx.alloc_reg();
                                    let _ =
                                        ctx.declare_predeclared(id.name.as_str(), reg, VariableDeclarationKind::Let);
                                    self.predeclare_block_shadow_cell(id.name.as_str(), ctx);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Statement::ExportDefaultDeclaration(exp) => {
                    // default 函数声明（具名与匿名）由函数预声明臂按提升 var 承载，
                    // 此处只为具名 default 类建 lexical Let TDZ 占位。
                    if let ExportDefaultDeclarationKind::ClassDeclaration(cd) = &exp.declaration {
                        if let Some(id) = &cd.id {
                            let reg = ctx.alloc_reg();
                            let _ = ctx.declare_predeclared(id.name.as_str(), reg, VariableDeclarationKind::Let);
                            self.predeclare_block_shadow_cell(id.name.as_str(), ctx);
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// 块级遮蔽绑定的 cell 追加：名字在捕获集且最内层为块作用域时，追加新
    /// cell 索引并写回绑定、登记每迭代 TDZ 占位、发未初始化 MAKE_CELL。
    /// let/const/class 预声明共用：声明点与闭包捕获据绑定字段走新索引，不原位
    /// 覆写函数级同名绑定的名字排序索引；函数作用域调用点（函数体/顶层直接
    /// 子级）名字排序索引归该绑定所有，不追加。
    fn predeclare_block_shadow_cell(&self, name: &str, ctx: &mut CompileCtx) {
        if ctx.bindings.captured_bindings.contains_key(name)
            && ctx
                .scopes
                .symbols
                .scopes
                .last()
                .is_some_and(|s| s.kind == ScopeKind::BlockScope)
        {
            let idx = ctx.alloc_cell_idx();
            ctx.set_binding_cell_idx(name, idx);
            // 登记每迭代 TDZ 占位：循环体内块重执行时该 MAKE_CELL 每迭代
            // 新建未初始化 cell，声明点据此改发原位 MAKE_CELL（闭包捕获
            // 占位 cell 后跟随初始化），替换式 fresh 会孤儿化声明前创建的
            // 闭包（提升函数声明）致 TDZ 误报。
            ctx.bindings.per_iter_predeclared_cells.insert(idx);
            let undef_reg = self.emit_undefined(ctx);
            ctx.inst(Inst::new(
                OpCode::MAKE_CELL,
                Operand::Reg(undef_reg),
                Operand::Imm(idx as u16 | 0x0100),
                Operand::None,
            ));
        }
    }

    /// 递归预声明绑定 pattern 内的全部标识符（含数组/对象/默认值解构）。
    fn predeclare_lexical_pattern(
        &self, pattern: &BindingPattern, is_const: bool, ctx: &mut CompileCtx,
    ) -> Result<(), CompileError> {
        match pattern {
            BindingPattern::BindingIdentifier(bi) => {
                let reg = ctx.alloc_reg();
                let _ = ctx.declare_predeclared(
                    bi.name.as_str(),
                    reg,
                    if is_const {
                        VariableDeclarationKind::Const
                    } else {
                        VariableDeclarationKind::Let
                    },
                );
                // 顶层词法双写镜像：宿主脚本（主脚本 + 宿主 evalScript）顶层 let/const
                // 落全局词法环境，预声明期先写 undefined 占位并登记未初始化（无初始化器
                // 声明的声明点补普通镜像写完成初始化；带初始化器声明由声明点写真实值
                // 覆盖并初始化）。严格隐式全局写按未初始化标记区分时间死区绑定。
                // eval 脚本顶层词法落自身声明环境，不写镜像；块级词法（scope >0）
                // 不属全局词法环境，不写镜像。
                if ctx.is_global_scope && !ctx.is_eval_script && ctx.is_global_lexical_binding(bi.name.as_str()) {
                    let key_idx = ctx.add_constant(Constant::String(bi.name.to_string()));
                    let undef_reg = self.emit_undefined(ctx);
                    ctx.inst(Inst::store_global_lex_uninit(Operand::Reg(undef_reg), key_idx));
                }
                // 块级遮蔽绑定：名字在捕获集且最内层为块作用域时，追加新 cell
                // 索引并发未初始化 MAKE_CELL（TDZ 占位）。
                self.predeclare_block_shadow_cell(bi.name.as_str(), ctx);
            }
            BindingPattern::ArrayPattern(ap) => {
                for e in ap.elements.iter().flatten() {
                    self.predeclare_lexical_pattern(e, is_const, ctx)?;
                }
                if let Some(rest) = &ap.rest {
                    self.predeclare_lexical_pattern(&rest.argument, is_const, ctx)?;
                }
            }
            BindingPattern::ObjectPattern(op) => {
                for prop in &op.properties {
                    self.predeclare_lexical_pattern(&prop.value, is_const, ctx)?;
                }
                if let Some(rest) = &op.rest {
                    self.predeclare_lexical_pattern(&rest.argument, is_const, ctx)?;
                }
            }
            BindingPattern::AssignmentPattern(ap) => {
                self.predeclare_lexical_pattern(&ap.left, is_const, ctx)?;
            }
        }
        Ok(())
    }
}
