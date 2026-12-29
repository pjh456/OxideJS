//! 函数体编译域：`FunctionBodyContext` / `ParamSpec` / `FunctionFlags` /
//! `ClassElementHooks` 类型与函数体编译链（参数 prologue、参数默认值与闭包
//! 捕获分析、双 sub-pass 语句发射）。
//!
//! 上下文与参数规格两类型经 lib.rs 重导出供各语法域构造实参；标志与钩子结构体
//! 供 crate 内各语法域整体传参；编译链为 `Emitter` 方法，捕获分析经自由函数
//! 调用 capture 族，与所在文件无关。

use std::collections::{BTreeMap, HashSet};

use oxide_bytecode::module::{Constant, UpvalueCapture};
use oxide_bytecode::opcode::OpCode;
use oxide_ir::inst::Inst;
use oxide_ir::operand::{LabelId, Operand};
use oxide_ir::IRFunction;
use oxide_parser::{Expression, Statement, VariableDeclarationKind};

use crate::capture::{
    collect_binding_pattern_names, collect_captures_and_upvalues, collect_eval_prescan, collect_fn_scope_names,
    merge_injected_capture_names, own_layer_from_envs, CaptureEnv, FnScopeNames,
};
use crate::compile_ctx::{collect_unsuppressed_block_fn_positions, CompileCtx, FieldBuffer, WithSrc};
use crate::shared::env_record::{BindingDecl, EnvKind};
use crate::symbol_table::{Binding, ScopeKind};
use crate::Emitter;
use oxide_diag::CompileError;

/// 函数体编译上下文：决定 `this`/`super` 绑定与参数前导（prologue）形态。
#[derive(Clone, Copy)]
pub enum FunctionBodyContext {
    /// 普通函数：自身 `this`、独立作用域。
    Ordinary,
    /// 箭头函数：词法捕获外层 `this`，不生成参数前导。
    Arrow,
    /// 类元素方法：按类语义处理 `super` 与 home object。
    ClassElement,
}

/// 参数规格：普通形参为标识符（可带默认值 initializer），解构形参用合成名 + 原始 pattern，
/// rest 形参为数组（无默认值，只能是最末形参）。rest 标识符形态 pattern 为 None（直接绑定
/// rest 数组），解构形态携带 pattern（create_rest_array 后再解构）。
pub enum ParamSpec<'a> {
    Identifier {
        name: String,
        initializer: Option<&'a Expression<'a>>,
    },
    Pattern {
        synthetic_name: String,
        pattern: &'a oxide_parser::BindingPattern<'a>,
        initializer: Option<&'a Expression<'a>>,
    },
    Rest {
        name: String,
        pattern: Option<&'a oxide_parser::BindingPattern<'a>>,
    },
}

impl ParamSpec<'_> {
    pub(crate) fn register_name(&self) -> &str {
        match self {
            Self::Identifier { name, .. } => name,
            Self::Pattern { synthetic_name, .. } => synthetic_name,
            Self::Rest { name, .. } => name,
        }
    }
}

/// 解析直接 eval 的字符串源码，收集其 var/函数声明名。eval 字符串对 AST 分析
/// 不透明，仅字符串字面量实参能静态解析；解析失败静默跳过（运行期才知内容）。
/// 收集口径是 eval 自身 var 环境：var 声明（递归进块）+ 顶层函数声明 + 块级函数
/// 泄漏名（sloppy 语义都落 eval var 环境）。
fn collect_eval_source_decl_names(src: &str, out: &mut HashSet<String>) {
    let alloc = oxide_parser::Allocator::default();
    let Ok(program) = oxide_parser::parse(&alloc, src) else {
        return;
    };
    let names = collect_fn_scope_names(&[], &program.body, EnvKind::Function);
    out.extend(names.var_binding_names.iter().cloned());
    out.extend(names.top_level_function_names.iter().cloned());
    out.extend(names.block_function_names.iter().cloned());
}

/// 递归遍历表达式收集直接 eval 字符串字面量的声明名。裸 `eval(...)` 调用点取首个
/// 实参，为字符串字面量时解析收集；其余子表达式继续下钻。嵌套函数/箭头表达式的
/// 形参默认值与体一并扫描（其内 eval 同样落本帧参数/体环境）。
fn collect_expr_eval_decl_names(expr: &Expression, out: &mut HashSet<String>) {
    match expr {
        Expression::CallExpression(ce) => {
            if matches!(&ce.callee, Expression::Identifier(id) if id.name.as_str() == "eval") {
                if let Some(Expression::StringLiteral(s)) = ce.arguments.first().and_then(|a| a.as_expression()) {
                    collect_eval_source_decl_names(&s.value, out);
                }
            }
            collect_expr_eval_decl_names(&ce.callee, out);
            for a in &ce.arguments {
                if let Some(e) = a.as_expression() {
                    collect_expr_eval_decl_names(e, out);
                }
            }
        }
        Expression::NewExpression(ne) => {
            collect_expr_eval_decl_names(&ne.callee, out);
            for a in &ne.arguments {
                if let Some(e) = a.as_expression() {
                    collect_expr_eval_decl_names(e, out);
                }
            }
        }
        Expression::SequenceExpression(se) => {
            for e in &se.expressions {
                collect_expr_eval_decl_names(e, out);
            }
        }
        Expression::ParenthesizedExpression(p) => collect_expr_eval_decl_names(&p.expression, out),
        Expression::BinaryExpression(be) => {
            collect_expr_eval_decl_names(&be.left, out);
            collect_expr_eval_decl_names(&be.right, out);
        }
        Expression::LogicalExpression(le) => {
            collect_expr_eval_decl_names(&le.left, out);
            collect_expr_eval_decl_names(&le.right, out);
        }
        Expression::ConditionalExpression(ce) => {
            collect_expr_eval_decl_names(&ce.test, out);
            collect_expr_eval_decl_names(&ce.consequent, out);
            collect_expr_eval_decl_names(&ce.alternate, out);
        }
        Expression::AssignmentExpression(ae) => collect_expr_eval_decl_names(&ae.right, out),
        Expression::UpdateExpression(ue) => collect_simple_target_eval_decl_names(&ue.argument, out),
        Expression::UnaryExpression(ue) => collect_expr_eval_decl_names(&ue.argument, out),
        Expression::ArrayExpression(ae) => {
            for e in &ae.elements {
                if let Some(e) = e.as_expression() {
                    collect_expr_eval_decl_names(e, out);
                }
            }
        }
        Expression::StaticMemberExpression(m) => collect_expr_eval_decl_names(&m.object, out),
        Expression::ComputedMemberExpression(m) => {
            collect_expr_eval_decl_names(&m.object, out);
            collect_expr_eval_decl_names(&m.expression, out);
        }
        Expression::TemplateLiteral(tl) => {
            for e in &tl.expressions {
                collect_expr_eval_decl_names(e, out);
            }
        }
        Expression::TaggedTemplateExpression(tt) => {
            collect_expr_eval_decl_names(&tt.tag, out);
            for e in &tt.quasi.expressions {
                collect_expr_eval_decl_names(e, out);
            }
        }
        Expression::ObjectExpression(o) => {
            for prop in &o.properties {
                match prop {
                    oxide_parser::ObjectPropertyKind::ObjectProperty(p) => {
                        if p.computed {
                            collect_expr_eval_decl_names(p.key.to_expression(), out);
                        }
                        collect_expr_eval_decl_names(&p.value, out);
                    }
                    oxide_parser::ObjectPropertyKind::SpreadProperty(s) => {
                        collect_expr_eval_decl_names(&s.argument, out)
                    }
                }
            }
        }
        Expression::FunctionExpression(fe) => {
            collect_params_eval_decl_names(&fe.params, out);
            if let Some(body) = &fe.body {
                collect_stmts_eval_decl_names(&body.statements, out);
            }
        }
        Expression::ArrowFunctionExpression(ae) => {
            collect_params_eval_decl_names(&ae.params, out);
            collect_stmts_eval_decl_names(&ae.body.statements, out);
        }
        Expression::ClassExpression(class) => {
            for element in &class.body.body {
                match element {
                    oxide_parser::ClassElement::MethodDefinition(m) => {
                        collect_params_eval_decl_names(&m.value.params, out);
                        if let Some(body) = &m.value.body {
                            collect_stmts_eval_decl_names(&body.statements, out);
                        }
                    }
                    oxide_parser::ClassElement::PropertyDefinition(p) => {
                        if let Some(e) = p.key.as_expression() {
                            collect_expr_eval_decl_names(e, out);
                        }
                        if let Some(v) = &p.value {
                            collect_expr_eval_decl_names(v, out);
                        }
                    }
                    oxide_parser::ClassElement::StaticBlock(b) => collect_stmts_eval_decl_names(&b.body, out),
                    _ => {}
                }
            }
        }
        Expression::ChainExpression(c) => collect_chain_elem_eval_decl_names(&c.expression, out),
        _ => {}
    }
}

fn collect_simple_target_eval_decl_names(target: &oxide_parser::SimpleAssignmentTarget, out: &mut HashSet<String>) {
    match target {
        oxide_parser::SimpleAssignmentTarget::AssignmentTargetIdentifier(_) => {}
        oxide_parser::SimpleAssignmentTarget::StaticMemberExpression(m) => collect_expr_eval_decl_names(&m.object, out),
        oxide_parser::SimpleAssignmentTarget::ComputedMemberExpression(m) => {
            collect_expr_eval_decl_names(&m.object, out);
            collect_expr_eval_decl_names(&m.expression, out);
        }
        oxide_parser::SimpleAssignmentTarget::PrivateFieldExpression(m) => collect_expr_eval_decl_names(&m.object, out),
        oxide_parser::SimpleAssignmentTarget::TSAsExpression(_)
        | oxide_parser::SimpleAssignmentTarget::TSSatisfiesExpression(_)
        | oxide_parser::SimpleAssignmentTarget::TSNonNullExpression(_)
        | oxide_parser::SimpleAssignmentTarget::TSTypeAssertion(_) => {}
    }
}

fn collect_chain_elem_eval_decl_names(element: &oxide_parser::ChainElement, out: &mut HashSet<String>) {
    match element {
        oxide_parser::ChainElement::StaticMemberExpression(m) => collect_expr_eval_decl_names(&m.object, out),
        oxide_parser::ChainElement::ComputedMemberExpression(m) => {
            collect_expr_eval_decl_names(&m.object, out);
            collect_expr_eval_decl_names(&m.expression, out);
        }
        oxide_parser::ChainElement::PrivateFieldExpression(m) => collect_expr_eval_decl_names(&m.object, out),
        oxide_parser::ChainElement::CallExpression(call) => {
            if matches!(&call.callee, Expression::Identifier(id) if id.name.as_str() == "eval") {
                if let Some(Expression::StringLiteral(s)) = call.arguments.first().and_then(|a| a.as_expression()) {
                    collect_eval_source_decl_names(&s.value, out);
                }
            }
            collect_expr_eval_decl_names(&call.callee, out);
            for a in &call.arguments {
                if let Some(e) = a.as_expression() {
                    collect_expr_eval_decl_names(e, out);
                }
            }
        }
        oxide_parser::ChainElement::TSNonNullExpression(_) => {}
    }
}

fn collect_stmts_eval_decl_names(stmts: &[Statement], out: &mut HashSet<String>) {
    for stmt in stmts {
        match stmt {
            Statement::ExpressionStatement(es) => collect_expr_eval_decl_names(&es.expression, out),
            Statement::VariableDeclaration(vd) => {
                for d in &vd.declarations {
                    if let Some(init) = &d.init {
                        collect_expr_eval_decl_names(init, out);
                    }
                }
            }
            Statement::FunctionDeclaration(fd) => {
                collect_params_eval_decl_names(&fd.params, out);
                if let Some(body) = &fd.body {
                    collect_stmts_eval_decl_names(&body.statements, out);
                }
            }
            Statement::ReturnStatement(rs) => {
                if let Some(a) = &rs.argument {
                    collect_expr_eval_decl_names(a, out);
                }
            }
            _ => {}
        }
    }
}

fn collect_params_eval_decl_names(params: &oxide_parser::FormalParameters, out: &mut HashSet<String>) {
    for p in &params.items {
        if let Some(init) = &p.initializer {
            collect_expr_eval_decl_names(init, out);
        }
    }
}

/// 收集函数全部形参默认值（含解构内嵌默认值与计算键）中直接 eval 字符串字面量的
/// 声明名并集。这些名注入函数 var 环境：与形参环境同名在实例化期抛 SyntaxError，
/// 否则预注册为 var 绑定，被嵌套闭包捕获时建 cell。
fn collect_param_eval_injected_names(param_specs: &[ParamSpec]) -> HashSet<String> {
    let mut out = HashSet::new();
    for spec in param_specs {
        match spec {
            ParamSpec::Identifier { initializer, .. } => {
                if let Some(init) = initializer {
                    collect_expr_eval_decl_names(init, &mut out);
                }
            }
            ParamSpec::Pattern { pattern, initializer, .. } => {
                if let Some(init) = initializer {
                    collect_expr_eval_decl_names(init, &mut out);
                }
                collect_pattern_eval_decl_names(pattern, &mut out);
            }
            ParamSpec::Rest { pattern, .. } => {
                if let Some(pattern) = pattern {
                    collect_pattern_eval_decl_names(pattern, &mut out);
                }
            }
        }
    }
    out
}

/// 解构形参内嵌的运行时求值表达式：计算键、内嵌默认值右侧。模式声明名不进 eval
/// 声明收集（它们本就是形参绑定）。
fn collect_pattern_eval_decl_names(pattern: &oxide_parser::BindingPattern, out: &mut HashSet<String>) {
    match pattern {
        oxide_parser::BindingPattern::BindingIdentifier(_) => {}
        oxide_parser::BindingPattern::ArrayPattern(ap) => {
            for p in ap.elements.iter().flatten() {
                collect_pattern_eval_decl_names(p, out);
            }
            if let Some(rest) = &ap.rest {
                collect_pattern_eval_decl_names(&rest.argument, out);
            }
        }
        oxide_parser::BindingPattern::ObjectPattern(op) => {
            for prop in &op.properties {
                if prop.computed {
                    collect_expr_eval_decl_names(prop.key.to_expression(), out);
                }
                collect_pattern_eval_decl_names(&prop.value, out);
            }
            if let Some(rest) = &op.rest {
                collect_pattern_eval_decl_names(&rest.argument, out);
            }
        }
        oxide_parser::BindingPattern::AssignmentPattern(ap) => {
            collect_expr_eval_decl_names(&ap.right, out);
            collect_pattern_eval_decl_names(&ap.left, out);
        }
    }
}

/// 函数体编译标志：函数体种类与严格性，随函数体编译核心入口整体传入。
#[derive(Clone, Copy)]
pub struct FunctionFlags<'a> {
    /// 表达式体（箭头表达式体）：体返回最后一个表达式的值，否则返回 undefined。
    pub is_expression_body: bool,
    /// 生成器函数（`function*`）：VM 按生成器协议创建对象并执行。
    pub is_generator: bool,
    /// 异步函数（`async function`）：VM 按异步函数协议执行。
    pub is_async: bool,
    /// 本函数自身的 strict 指令（类元素恒 strict，不在此传递）。
    pub own_strict: bool,
    /// 函数名（具名函数声明/表达式传名，箭头与匿名传 `None`），用于函数名不可写绑定登记。
    pub name: Option<&'a str>,
    /// 块级普通函数声明（Annex B.3.3）：函数名绑定为可写 var 绑定，体内容器内
    /// `f = 123` 可覆写块绑定（非块级函数声明的函数名绑定恒不可写）。
    pub is_block_function: bool,
}

/// 类元素钩子：类元素函数（构造器/方法/字段）的额外绑定、字段发射与捕获组，
/// 非类元素函数传 `ClassElementHooks::none()`。
///
/// `E` 为字段发射闭包类型（`FnMut(&Emitter, &mut CompileCtx) -> Result<(), CompileError>`），
/// 非类元素函数用 `NoFieldsHook` 占位（`emit_fields` 恒为 `None`，永不被调用）。
#[derive(Clone, Copy)]
pub struct ClassElementHooks<'a, E> {
    /// 注入函数作用域的额外绑定（类名自绑定等）。
    pub extra_bindings: &'a [(&'a str, u32)],
    /// 字段发射钩子（非类元素函数为 `None`）。
    pub emit_fields: Option<E>,
    /// 字段在 `super()` 之后发射（派生构造器）。
    pub fields_after_super: bool,
    /// 额外捕获表达式（字段值表达式等）。
    pub extra_capture_exprs: &'a [&'a Expression<'a>],
    /// 额外 upvalue 名（`@@field_keys` 等合成捕获）。
    pub extra_upvalue_names: &'a [(String, u8)],
}

/// 无字段发射钩子的占位类型：仅用于 `ClassElementHooks::none()`，`emit_fields`
/// 恒为 `None`，永不被调用。
type NoFieldsHook = Box<dyn FnMut(&Emitter, &mut CompileCtx) -> Result<(), CompileError>>;

impl<'a> ClassElementHooks<'a, NoFieldsHook> {
    /// 非类元素函数的空钩子。
    pub(crate) fn none() -> Self {
        Self {
            extra_bindings: &[],
            emit_fields: None,
            fields_after_super: false,
            extra_capture_exprs: &[],
            extra_upvalue_names: &[],
        }
    }
}

impl Emitter {
    /// 遍历解构 pattern 收集内嵌默认值表达式（AssignmentPattern.right）与
    /// 计算键表达式（`{[k]: a}` 的键，运行时求值）——二者都会在参数绑定期被
    /// 内部闭包引用，须一并纳入捕获分析。
    fn collect_pattern_default_exprs<'a>(
        &self, pattern: &'a oxide_parser::BindingPattern<'a>, out: &mut Vec<&'a oxide_parser::Expression<'a>>,
    ) {
        use oxide_parser::BindingPattern;
        match pattern {
            BindingPattern::AssignmentPattern(ap) => {
                out.push(&ap.right);
                self.collect_pattern_default_exprs(&ap.left, out);
            }
            BindingPattern::ArrayPattern(ap) => {
                for p in ap.elements.iter().flatten() {
                    self.collect_pattern_default_exprs(p, out);
                }
                if let Some(rest) = &ap.rest {
                    self.collect_pattern_default_exprs(&rest.argument, out);
                }
            }
            BindingPattern::ObjectPattern(op) => {
                for prop in &op.properties {
                    if prop.computed {
                        out.push(prop.key.to_expression());
                    }
                    self.collect_pattern_default_exprs(&prop.value, out);
                }
                if let Some(rest) = &op.rest {
                    self.collect_pattern_default_exprs(&rest.argument, out);
                }
            }
            _ => {}
        }
    }

    /// 把 rest 形参的绑定模式追加为 `ParamSpec::Rest`：标识符形态不带 pattern（走原
    /// create_rest_array 直接绑定），解构形态生成合成名并携带 pattern（create_rest_array
    /// 后接 emit_binding_pattern 解构）。
    pub(crate) fn push_rest_param<'a>(
        &self, argument: &'a oxide_parser::BindingPattern<'a>, out: &mut Vec<ParamSpec<'a>>,
    ) -> Result<(), CompileError> {
        match argument {
            oxide_parser::BindingPattern::BindingIdentifier(bi) => {
                out.push(ParamSpec::Rest {
                    name: bi.name.to_string(),
                    pattern: None,
                });
            }
            _ => {
                let idx = out.len();
                out.push(ParamSpec::Rest {
                    name: format!("@@param_{idx}"),
                    pattern: Some(argument),
                });
            }
        }
        Ok(())
    }

    /// 收集函数参数的绑定名（BindingIdentifier 形态）。
    pub(crate) fn extract_function_parts<'a>(
        &self, function: &'a oxide_parser::Function<'a>,
    ) -> Result<(Vec<ParamSpec<'a>>, &'a [Statement<'a>]), CompileError> {
        let mut param_specs = Vec::new();
        for (idx, param) in function.params.items.iter().enumerate() {
            match &param.pattern {
                oxide_parser::BindingPattern::BindingIdentifier(bi) => {
                    param_specs.push(ParamSpec::Identifier {
                        name: bi.name.to_string(),
                        initializer: param.initializer.as_deref(),
                    });
                }
                pattern => {
                    param_specs.push(ParamSpec::Pattern {
                        synthetic_name: format!("@@param_{idx}"),
                        pattern,
                        initializer: param.initializer.as_deref(),
                    });
                }
            }
        }
        if let Some(rest) = &function.params.rest {
            self.push_rest_param(&rest.rest.argument, &mut param_specs)?;
        }
        let body_stmts: &[Statement] = if let Some(body) = &function.body { &body.statements } else { &[] };
        Ok((param_specs, body_stmts))
    }

    /// 编译函数体（函数声明/函数表达式/箭头函数/类元素共用核心入口），单 pass 完成发码。
    ///
    /// `flags` 携带函数体种类与严格性（表达式体、生成器、异步、自身 strict、函数名）；
    /// `hooks` 携带类元素钩子（额外绑定、字段发射、捕获组），非类元素函数传
    /// `ClassElementHooks::none()`。`body_context` 决定 `this`/`super` 绑定与参数
    /// 前导形态：箭头词法继承外层 super，普通函数重置 super 作用域，类元素按类语义。
    ///
    /// 本函数体内任意位置（表达式、成员对象、调用实参、类字段等）引用的内置全局
    /// 标识符，其寄存器槽都先于任何临时寄存器登记。
    ///
    /// vreg 化后临时值不复用（独立 vreg），但 builtin 槽预注册仍保证分配序稳定：
    /// builtin 槽先于临时值池，嵌套函数继承边界不受扰。
    pub(crate) fn compile_function_body<'a, E>(
        &self, param_specs: &[ParamSpec<'a>], body_stmts: &[Statement<'a>], parent_ctx: &CompileCtx,
        body_context: FunctionBodyContext, flags: FunctionFlags<'a>, hooks: ClassElementHooks<'a, E>,
    ) -> Result<IRFunction, CompileError>
    where
        E: FnMut(&Emitter, &mut CompileCtx) -> Result<(), CompileError>,
    {
        let mut ctx = CompileCtx::new();
        ctx.is_generator = flags.is_generator;
        ctx.is_async = flags.is_async;
        // 函数 strict = 自身 directive ‖ 外层严格（规范不可解除）；
        // 类元素方法/构造器恒 strict（ClassBody 是严格模式代码）。
        ctx.is_strict =
            flags.own_strict || matches!(body_context, FunctionBodyContext::ClassElement) || parent_ctx.is_strict;

        // 形参名集（含解构叶子与 rest）：块级函数名同名的 web-compat 守卫查此集。
        let mut param_names = HashSet::new();
        for spec in param_specs {
            param_names.insert(spec.register_name().to_string());
            if let ParamSpec::Pattern { pattern, .. } = spec {
                collect_binding_pattern_names(pattern, &mut param_names);
            }
            if let ParamSpec::Rest { pattern: Some(pattern), .. } = spec {
                collect_binding_pattern_names(pattern, &mut param_names);
            }
        }
        ctx.param_names = param_names;

        // length = 第一个带默认值形参之前的形参数（解构默认与标识符默认同规则）；
        // rest 参数不计入 length（以 0 结尾即止）。
        ctx.function_length = param_specs
            .iter()
            .take_while(|spec| match spec {
                ParamSpec::Identifier { initializer, .. } => initializer.is_none(),
                ParamSpec::Pattern { initializer, .. } => initializer.is_none(),
                ParamSpec::Rest { .. } => false,
            })
            .count() as u32;

        // simple 参数列表：全部形参为无初始值标识符且无 rest（规范
        // simpleParameterList）。arguments 对象 callee 形态（数据属性 vs
        // 受限访问器）按 strict ‖ !simple 分流，length 口径不可代用
        // （f({x}) 的 length 与 n_args 相等但非 simple）。
        ctx.has_simple_params = param_specs
            .iter()
            .all(|spec| matches!(spec, ParamSpec::Identifier { initializer: None, .. }));

        // 继承父内置寄存器映射：子模块寄存器文件中，内置标识符（Math、Object 等）
        // 解析到父预先分配的槽位。
        ctx.scopes.builtin_reg_map = parent_ctx.scopes.builtin_reg_map.clone();
        ctx.scopes.private_name_map = parent_ctx.scopes.private_name_map.clone();
        ctx.scopes.private_element_kinds = parent_ctx.scopes.private_element_kinds.clone();
        ctx.scopes.private_brand_id = parent_ctx.scopes.private_brand_id;
        ctx.scopes.next_private_name_id = parent_ctx.scopes.next_private_name_id;
        // 标签模板 site 序号继承：整棵编译树全局唯一（跨嵌套函数递增），
        // 运行时以 (flat_id, site_no) 缓存模板对象，跨函数不冲突。
        ctx.next_template_site = parent_ctx.next_template_site;
        // 模块规范路径继承：模块内嵌套函数的 `import.meta` 读同一模块元数据。
        ctx.module_path = parent_ctx.module_path.clone();
        // 活读导入映射随函数继承：环回绑定与再导出链绑定（TDZ 活读）继承；普通
        // 可重赋依赖嵌套读保持实例化期快照（顶层读经 module_live_imports 活读）。
        let nested_live = |name: &String| {
            parent_ctx.module_cycle_live_names.contains(name) || parent_ctx.module_reexport_live_names.contains(name)
        };
        ctx.module_live_imports = parent_ctx
            .module_live_imports
            .iter()
            .filter(|(name, _)| nested_live(name))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        ctx.module_live_import_paths = parent_ctx
            .module_live_import_paths
            .iter()
            .filter(|(name, _)| nested_live(name))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        ctx.module_cycle_live_names = parent_ctx
            .module_live_imports
            .keys()
            .filter(|name| parent_ctx.module_cycle_live_names.contains(*name))
            .cloned()
            .collect();
        ctx.module_reexport_live_names = parent_ctx
            .module_live_imports
            .keys()
            .filter(|name| parent_ctx.module_reexport_live_names.contains(*name))
            .cloned()
            .collect();
        ctx.in_function_frame = true;
        // with 环境标识继承：整棵编译树全局唯一（跨嵌套函数递增），闭包捕获
        // 合成名 `@@with_{env_id}` 与子侧按名回查 with 条目据此不跨层撞名。
        ctx.next_with_env_id = parent_ctx.next_with_env_id;

        // 传递 enclosing_this_reg：嵌套箭头函数捕获正确的 `this`。
        ctx.enclosing_this_reg = parent_ctx.enclosing_this_reg;
        // 编码源口径是整棵编译树属性（嵌套函数仍在同一编码源内）。
        ctx.source_encoded = parent_ctx.source_encoded;

        // 箭头函数词法继承 super；类方法体顶层编译也需要类提供的 super 上下文。
        // 对象方法体（Ordinary 上下文）在父带任一 super 上下文时同样继承：对象方法
        // 发射期已置父 ctx 的 in_instance_method，其内嵌套箭头/普通函数经此继承。
        // 非法 super 位置（嵌套普通函数内等）由解析器前置拒绝，emit 侧只收到合法程序。
        if matches!(body_context, FunctionBodyContext::Arrow | FunctionBodyContext::ClassElement)
            || parent_ctx.in_derived_constructor
            || parent_ctx.in_instance_method
            || parent_ctx.in_static_method
        {
            ctx.in_derived_constructor = parent_ctx.in_derived_constructor;
            ctx.in_instance_method = parent_ctx.in_instance_method;
            ctx.in_static_method = parent_ctx.in_static_method;
        } else {
            ctx.in_derived_constructor = false;
            ctx.in_instance_method = false;
            ctx.in_static_method = false;
        }

        // 继承父全局作用域条目：先前声明的函数名在函数体内可见。继承名同步记入
        // 外层名集及其父帧作用域下标：它们与子函数形参同住作用域 0 但语义在 with 环境之外，
        // with 内部判定按父帧下标与父帧 with 深度比较（父帧下标 >= 父帧 with 深度时判为
        // with 内部，否则排除出静态面）。
        let mut inherited_reg_start = 1u32.max(ctx.builtin_reg_floor());
        // 继承绑定落子帧全局作用域：环境记录 ID 取子帧作用域 0 的环境，
        // 声明种类照抄父帧绑定。
        let child_global_env = ctx.scopes.symbols.scopes[0].env;
        for (name, binding) in &parent_ctx.scopes.symbols.scopes[0].bindings {
            ctx.bindings.inherited_outer_names.insert(name.clone(), 0);
            ctx.scopes.symbols.scopes[0].bindings.insert(
                name.clone(),
                Binding {
                    reg: binding.reg,
                    initialized: binding.initialized,
                    is_const: binding.is_const,
                    lexical: binding.lexical,
                    inherited: true,
                    predeclared: false,
                    // 父层 cell 索引在子帧无效：子帧经 upvalue 路径访问父捕获
                    // 绑定，不复制索引（复制会让解析点误发子帧 cell 表读）。
                    cell_idx: None,
                    non_writable: binding.non_writable,
                    env: child_global_env,
                    decl: binding.decl,
                },
            );
            inherited_reg_start = inherited_reg_start.max(binding.reg.saturating_add(1));
        }
        // 继承父帧自有函数作用域绑定（形参、var、let、函数声明、类声明）：函数帧的
        // 自有绑定全部落在 own_scope_floor 指向的作用域，作用域 0 只有祖父层继承拷贝。
        // 复制到本帧作用域 0 并记父帧实际下标，与下方作用域 1+ 记录循环判据统一；
        // 同名去重靠 insert 覆写，父帧自有绑定覆盖同名祖父层拷贝（父帧遮蔽语义）。
        // 寄存器照抄、cell 索引置 None（父帧 cell 表在子帧无效，值经 upvalue 注入
        // 通道取）、初始化标志照抄。脚本帧 own_scope_floor 为 0，与上方循环同目标，跳过。
        if parent_ctx.bindings.own_scope_floor > 0 {
            if let Some(own_scope) = parent_ctx.scopes.symbols.scopes.get(parent_ctx.bindings.own_scope_floor) {
                for (name, binding) in &own_scope.bindings {
                    ctx.bindings
                        .inherited_outer_names
                        .insert(name.clone(), parent_ctx.bindings.own_scope_floor);
                    ctx.scopes.symbols.scopes[0].bindings.insert(
                        name.clone(),
                        Binding {
                            reg: binding.reg,
                            initialized: binding.initialized,
                            is_const: binding.is_const,
                            lexical: binding.lexical,
                            inherited: true,
                            predeclared: false,
                            cell_idx: None,
                            non_writable: binding.non_writable,
                            env: child_global_env,
                            decl: binding.decl,
                        },
                    );
                    inherited_reg_start = inherited_reg_start.max(binding.reg.saturating_add(1));
                }
            }
        }
        // 父帧作用域 1+（活跃块层：裸块/with 体/循环体各压一层，退出即弹出）的绑定
        // 继承进子帧作用域 0：宿主帧块级 let/const 是嵌套帧与直接 eval 帧可见的词法
        // 来源，不进符号表会被当全局解析，跨帧读抛 ReferenceError。复制形态照自有
        // 函数作用域循环：寄存器照抄（父帧激活期经共享寄存器文件取值），cell 索引置
        // None（父帧 cell 表在子帧无效，值经 upvalue 注入通道取），initialized 照抄
        // （未初始化落 TDZ 哨兵）。同名去重靠 insert 覆写：作用域下标升序迭代，内层
        // 块遮蔽外层块与父帧自有函数作用域，最内层遮蔽规则与 collect_visible_bindings
        // 一致；父帧实际下标记入 inherited_outer_names，with 遮蔽判定据此比较。
        for (scope_idx, scope) in parent_ctx.scopes.symbols.scopes.iter().enumerate().skip(1) {
            for (name, binding) in &scope.bindings {
                ctx.bindings.inherited_outer_names.insert(name.clone(), scope_idx);
                ctx.scopes.symbols.scopes[0].bindings.insert(
                    name.clone(),
                    Binding {
                        reg: binding.reg,
                        initialized: binding.initialized,
                        is_const: binding.is_const,
                        lexical: binding.lexical,
                        inherited: true,
                        predeclared: false,
                        cell_idx: None,
                        non_writable: binding.non_writable,
                        env: child_global_env,
                        decl: binding.decl,
                    },
                );
                inherited_reg_start = inherited_reg_start.max(binding.reg.saturating_add(1));
            }
        }
        // 隐式全局登记集合随继承绑定传入：父层未声明名已登记全局作用域，子层解析
        // 命中继承绑定时须同样补全局对象属性写（或严格模式抛错）。读写两侧登记
        // 一并继承——读侧登记的全局槽与写侧同属一个槽，写判定跨嵌套函数一致。
        ctx.bindings.implicit_global_writes = parent_ctx.bindings.implicit_global_writes.clone();
        ctx.bindings.implicit_global_reads = parent_ctx.bindings.implicit_global_reads.clone();
        // 继承父 with 作用域栈的休眠快照：子侧自身 with_stack 保持为空，子函数
        // 体内的动态门看不到 with，行为不翻转。快照为闭包捕获接线留存——闭包捕获
        // with 环境时把快照唤醒为活 with 条目并接 upvalue，不在此处直接种入。
        // 只在闭包编译位置位于 with 体内时才追加快照：父帧 with_stack 为空时
        // 不拷贝，快照保持空，唤醒点据此绝不唤醒（显式不变量）。
        if !parent_ctx.control_flow.with_stack.is_empty() {
            ctx.control_flow.with_env_snapshot = parent_ctx.control_flow.with_stack.clone();
        }
        // 顶层已声明 var 名集随作用域继承：嵌套函数裸读/写顶层 var 直连全局对象
        // （经继承的 scope-0 绑定 + 作用域索引判定，不被局部同名遮蔽误判）。
        ctx.decl.global_tier_names = parent_ctx.decl.global_tier_names.clone();
        // eval 起源随作用域继承：eval 顶层 var/函数名在嵌套函数内同样可删（物化
        // c:true 全局属性），delete 分类判定读此标志。
        ctx.is_eval_origin = parent_ctx.is_eval_origin;
        // eval 环境通道随作用域继承：带环境的 eval 帧内嵌套闭包激活写回守卫
        // （驻留名判定读 is_eval_script_with_env），@@env 经 upvalue 注入
        // 并在帧入口物化（见下方注入点）。环境通道所属 eval 帧的严格性一并
        // 继承：嵌套帧自身指令的严格性不改变环境通道落点。
        if parent_ctx.is_eval_script_with_env {
            ctx.is_eval_script_with_env = true;
            ctx.eval_env_param = parent_ctx.eval_env_param.clone();
            ctx.eval_env_frame_strict = parent_ctx.eval_env_frame_strict;
        }
        // 宿主脚本根标志随作用域继承：嵌套函数帧的继承词法名据此回退镜像路径。
        ctx.global_lexical_root = parent_ctx.global_lexical_root;
        for (name, reg) in hooks.extra_bindings {
            ctx.scopes.symbols.scopes[0].bindings.insert(
                (*name).to_string(),
                Binding {
                    reg: *reg,
                    initialized: true,
                    is_const: true,
                    // 类 this 自绑定非用户词法声明，不置位。
                    lexical: false,
                    inherited: false,
                    predeclared: false,
                    cell_idx: None,
                    non_writable: false,
                    env: child_global_env,
                    decl: BindingDecl::Var,
                },
            );
            inherited_reg_start = inherited_reg_start.max(reg.saturating_add(1));
        }
        ctx.reserved_reg_start = inherited_reg_start.max(1);

        // 让 next_reg 与 builtin 槽位对齐，参数在 builtin 槽之后分配。
        ctx.reset_regs();

        // 函数作用域八个名字面单趟收集（形参名先注入 own 面与抑制面）：本函数体
        // 编译链各调用点（参数 prologue / builtin 排除 / 块函数 / 入口实例化）
        // 共用此结果。
        let param_name_refs: Vec<&str> = param_specs.iter().map(|s| s.register_name()).collect();
        let mut scope_names = collect_fn_scope_names(&param_name_refs, body_stmts, EnvKind::Function);
        // 抑制集口径是规范 paramNames（含解构叶名），合并趟形参注入按登记名，
        // 叶名在此补入（登记名已入集，重复插入无副作用）。
        for name in ctx.param_names.iter() {
            if !param_name_refs.contains(&name.as_str()) {
                scope_names.block_fn_suppressed.insert(name.clone());
            }
        }
        // 参数默认值内直接 eval 的 var/函数声明名注入函数 var 环境：与形参环境
        // 同名在实例化期抛 SyntaxError（参数 prologue 处理），否则预注册为 var
        // 绑定，被嵌套闭包捕获时建 cell。own 面同步注入供捕获分析识别为本帧绑定。
        let param_eval_injected = collect_param_eval_injected_names(param_specs);
        scope_names.var_binding_names.extend(param_eval_injected.iter().cloned());
        scope_names.own_binding_names.extend(param_eval_injected.iter().cloned());

        let param_base = self.emit_params_prologue(
            param_specs,
            body_stmts,
            parent_ctx,
            &mut ctx,
            body_context,
            hooks.extra_capture_exprs,
            hooks.extra_upvalue_names,
            flags.name,
            &scope_names,
            &param_eval_injected,
            flags.is_block_function,
        )?;
        // 实例字段 computed key 数组所在 upvalue 下标，供字段初始化 emit 定位。
        ctx.field_keys_uv = ctx
            .current_upvalue_captures
            .iter()
            .position(|u| u.name == "@@field_keys")
            .map(|i| i as u8);

        self.predeclare_function_declarations(body_stmts, &mut ctx);
        self.predeclare_labeled_function_declarations(body_stmts, &mut ctx);

        // 预注册 builtin 引用（先于任何临时寄存器），builtin 槽不与被复用的临时值冲突。
        // 函数体直接子级词法声明名排除登记（顶层词法遮蔽同口径，见 program.rs）。
        let lexical_excluded = scope_names.direct_lexical_names.clone();
        self.pre_register_builtin_references(body_stmts, &lexical_excluded, &mut ctx);

        // 预声明 `var` 名，使首个 sub-pass 中提升的函数声明能解析其闭包引用的外层 var。
        self.predeclare_var_declarations(body_stmts, &mut ctx);

        // 预声明 body 级 `let`/`const`/`class`（未初始化 TDZ 占位），
        // 使声明点前读取可编译为运行时 ReferenceError。函数体 lexical 声明是
        // 局部绑定，不做受限全局名检查；重复声明错在 emit 期报。
        let _ = self.predeclare_lexical_declarations(body_stmts, &mut ctx);

        // 块级函数名 web-compat 外层 var 绑定（sloppy）：块内函数声明名在实例化
        // 期于函数作用域建外层 var 绑定。非 eval 按位置口径：形参集内、或全部
        // 位置被词法压掉的名不建（承载与门控/写回同源）；eval 依扁平抑制集
        // （Annex B.3.3.3）。求值期声明点把函数对象写回此绑定（见函数声明 emit）。
        if !ctx.is_strict {
            ctx.decl.block_fn_suppressed = scope_names.block_fn_suppressed.clone();
            ctx.decl.unsuppressed_block_fn_positions = collect_unsuppressed_block_fn_positions(body_stmts);
            for name in &scope_names.block_function_names {
                let carrier_ok = if ctx.is_eval_script {
                    !ctx.decl.block_fn_suppressed.contains(name)
                } else {
                    !ctx.param_names.contains(name) && ctx.decl.unsuppressed_block_fn_positions.contains(name)
                };
                if carrier_ok {
                    self.predeclare_var_name(name, &mut ctx);
                }
            }
        }

        // 函数级绑定 cell 索引回填：预声明完成后函数级绑定已齐，捕获集的名字
        // 排序索引写入各绑定实例，解析点据此按绑定身份取索引。
        ctx.backfill_captured_cell_idxs();

        // `var` 与块级函数外层 var 绑定入口实例化（非捕获名）：预声明只登记槽位、
        // 不发射定义指令，声明点对已绑定名又跳过 undefined 写，缺失入口写会让首次
        // 写入前的读取取到调用方遗留的寄存器值。捕获名已由参数 prologue 的
        // MAKE_CELL(undefined) 实例化，此处只补未捕获名。
        self.instantiate_var_bindings(body_stmts, &mut ctx, &scope_names);

        // 被捕获的函数名绑定同样建 cell（MAKE_CELL）：值源是帧槽写入已置位的
        // 名槽寄存器（函数对象），非 undefined。名槽寄存器此时已知（非抑制面
        // 在名登记时分配、抑制面在 instantiate_var_bindings 回填）。
        if let Some(fn_name) = ctx.bindings.function_name.as_deref() {
            if let Some(&cell_idx) = ctx.bindings.captured_bindings.get(fn_name) {
                if let Some(name_reg) = ctx.bindings.function_name_reg {
                    ctx.inst(Inst::new(
                        OpCode::MAKE_CELL,
                        Operand::Reg(name_reg),
                        Operand::Imm(cell_idx as u16),
                        Operand::None,
                    ));
                }
            }
        }

        // 函数体是释放作用域：仅当体含 using 声明时发 mark/pop（无 using 的体
        // 不发，防早退 return 跳过 POP 留未配对水位错乱外层对齐）。
        let has_using = Self::scope_contains_using(body_stmts);
        // 生成器：body 起点标记——调用时参数初始化（emit_params_prologue）结束后挂起于此，
        // 参数副作用/异常在 `g()` 调用时刻生效，首次 next() 从这继续执行 body。
        if flags.is_generator {
            ctx.inst(Inst::suspend_body());
            // 生成器体环境在 `g()` 调用时建立、首次 next() 从挂起点后继续：水位登记
            // 在挂起点之后，体声明的资源只在体尾（生成器完成）释放。
            if has_using {
                ctx.emit_dispose_mark();
            }
        } else if has_using {
            // 普通函数体环境在参数 prologue 后建立：body 语句发射前登记水位。
            ctx.emit_dispose_mark();
        }

        if let Some(mut emit) = hooks.emit_fields {
            if hooks.fields_after_super {
                let mut parent_insts = Vec::new();
                let mut parent_label_pos = Vec::new();
                std::mem::swap(&mut ctx.insts, &mut parent_insts);
                std::mem::swap(&mut ctx.labels.label_pos, &mut parent_label_pos);
                emit(self, &mut ctx)?;
                let field_buffer = FieldBuffer {
                    insts: std::mem::take(&mut ctx.insts),
                    labels: std::mem::take(&mut ctx.labels.label_pos)
                        .into_iter()
                        .enumerate()
                        .filter_map(|(id, pos)| pos.map(|p| (id as LabelId, p)))
                        .collect(),
                };
                ctx.insts = parent_insts;
                ctx.labels.label_pos = parent_label_pos;
                ctx.field_buffer = Some(field_buffer);
            } else {
                emit(self, &mut ctx)?;
            }
        }

        // 发 body 语句（先函数声明 hoisting，再其余）。
        let last_result_reg = self.emit_body_stmts(body_stmts, &mut ctx)?;

        // 隐式 RETURN：表达式体返回最后表达式，语句体返回 undefined。
        // 函数尾词法上不在任何循环内，迭代器逃出计数恒 0。
        // 函数尾正常完成：逆序释放体声明的资源（早 return 跳过本点，归穿越面）。
        if has_using {
            ctx.emit_dispose_pop();
        }
        if flags.is_expression_body {
            if let Some(reg) = last_result_reg {
                ctx.inst(Inst::ret(Operand::Reg(reg), 0, 0, 0));
            } else {
                let undef_idx = ctx.add_constant(Constant::Undefined);
                let undef_reg = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(undef_reg), undef_idx));
                ctx.inst(Inst::ret(Operand::Reg(undef_reg), 0, 0, 0));
            }
        } else {
            let undef_idx = ctx.add_constant(Constant::Undefined);
            let undef_reg = ctx.alloc_reg();
            ctx.inst(Inst::load_const(Operand::Reg(undef_reg), undef_idx));
            ctx.inst(Inst::ret(Operand::Reg(undef_reg), 0, 0, 0));
        }

        // 调用契约参数段只含固定形参：rest 是函数体内普通变量，不在 VM 实参传递区。
        let fixed_count = param_specs
            .iter()
            .filter(|spec| !matches!(spec, ParamSpec::Rest { .. }))
            .count() as u32;
        let ir = ctx.assemble_ir(
            oxide_ir::ParamLayout {
                base: param_base,
                count: fixed_count,
            },
            Some(parent_ctx),
        );
        Ok(ir)
    }

    /// 非类元素函数体便捷入口：空钩子，等价于核心入口传 `ClassElementHooks::none()`。
    pub(crate) fn compile_simple_function_body<'a>(
        &self, param_specs: &[ParamSpec<'a>], body_stmts: &[Statement<'a>], parent_ctx: &CompileCtx,
        body_context: FunctionBodyContext, flags: FunctionFlags<'a>,
    ) -> Result<IRFunction, CompileError> {
        self.compile_function_body(param_specs, body_stmts, parent_ctx, body_context, flags, ClassElementHooks::none())
    }

    /// 规范 `argumentsObjNeeded` 的引擎判据：函数作用域是否声明 `arguments`
    /// 从而抑制自动 arguments 对象。
    ///
    /// 规范 FunctionDeclarationInstantiation 仅在箭头函数、形参名含
    /// `arguments`、或（无参数表达式时）函数体**顶层**函数/词法声明含
    /// `arguments` 时不建对象；嵌套块、循环、`switch`/`try` 内的同名声明属块
    /// 作用域，不构成抑制。
    ///
    /// # 边界与前提
    /// - `param_names` 须含解构形参叶名（规范 `paramNames`）。
    /// - `has_param_exprs` 为形参默认值存在性（规范 `ContainsExpression`）：
    ///   为 true 时顶层函数声明不抑制，对象须在参数求值期已可读。
    /// - 函数体顶层词法声明同名无条件抑制：引擎同一作用域无法同时承载自动
    ///   绑定与顶层词法绑定。
    /// - `var arguments` 不在规范 `funcNames` 内，不抑制。
    fn arguments_obj_needed(
        &self, body_stmts: &[Statement], param_names: &HashSet<String>, has_param_exprs: bool,
    ) -> bool {
        if param_names.contains("arguments") {
            return false;
        }
        for stmt in body_stmts {
            match stmt {
                // 顶层 let/const/class 与自动绑定同作用域冲突，无条件抑制。
                Statement::VariableDeclaration(vd) if !matches!(vd.kind, VariableDeclarationKind::Var) => {
                    let mut names = HashSet::new();
                    for d in &vd.declarations {
                        collect_binding_pattern_names(&d.id, &mut names);
                    }
                    if names.contains("arguments") {
                        return false;
                    }
                }
                Statement::ClassDeclaration(cd) => {
                    if cd.id.as_ref().is_some_and(|id| id.name == "arguments") {
                        return false;
                    }
                }
                // 顶层函数声明仅无参数默认值时抑制。
                Statement::FunctionDeclaration(fd) => {
                    if !has_param_exprs && fd.id.as_ref().is_some_and(|id| id.name == "arguments") {
                        return false;
                    }
                }
                // Annex B.3.2 标签链直接包裹的函数声明与直接子函数声明同面。
                _ => {
                    if !has_param_exprs
                        && Self::labeled_function_decl(stmt)
                            .is_some_and(|fd| fd.id.as_ref().is_some_and(|id| id.name == "arguments"))
                    {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// 参数 prologue：函数作用域 + 参数声明/解构 + 函数名不可写绑定登记 +
    /// 闭包捕获与 upvalue 分析。返回 param_base。
    ///
    /// `name` 为函数名（具名函数声明/表达式传名，箭头与匿名传 `None`）：
    /// 非抑制面在函数作用域登记不可写绑定并分配名槽寄存器（帧槽写入目标）；
    /// 抑制面（形参/var 同名、arguments 特例）不建名绑定，var 同名时名槽
    /// 回填到 var 槽寄存器（`instantiate_var_bindings` 处）。
    #[allow(clippy::too_many_arguments)]
    fn emit_params_prologue<'a>(
        &self, param_specs: &[ParamSpec<'a>], body_stmts: &[Statement<'a>], parent_ctx: &CompileCtx,
        ctx: &mut CompileCtx, body_context: FunctionBodyContext, extra_capture_exprs: &[&'a Expression<'a>],
        extra_upvalue_names: &[(String, u8)], name: Option<&str>, scope_names: &FnScopeNames,
        param_eval_injected: &HashSet<String>, is_block_function: bool,
    ) -> Result<u32, CompileError> {
        ctx.push_scope_with_kind(ScopeKind::FunctionScope);
        ctx.frame_env = ctx.scopes.symbols.current_env();
        // 本帧自声明下标下界：函数作用域下标。继承拷贝与内置镜像槽恒在作用域 0，
        // 低于此下界，据此排除出自声明判定（with 内部判定按对象层区间分流）。
        ctx.bindings.own_scope_floor = ctx.scopes.symbols.scopes.len() - 1;

        // 参数默认值 eval 注入名撞形参环境：实例化期抛 SyntaxError，先于函数体与
        // 参数默认值求值（FunctionDeclarationInstantiation 撞词法检查口径）。sloppy
        // eval 声明落调用方 var 环境，注入名与形参同名即撞。排序发射保跨进程稳定。
        let mut collision: Vec<&String> = param_eval_injected.iter().filter(|n| ctx.param_names.contains(*n)).collect();
        collision.sort_unstable();
        for name in collision {
            self.emit_throw_error("SyntaxError", &format!("Identifier '{name}' has already been declared"), ctx)?;
        }

        // 注入名预注册为函数 var 绑定（撞形参名的名不预注册：实例化期已抛）。排序
        // 发射保寄存器分配与字节码跨进程稳定。声明先于参数默认值 emit，写回物化与
        // 捕获分析才能识别为绑定。
        let mut injected_sorted: Vec<&String> =
            param_eval_injected.iter().filter(|n| !ctx.param_names.contains(*n)).collect();
        injected_sorted.sort_unstable();
        for name in injected_sorted {
            self.predeclare_var_name(name, ctx);
        }

        // 注入名预注册在形参之前占寄存器，形参实首参寄存器后移；param_base 须取
        // 形参循环前的实际首参槽（VM 实参拷贝按 base+i 初始化形参）。
        let param_base = ctx.next_reg;

        // 发参数声明（分配寄存器；分析用 register_name 引用）。
        for spec in param_specs {
            let name = spec.register_name();
            let reg = ctx.alloc_reg();
            ctx.declare_initialized(name, reg, VariableDeclarationKind::Var)?;
            // 形参遮蔽与继承同名外层绑定：声明覆写继承绑定后，该名字不再是「继承
            // 外层名」而是本函数局部绑定，须同步移出继承名集，with 内部判定才把它
            // 判为内部绑定走静态解析（形参环境先于 with 对象解析，不查对象属性）。
            ctx.bindings.inherited_outer_names.remove(name);
        }

        // 闭包捕获分析（AST 级，emit 前确定）：须在参数默认值 emit 之前，
        // 否则默认值内嵌套函数（IIFE）编译时父分析为空 → upvalue 捕获丢失。
        let param_names: Vec<&str> = param_specs.iter().map(|s| s.register_name()).collect();
        let mut param_defaults: Vec<&oxide_parser::Expression> = Vec::new();
        for spec in param_specs {
            match spec {
                ParamSpec::Identifier { initializer, .. } => {
                    if let Some(init) = initializer {
                        param_defaults.push(init);
                    }
                }
                ParamSpec::Pattern { pattern, initializer, .. } => {
                    if let Some(init) = initializer {
                        param_defaults.push(init);
                    }
                    // 模式内嵌默认值（`[x = expr]` 的 AssignmentPattern.right）也会被
                    // 内部闭包引用，需纳入捕获分析。
                    self.collect_pattern_default_exprs(pattern, &mut param_defaults);
                }
                ParamSpec::Rest { pattern: Some(pattern), .. } => {
                    self.collect_pattern_default_exprs(pattern, &mut param_defaults);
                }
                ParamSpec::Rest { pattern: None, .. } => {}
            }
        }
        let mut capture_exprs: Vec<&oxide_parser::Expression> = param_defaults.clone();
        capture_exprs.extend_from_slice(extra_capture_exprs);
        ctx.bindings.own_bindings = scope_names.own_binding_names.clone();
        for spec in param_specs {
            if let ParamSpec::Pattern { pattern, .. } = spec {
                collect_binding_pattern_names(pattern, &mut ctx.bindings.own_bindings);
            }
            if let ParamSpec::Rest { pattern: Some(pattern), .. } = spec {
                collect_binding_pattern_names(pattern, &mut ctx.bindings.own_bindings);
            }
        }

        // 自动声明 arguments 绑定（非箭头函数，且函数作用域未声明同名标识符）。
        // 先登记符号并纳入 own_bindings，使嵌套箭头引用 arguments 被识别为本函数
        // 绑定（否则被当自由变量 → 子模块 upvalue 解析错位）。
        let mut arguments_reg = None;
        if !matches!(body_context, FunctionBodyContext::Arrow)
            && self.arguments_obj_needed(body_stmts, &ctx.param_names, !param_defaults.is_empty())
        {
            let reg = ctx.alloc_reg();
            ctx.declare_initialized("arguments", reg, VariableDeclarationKind::Var)?;
            ctx.bindings.own_bindings.insert("arguments".to_string());
            arguments_reg = Some(reg);
        }

        // 函数名不可写绑定（15.2.10.1 步 m）：函数名在函数作用域登记为不可写
        // 绑定，帧槽写入把它初始化为函数对象。抑制面（形参同名 / 体内容器 var
        // 同名 / arguments 对象占位）不建名绑定：前两者名解析到参数/var 绑定，
        // 后者 arguments 绑定占位（var 同名时由帧槽写入初始化为函数对象）。
        // 块级普通函数声明（Annex B.3.3）的块绑定是可变 var 绑定：体内容器内
        // `f = 123` 可覆写块绑定（非块级函数声明的函数名绑定恒不可写）；strict
        // 函数名绑定恒不可写（strict 块函数名绑定 eval 自身词法环境，同不可写）。
        // 名登记须先于 set_captured_bindings：嵌套函数捕获名分析依赖 own_bindings
        // 完整（名被捕获时须识别为本函数绑定并建 cell）。
        if let Some(fn_name) = name {
            let var_names = &scope_names.var_binding_names;
            let suppressed = ctx.param_names.contains(fn_name)
                || var_names.contains(fn_name)
                || (fn_name == "arguments" && arguments_reg.is_some());
            if !suppressed {
                let reg = ctx.alloc_reg();
                let fn_scope = ctx.scopes.symbols.scopes.last_mut().expect("函数作用域已压入");
                let fn_env = fn_scope.env;
                fn_scope.bindings.insert(
                    fn_name.to_string(),
                    Binding {
                        reg,
                        initialized: true,
                        is_const: false,
                        lexical: false,
                        inherited: false,
                        predeclared: false,
                        cell_idx: None,
                        non_writable: ctx.is_strict || !is_block_function,
                        env: fn_env,
                        decl: BindingDecl::Var,
                    },
                );
                ctx.bindings.own_bindings.insert(fn_name.to_string());
                ctx.bindings.function_name = Some(fn_name.to_string());
                ctx.bindings.function_name_reg = Some(reg);
            } else if var_names.contains(fn_name) {
                // 抑制面：var 绑定持名槽，帧槽写入把函数对象写入该 var 槽。
                // var 绑定此时未声明（predeclare_var_declarations 在后），名槽
                // 寄存器在 instantiate_var_bindings 回填。
                ctx.bindings.function_name = Some(fn_name.to_string());
            }
        }

        // 单入口：对同一 AST 单趟产出两个输出（captured_bindings 与 upvalue_captures）。
        let is_closure_context = matches!(
            body_context,
            FunctionBodyContext::Ordinary | FunctionBodyContext::Arrow | FunctionBodyContext::ClassElement
        );
        // 只有创建点父作用域链内可解析的父捕获名才可能成为子函数 upvalue：
        // 捕获集是函数级名字并集，块级 let/const 在块退出后 cell 仍存留但名字
        // 已不可解析，块外嵌套函数按名命中会错误读取已失效的 cell。父自身
        // upvalue 代表的祖父绑定在父函数体内恒可见，不参与过滤。
        // C 风格 for 头 let/const 名在 init 内尚未 declare，但同头声明会为其
        // 建 cell，前向捕获须按父捕获集保留（见 `pending_for_head_names`）。
        // 索引按父可见绑定实例取（块级遮蔽绑定持追加索引）；词法循环头名
        // （for-in/for-of 头绑定在右值区编译时未进符号表，按名回查会误命中
        // 外层同名绑定）与 for 头前向名无条件取捕获映射值（ForHeadEnv 覆盖
        // 索引或名字排序索引）；绑定未分配索引的其余名（命名空间导入等）
        // 回退映射值。顶层 tier 名（顶层 var/函数）已在捕获集剔除阶段出集，
        // 不在此列。
        let visible_parent_captured: BTreeMap<String, u8> = if is_closure_context {
            parent_ctx
                .bindings
                .captured_bindings
                .iter()
                .filter(|(n, _)| {
                    // for 头前向名（C 风格 for 头 pending / for-in/for-of env）：
                    // 头绑定未 declare，按名回查命中外层同名 tier 绑定，映射值是
                    // ForHeadEnv 的 TDZ 索引，须保留为 upvalue。
                    let for_head = parent_ctx.decl.pending_for_head_names.contains(n.as_str())
                        || parent_ctx.decl.for_head_env_names.contains(n.as_str());
                    // tier 绑定（scope 0 顶层 var/函数）：全局对象属性是唯一存储，
                    // 不建 cell；嵌套函数直读全局，不入 upvalue。映射中为同名块级
                    // 绑定保留的 entry 不属该 tier 绑定，不得按名捕获。
                    let tier =
                        !for_head
                            && parent_ctx.scopes.symbols.lookup_any_binding(n.as_str()).is_some_and(
                                |(_, scope_idx)| {
                                    scope_idx == 0 && parent_ctx.decl.global_tier_names.contains(n.as_str())
                                },
                            );
                    if tier {
                        return false;
                    }
                    parent_ctx.visible_binding_reg(n.as_str()).is_some()
                        || parent_ctx.decl.pending_for_head_names.contains(n.as_str())
                })
                .map(|(n, &i)| {
                    let idx = if parent_ctx.decl.for_head_env_names.contains(n.as_str())
                        || parent_ctx.decl.pending_for_head_names.contains(n.as_str())
                    {
                        // 词法循环头名：头绑定在右值区编译时未进符号表（按名回查
                        // 会误命中外层同名绑定），索引由 ForHeadEnv 覆盖映射分配，
                        // 无条件取映射值。
                        i
                    } else {
                        // 其余名按绑定实例取索引（块级遮蔽绑定持追加索引）；
                        // 绑定未分配索引（命名空间导入等绑定点走映射值不写绑定
                        // 字段）回退映射值，与基线按名取索引同口径。
                        parent_ctx
                            .scopes
                            .symbols
                            .lookup_any_binding(n.as_str())
                            .and_then(|(b, _)| b.cell_idx)
                            .unwrap_or(i)
                    };
                    (n.clone(), idx)
                })
                .collect()
        } else {
            BTreeMap::new()
        };
        // 捕获扫描环境上下文：函数帧归函数环境，父链读编译上下文环境描述。
        let capture_env = CaptureEnv::from_ctx(ctx, EnvKind::Function);
        let (captured_map, upvalue_vec) = collect_captures_and_upvalues(
            &capture_env,
            body_stmts,
            &capture_exprs,
            &ctx.bindings.own_bindings,
            &visible_parent_captured,
            &parent_ctx.current_upvalue_captures,
            &ctx.bindings.own_bindings,
        );
        // 直接 eval 调用点预扫描：本帧自身作用域名在嵌套 eval 点可见的并入捕获集
        // （本帧为它们建 cell，嵌套帧经 upvalue 持有）；继承进作用域 0 的 eval
        // 可见名在捕获列表尾部追加 upvalue（见下方注入点）。
        // 块级声明名一并纳入本帧自身层：块级词法名是嵌套帧与 eval 帧的值来源，
        // 建 cell 后物化走运行期初始化态（TDZ 哨兵按调用时刻判定，提升编译的
        // 嵌套帧不再因编译期未初始化标志误落哨兵）。
        // 自身层按环境描述构造：函数环境绑定携带环境归属，块级名补块环境种类。
        let eval_own_layer = own_layer_from_envs(&ctx.bindings.own_bindings, scope_names, capture_env.frame);
        let eval_prescan = collect_eval_prescan(capture_env, &eval_own_layer, body_stmts);
        let captured_map = merge_injected_capture_names(captured_map, &eval_prescan.own_at_nested);
        ctx.set_captured_bindings(captured_map);
        // 参数默认值内的直接 eval 物化调用方绑定须见 cell 索引（写回经 STORE_UPVALUE
        // 落共享 cell），捕获索引在 set_captured_bindings 后即回填，早于默认值发射。
        // 主函数尾部同调一次幂等，不重复分配。
        ctx.backfill_captured_cell_idxs();
        // 帧入口预置 eval overlay cell：含直接 eval 调用点的帧在指令流最前段把空
        // overlay 对象放进保留 cell，消费端不受调用点被分支跳转跳过的影响。
        if !eval_prescan.site_decls.is_empty() {
            self.emit_eval_overlay_cell_init(ctx);
        }
        // 自由变量分析：收集 upvalue 捕获（类方法也是普通函数，可捕获外层变量）。
        if is_closure_context {
            ctx.current_upvalue_captures = upvalue_vec;
            // 捕获 const 信息快照：父作用域符号表此时完整（预声明已完成），
            // 直接查绑定 is_const（不依赖初始化状态，TDZ 中 const 也须拦截）。
            ctx.bindings.upvalue_const_flags = ctx
                .current_upvalue_captures
                .iter()
                .filter(|u| u.parent_uv_idx.is_none())
                .filter(|u| {
                    parent_ctx
                        .scopes
                        .symbols
                        .lookup_any_binding(u.name.as_str())
                        .map(|(b, _)| b.is_const)
                        .unwrap_or(false)
                })
                .map(|u| u.name.clone())
                .collect();
            // 捕获函数名不可写信息快照：与 const 快照同口径，供子函数写路径
            // non_writable 守卫（sloppy 静默 no-op / strict 抛 TypeError）使用。
            ctx.bindings.upvalue_non_writable_flags = ctx
                .current_upvalue_captures
                .iter()
                .filter(|u| u.parent_uv_idx.is_none())
                .filter(|u| {
                    parent_ctx
                        .scopes
                        .symbols
                        .lookup_any_binding(u.name.as_str())
                        .map(|(b, _)| b.non_writable)
                        .unwrap_or(false)
                })
                .map(|u| u.name.clone())
                .collect();
            // 类字段 computed key 数组等合成捕获：直接追加 upvalue（cell_idx 由父分配）。
            // 类名已被正常捕获（方法体引用类名）时，正常捕获落外层名字排序 cell；
            // 此处以类自身的 class_self_cell 覆写，使类自引用不受外层同名绑定写穿透。
            for (name, cell_idx) in extra_upvalue_names {
                if ctx.bindings.own_bindings.contains(name) {
                    continue;
                }
                if let Some(existing) = ctx.current_upvalue_captures.iter_mut().find(|u| u.name == *name) {
                    existing.cell_idx = *cell_idx;
                    existing.parent_uv_idx = None;
                } else {
                    ctx.current_upvalue_captures.push(UpvalueCapture {
                        name: name.clone(),
                        enclosing_reg: 0,
                        cell_idx: *cell_idx,
                        parent_uv_idx: None,
                    });
                }
            }
            // 私有 brand 链随函数体继承：父帧每条 brand 链条目按同形态追加为
            // upvalue 捕获（父条目描述父帧如何到达 brand cell，子帧 upvalue 以
            // 同一方式指向父帧）。子帧 brand 链记录各条目在子捕获列表中的位置，
            // 嵌套类逐层继承，跨类 brand 检查据此定位声明类的 brand 对象。
            for (brand_id, cell_idx, parent_uv_idx) in &parent_ctx.brand_chain {
                let name = format!("@@class_brand_{brand_id}");
                if !ctx.bindings.own_bindings.contains(&name)
                    && !ctx.current_upvalue_captures.iter().any(|u| u.name == name)
                {
                    ctx.current_upvalue_captures.push(UpvalueCapture {
                        name,
                        enclosing_reg: 0,
                        cell_idx: *cell_idx,
                        parent_uv_idx: *parent_uv_idx,
                    });
                }
            }
            ctx.brand_chain = parent_ctx
                .brand_chain
                .iter()
                .map(|(brand_id, _, _)| {
                    let name = format!("@@class_brand_{brand_id}");
                    let pos = ctx
                        .current_upvalue_captures
                        .iter()
                        .position(|u| u.name == name)
                        .expect("brand 链条目已追加或已存在捕获列表");
                    (*brand_id, 0, Some(pos as u8))
                })
                .collect();
            // with 环境隐式捕获：创建点父栈非空时，每在活 with 层追加一条合成
            // upvalue，闭包经 upvalue 指定义帧物化的 with 对象 cell，对象寿命
            // 随闭包延长（规范保留整个环境对象，无法静态判定自由标识符引用）。
            // 父条目是本帧 cell 时取其 cell 索引；父条目自身是继承层（upvalue）
            // 时按 brand 链同形态透传 parent_uv_idx，曾孙逐层位置拷贝。
            for (env_id, src, cell_idx, _) in &parent_ctx.control_flow.with_stack {
                let name = format!("@@with_{env_id}");
                if !ctx.bindings.own_bindings.contains(&name)
                    && !ctx.current_upvalue_captures.iter().any(|u| u.name == name)
                {
                    let (cell, parent_uv) = match src {
                        WithSrc::Frame { .. } => (*cell_idx, None),
                        WithSrc::Upvalue { pos } => (0, Some(*pos)),
                    };
                    ctx.current_upvalue_captures.push(UpvalueCapture {
                        name,
                        enclosing_reg: 0,
                        cell_idx: cell,
                        parent_uv_idx: parent_uv,
                    });
                }
            }
            // 唤醒休眠快照为子侧活 with 条目：对象来源换成子捕获表中的 upvalue
            // 位置，深度保留快照条目自带的来源帧打开深度（不重锚为 0）。来源帧
            // 深度与继承名父帧下标同属来源帧作用域空间，is_with_internal_binding
            // 据此在同空间内比较遮蔽关系。唤醒后快照清空，子侧自身 with 语句
            // 照常压入更内层。
            // eval 环境层例外：深度重锚为 0。eval 帧顶层声明（作用域 0）属环境
            // 对象之内的绑定，来源帧自身判内部；嵌套帧继承名若按来源帧深度判
            // 外部，写走 with 动态路径只落环境对象，eval 帧静态读见帧内绑定旧值。
            // 重锚后继承名一律判内部：写走静态路径（upvalue/cell 加环境写回），
            // 读命中帧内绑定，两个落点由写回守卫同步。环境层按来源寄存器与合成
            // 形参寄存器同一性识别（与 fetch_with_obj_at 同口径）。
            let env_probe = if parent_ctx.is_eval_script_with_env {
                parent_ctx.eval_env_reg()
            } else {
                None
            };
            for (env_id, src, _, depth) in &ctx.control_flow.with_env_snapshot {
                let name = format!("@@with_{env_id}");
                let pos = ctx
                    .current_upvalue_captures
                    .iter()
                    .position(|u| u.name == name)
                    .expect("with 环境捕获已追加或已存在捕获列表");
                let wake_depth = match (env_probe, src) {
                    (Some(er), WithSrc::Frame { reg }) if *reg == er => 0,
                    _ => *depth,
                };
                ctx.control_flow
                    .with_stack
                    .push((*env_id, WithSrc::Upvalue { pos: pos as u8 }, 0, wake_depth));
            }
            ctx.control_flow.with_env_snapshot.clear();
            // eval 可见继承名注入：继承进本帧作用域 0、本帧体内某个直接 eval 点
            // 可见（不在该点声明集内）、且父帧绑定持 cell（或父帧 upvalue 链已
            // 持有）的名字追加为 upvalue 捕获，追加形态照 extra_upvalue_names：
            // cell_idx 取父帧绑定索引，父帧绑定无索引时按父 upvalue 位置透传
            // parent_uv_idx。追加在列表尾部，不打乱既有 upvalue 位置；已在捕获
            // 列表的名（静态捕获）跳过。eval 物化点对继承条目改读 upvalue（见
            // emit_direct_eval_env），不再读继承拷贝的死寄存器。
            // 下标判据覆盖全部继承名：块级绑定已随继承块复制进本帧作用域 0，
            // 凡某 eval 点可见且父帧有 cell/捕获/upvalue 来源的名字都注入。
            let inherited_eval_names: Vec<(String, usize)> = ctx
                .bindings
                .inherited_outer_names
                .iter()
                .map(|(name, &scope_idx)| (name.clone(), scope_idx))
                .filter(|(name, _)| !ctx.bindings.own_bindings.contains(name.as_str()))
                .filter(|(name, _)| !ctx.current_upvalue_captures.iter().any(|u| u.name == *name))
                .filter(|(name, _)| eval_prescan.site_decls.iter().any(|s| !s.contains(name.as_str())))
                .collect();
            for (name, parent_scope_idx) in inherited_eval_names {
                // 父帧 cell 来源按优先级：名字在父帧的下标（inherited_outer_names
                // 记录值，指向作用域 0、自有函数作用域或块层）对应绑定 cell 索引
                // （回填已写）；import 绑定在回填之后才声明，绑定无索引时按父帧捕获集
                // 回退（捕获集编号就是父帧 cell 表下标）；两者皆无时按父帧 upvalue
                // 位置透传 parent_uv_idx（孙帧链，中间帧的注入使父帧 upvalue 表持有
                // 更外层的 cell）。
                let parent_cell_idx = parent_ctx
                    .scopes
                    .symbols
                    .scopes
                    .get(parent_scope_idx)
                    .and_then(|s| s.bindings.get(name.as_str()))
                    .and_then(|b| b.cell_idx)
                    .or_else(|| parent_ctx.bindings.captured_bindings.get(name.as_str()).copied());
                let (cell_idx, parent_uv_idx) = match parent_cell_idx {
                    Some(c) => (c, None),
                    None => match parent_ctx.current_upvalue_captures.iter().position(|u| u.name == name) {
                        Some(p) => (0, Some(p as u8)),
                        None => continue,
                    },
                };
                ctx.current_upvalue_captures.push(UpvalueCapture {
                    name,
                    enclosing_reg: 0,
                    cell_idx,
                    parent_uv_idx,
                });
            }
            // @@env 注入：带环境的 eval 帧内嵌套帧经 upvalue 取调用方环境
            // 对象，写回守卫经 eval_env_reg 物化访问。父帧是 eval 帧自身：环境
            // cell 为帧来源；父帧是嵌套闭包（已持 @@env upvalue）：按其捕获
            // 位置透传（孙帧逐层位置拷贝，与 with 层同形）。
            if parent_ctx.is_eval_script_with_env {
                let env_name = crate::EVAL_ENV_PARAM_NAME;
                if !ctx.bindings.own_bindings.contains(env_name)
                    && !ctx.current_upvalue_captures.iter().any(|u| u.name == env_name)
                {
                    let (cell_idx, parent_uv_idx) =
                        match parent_ctx.current_upvalue_captures.iter().position(|u| u.name == env_name) {
                            Some(p) => (0, Some(p as u8)),
                            None => (parent_ctx.eval_env_cell.expect("带环境的 eval 帧须已分配环境 cell"), None),
                        };
                    ctx.current_upvalue_captures.push(UpvalueCapture {
                        name: env_name.to_string(),
                        enclosing_reg: 0,
                        cell_idx,
                        parent_uv_idx,
                    });
                    // 嵌套帧入口物化：LOAD_UPVALUE 把环境对象落专用寄存器，
                    // eval_env_reg 在嵌套帧优先返回它（继承绑定寄存器是死寄存器）。
                    let pos = ctx
                        .current_upvalue_captures
                        .iter()
                        .position(|u| u.name == env_name)
                        .expect("上方注入点已追加 @@env 捕获");
                    let mat_reg = ctx.alloc_reg();
                    ctx.inst(Inst::new(
                        OpCode::LOAD_UPVALUE,
                        Operand::Reg(mat_reg),
                        Operand::Imm(pos as u16),
                        Operand::None,
                    ));
                    ctx.eval_env_mat_reg = Some(mat_reg);
                }
                // lex/nodel/const/overlay 四个辅助合成形参注入：与 env 同形，
                // 父帧是 eval 帧自身时以帧入口 cell 为来源，父帧是嵌套闭包时按
                // 其捕获位置透传。帧入口 LOAD_UPVALUE 物化进专用寄存器。
                macro_rules! inject_aux {
                    ($name:expr, $cell:expr, $mat:expr) => {
                        if !ctx.bindings.own_bindings.contains($name)
                            && !ctx.current_upvalue_captures.iter().any(|u| u.name == $name)
                        {
                            let (cell_idx, parent_uv_idx) =
                                match parent_ctx.current_upvalue_captures.iter().position(|u| u.name == $name) {
                                    Some(p) => (0, Some(p as u8)),
                                    None => ($cell.expect("带环境的 eval 帧须已分配辅助合成形参 cell"), None),
                                };
                            ctx.current_upvalue_captures.push(UpvalueCapture {
                                name: $name.to_string(),
                                enclosing_reg: 0,
                                cell_idx,
                                parent_uv_idx,
                            });
                            let pos = ctx
                                .current_upvalue_captures
                                .iter()
                                .position(|u| u.name == $name)
                                .expect("上方注入点已追加辅助合成形参捕获");
                            let mat_reg = ctx.alloc_reg();
                            ctx.inst(Inst::new(
                                OpCode::LOAD_UPVALUE,
                                Operand::Reg(mat_reg),
                                Operand::Imm(pos as u16),
                                Operand::None,
                            ));
                            $mat = Some(mat_reg);
                        }
                    };
                }
                inject_aux!(crate::EVAL_LEX_PARAM_NAME, parent_ctx.eval_lex_cell, ctx.eval_lex_mat);
                inject_aux!(crate::EVAL_NODEL_PARAM_NAME, parent_ctx.eval_nodel_cell, ctx.eval_nodel_mat);
                inject_aux!(crate::EVAL_CONST_PARAM_NAME, parent_ctx.eval_const_cell, ctx.eval_const_mat);
                inject_aux!(crate::EVAL_OVERLAY_PARAM_NAME, parent_ctx.eval_overlay_param_cell, ctx.eval_overlay_mat);
            }
        }

        // 创建 arguments 对象：指令须在默认参数求值前发出（默认参数可引用 arguments）。
        if let Some(reg) = arguments_reg {
            ctx.inst(Inst::create_arguments(Operand::Reg(reg)));
        }

        // 形参名 TDZ 集：按形参序收集每形参绑定名（含解构叶），重名面不建集
        // （规范变量环境面无 TDZ）。默认值发射期读路径命中此集抛 ReferenceError。
        let param_bound_names: Vec<Vec<String>> = param_specs
            .iter()
            .map(|spec| match spec {
                ParamSpec::Identifier { name, .. } | ParamSpec::Rest { pattern: None, name } => vec![name.clone()],
                ParamSpec::Pattern { pattern, .. } | ParamSpec::Rest { pattern: Some(pattern), .. } => {
                    let mut names = HashSet::new();
                    collect_binding_pattern_names(pattern, &mut names);
                    names.into_iter().collect()
                }
            })
            .collect();
        let has_param_duplicates = {
            let total: usize = param_bound_names.iter().map(|v| v.len()).sum();
            let mut seen = HashSet::new();
            for names in &param_bound_names {
                for n in names {
                    seen.insert(n.clone());
                }
            }
            seen.len() < total
        };

        // 参数 eval 注入名的函数入口 cell：先于参数默认值发射建 cell（undefined），
        // 默认值里的直接 eval 写注入名后经写回同步进 cell，嵌套闭包经 upvalue 读到
        // 声明值。排序发射保跨进程稳定；撞形参名的注入名不建（实例化期已抛）。
        let mut injected_cells: Vec<&String> = param_eval_injected
            .iter()
            .filter(|n| !ctx.param_names.contains(*n))
            .filter(|n| ctx.bindings.captured_bindings.contains_key(*n))
            .collect();
        injected_cells.sort_unstable();
        if !injected_cells.is_empty() {
            let undef_reg = self.emit_undefined(ctx);
            for name in injected_cells {
                if let Some(&cell_idx) = ctx.bindings.captured_bindings.get(name) {
                    ctx.inst(Inst::new(
                        OpCode::MAKE_CELL,
                        Operand::Reg(undef_reg),
                        Operand::Imm(cell_idx as u16),
                        Operand::None,
                    ));
                }
            }
        }

        for (idx, spec) in param_specs.iter().enumerate() {
            // 循环首置 TDZ 集：当前形参自身名（含解构叶）加其后全部形参名；
            // 重名面保持空集。
            if !has_param_duplicates {
                ctx.param_tdz_names.clear();
                ctx.param_tdz_names.extend(param_bound_names[idx].iter().cloned());
                for subsequent in &param_bound_names[idx + 1..] {
                    ctx.param_tdz_names.extend(subsequent.iter().cloned());
                }
            }

            match spec {
                ParamSpec::Pattern {
                    synthetic_name,
                    pattern,
                    initializer,
                } => {
                    let src_reg = ctx.lookup(synthetic_name)?;
                    let src_reg = if let Some(init) = initializer {
                        self.emit_default_if_undefined(src_reg, init, Some(synthetic_name), ctx)?
                    } else {
                        src_reg
                    };
                    self.emit_binding_pattern(pattern, src_reg, VariableDeclarationKind::Var, false, ctx)?;
                }
                ParamSpec::Identifier { name, initializer } => {
                    if let Some(init) = initializer {
                        // 默认参数：实参为 undefined 时用默认值。
                        let reg = ctx.lookup(name)?;
                        self.emit_default_if_undefined(reg, init, Some(name), ctx)?;
                    }
                }
                ParamSpec::Rest { name, pattern } => {
                    // rest 数组：从实参区收集固定形参之后的实参，绑定为普通变量。
                    let reg = ctx.lookup(name)?;
                    let fixed_count =
                        param_specs.iter().filter(|s| !matches!(s, ParamSpec::Rest { .. })).count() as u32;
                    ctx.inst(Inst::create_rest_array(Operand::Reg(reg), fixed_count));
                    // 解构 rest：把 rest 数组解构成叶绑定（与 Pattern 分支同形，叶名捕获
                    // 经 emit_bind_target 的 MAKE_CELL 路径）。空 rest 与内嵌默认值组合保持
                    // create_rest_array 先于解构的顺序。
                    if let Some(pattern) = pattern {
                        self.emit_binding_pattern(pattern, reg, VariableDeclarationKind::Var, false, ctx)?;
                    }
                }
            }

            // 每形参处理完即清空，防 TDZ 集泄漏到 body 读取。
            ctx.param_tdz_names.clear();
        }

        // 被捕获的参数也必须建 cell（MAKE_CELL）：否则子函数经 lazy upvalue 路径读
        // 自身寄存器（依赖调用者寄存器残留），vreg 化/RegAlloc 移动寄存器后读到垃圾。
        // 与 var/let/const 的 MAKE_CELL 语义一致（binding.rs:50）。须在默认值之后
        // （默认值 emit 会读参数寄存器）。
        for spec in param_specs {
            let name = spec.register_name();
            if let Some(&cell_idx) = ctx.bindings.captured_bindings.get(name) {
                let reg = ctx.lookup(name)?;
                ctx.inst(Inst::new(
                    OpCode::MAKE_CELL,
                    Operand::Reg(reg),
                    Operand::Imm(cell_idx as u16),
                    Operand::None,
                ));
            }
        }

        // 被捕获的 arguments 绑定同样建 cell（与参数一致，须在默认值之后）。
        if let (Some(reg), Some(&cell_idx)) = (arguments_reg, ctx.bindings.captured_bindings.get("arguments")) {
            ctx.inst(Inst::new(
                OpCode::MAKE_CELL,
                Operand::Reg(reg),
                Operand::Imm(cell_idx as u16),
                Operand::None,
            ));
        }

        // var 与块级函数外层 var 绑定函数入口实例化：被捕获名统一
        // MAKE_CELL(undefined)。规范上 var 在函数入口即初始化为 undefined
        // （HoistDeclaration），sloppy 下块级函数名同建外层 var 绑定；声明语句只是
        // 赋值。缺此实例化时，声明点前创建的闭包读取占位 cell → TDZ 误报，非捕获面
        // 则取调用方寄存器残留。参数与 arguments 已在上方初始化（跳过以免覆盖参数
        // 值）；let/const/class 保持 TDZ 语义不动。声明语句的 MAKE_CELL 按占位更新
        // 语义覆盖此初值。
        let mut captured_entry_names = scope_names.var_binding_names.clone();
        // 块级函数外层 var 名与 instantiate_var_bindings 同源并入；抑制名（形参/
        // 词法声明同名）无外层绑定，不并入。
        if !ctx.is_strict {
            let suppressed = &scope_names.block_fn_suppressed;
            for name in &scope_names.block_function_names {
                if !suppressed.contains(name) {
                    captured_entry_names.insert(name.clone());
                }
            }
        }
        let mut var_names: Vec<String> = captured_entry_names
            .into_iter()
            // 参数 eval 注入名已在参数默认值前建 cell（上方专属臂），此处排除以免
            // 入口 undefined 覆写 eval 写回值。
            .filter(|n| !param_eval_injected.contains(n))
            .filter(|n| !param_names.contains(&n.as_str()) && n != "arguments")
            .filter(|n| ctx.bindings.captured_bindings.contains_key(n))
            // 函数名（抑制面 var 同名）由专属 MAKE_CELL 处理（值源是帧槽写入的
            // 名槽寄存器，非 undefined），此处排除以免误发 undefined 源。
            .filter(|n| Some(n.as_str()) != ctx.bindings.function_name.as_deref())
            .collect();
        // HashSet 迭代序带随机种子，排序后入口 MAKE_CELL 发射序跨进程稳定。
        var_names.sort();
        if !var_names.is_empty() {
            let undef_reg = self.emit_undefined(ctx);
            for name in var_names {
                if let Some(&cell_idx) = ctx.bindings.captured_bindings.get(&name) {
                    ctx.inst(Inst::new(
                        OpCode::MAKE_CELL,
                        Operand::Reg(undef_reg),
                        Operand::Imm(cell_idx as u16),
                        Operand::None,
                    ));
                }
            }
        }

        // 被捕获函数作用域词法（let/const/class）入口 TDZ 占位 cell：函数声明
        // hoisting 先于声明语句执行时，闭包指向此未初始化 cell，声明前读写经
        // 运行时抛真 TDZ；声明语句的 MAKE_CELL 按占位更新语义原位翻转。名集只取
        // 直接子级（块级名不提升到函数作用域，与块内重执行 cell 族零交集），
        // 排序保证发射序跨进程稳定。
        let mut lex_names: Vec<String> = scope_names
            .direct_lexical_names
            .iter()
            .filter(|n| !param_names.contains(&n.as_str()) && n != &"arguments")
            .filter(|n| ctx.bindings.captured_bindings.contains_key(n.as_str()))
            .cloned()
            .collect();
        lex_names.sort();
        if !lex_names.is_empty() {
            let undef_reg = self.emit_undefined(ctx);
            for name in lex_names {
                if let Some(&cell_idx) = ctx.bindings.captured_bindings.get(&name) {
                    // 未初始化标志折入 16 位立即数高字节（0x0100），dispatch 侧
                    // 按字节拆回两字段。
                    ctx.inst(Inst::new(
                        OpCode::MAKE_CELL,
                        Operand::Reg(undef_reg),
                        Operand::Imm(cell_idx as u16 | 0x0100),
                        Operand::None,
                    ));
                }
            }
        }

        Ok(param_base)
    }

    /// 非捕获 `var` 名与块级函数外层 var 名的函数入口实例化：把每个未捕获槽在入口
    /// 写为 undefined。
    ///
    /// # 边界与前提
    /// - 须在 `var` 预声明与块级函数外层 var 预声明之后、body 语句发射之前调用：
    ///   预声明只登记槽位不发定义指令，声明语句对已绑定名又跳过 undefined 写，缺失
    ///   入口写会让首次写入前的读取取到调用方遗留的寄存器值。
    /// - 形参与 `arguments` 由参数 prologue 写入实参，跳过以免覆盖。
    /// - 捕获名由参数 prologue 的 MAKE_CELL(undefined) 实例化；STORE_VAR 不更新
    ///   cell，跳过以免冗余。
    /// - 块级函数名仅在 sloppy 模式并入：strict 下块函数是块级词法绑定，不建外层
    ///   var；被形参/词法同名抑制的名字无外层绑定，不并入。直接子标签函数声明由
    ///   函数入口单独物化闭包，不并入。
    /// - 符号表查不到的名字（如解构 pattern 叶名未被预声明）跳过，不报错。
    fn instantiate_var_bindings(&self, body_stmts: &[Statement], ctx: &mut CompileCtx, scope_names: &FnScopeNames) {
        let mut name_set = scope_names.var_binding_names.clone();

        // 块级函数外层 var 绑定同样只预声明不发射定义指令，缺失入口写会让块前读取
        // 取到调用方残留；入口写须并入（strict 与抑制名除外）。
        if !ctx.is_strict {
            // 直接子标签函数声明在函数入口首 sub-pass 物化闭包，声明点前读即为函数；
            // 此处按名排除只省一次冗余的非捕获 undefined 写，非正确性必需。
            let labeled_hoisted: HashSet<&str> = body_stmts
                .iter()
                .filter_map(|stmt| Self::labeled_function_decl(stmt))
                .filter_map(|fd| fd.id.as_ref())
                .map(|id| id.name.as_str())
                .collect();
            for name in &scope_names.block_function_names {
                if !ctx.decl.block_fn_suppressed.contains(name) && !labeled_hoisted.contains(name.as_str()) {
                    name_set.insert(name.clone());
                }
            }
        }

        // 抑制面：函数名是 var 绑定，帧槽写入把它初始化为函数对象，入口 undefined
        // 写须排除该名（否则覆盖帧槽写入的函数对象），并回填名槽寄存器供帧槽写入。
        // 非抑制面名绑定不是 var（不在 name_set 内），remove 返回 false 不回填。
        if let Some(fn_name) = ctx.bindings.function_name.as_deref() {
            if name_set.remove(fn_name) {
                if let Some(reg) = ctx.scopes.symbols.lookup_any(fn_name) {
                    ctx.bindings.function_name_reg = Some(reg);
                }
            }
        }

        let mut names: Vec<String> = name_set
            .into_iter()
            .filter(|n| !ctx.param_names.contains(n) && n != "arguments")
            .filter(|n| !ctx.bindings.captured_bindings.contains_key(n))
            .collect();
        if names.is_empty() {
            return;
        }
        // 按名排序发射：哈希集迭代序随进程变化，排序使字节码确定。
        names.sort();
        let undef_reg = self.emit_undefined(ctx);
        for name in names {
            if let Some(reg) = ctx.scopes.symbols.lookup_any(&name) {
                ctx.inst(Inst::new(OpCode::STORE_VAR, Operand::Reg(reg), Operand::Reg(undef_reg), Operand::Imm(0)));
            }
        }
    }

    /// 标签链直接包裹的函数声明（Annex B.3.2 Labelled Function Declarations）：
    /// 展开任意层 `LabeledStatement` 后取内层函数声明。至少经过一层标签才返回
    /// `Some`；直接子函数声明由调用方单独匹配。
    ///
    /// # 边界与前提
    /// - 标签体为块/分支等其它语句时返回 `None`（归块面或普通标签发射处理）。
    /// - 不递归进函数体：嵌套函数是独立编译单元。
    pub(crate) fn labeled_function_decl<'a, 'b>(stmt: &'b Statement<'a>) -> Option<&'b oxide_parser::Function<'a>> {
        let mut cur: &'b Statement<'a> = match stmt {
            Statement::LabeledStatement(labeled) => &labeled.body,
            _ => return None,
        };
        loop {
            match cur {
                Statement::LabeledStatement(labeled) => cur = &labeled.body,
                Statement::FunctionDeclaration(fd) => return Some(fd),
                _ => return None,
            }
        }
    }

    /// 函数体内参与入口提升的函数声明语句：直接子函数声明，或标签链直接包裹的
    /// 函数声明（sloppy 下标签不改变执行流，二者同等在函数入口物化闭包）。
    fn is_body_hoisted_function_decl(stmt: &Statement) -> bool {
        matches!(stmt, Statement::FunctionDeclaration(_)) || Self::labeled_function_decl(stmt).is_some()
    }

    /// 双 sub-pass emit body：先函数声明（hoisting），再其余语句。返回最后结果寄存器。
    ///
    /// 首 sub-pass 覆盖直接子函数声明与标签链直接包裹的函数声明：二者均在函数
    /// 入口物化闭包，次 sub-pass 跳过声明语句本身，声明点不重编以保函数对象同一性。
    fn emit_body_stmts(&self, body_stmts: &[Statement], ctx: &mut CompileCtx) -> Result<Option<u32>, CompileError> {
        let mut last_result_reg = None;
        // 函数体语句列表帧：每条非空语句记最后非空值寄存器，嵌套标签出口寄存器
        // 初值与 break 携值解析据此取函数体累积值（与程序体同口径）。
        ctx.push_completion_list();
        // 提升 sub-pass 标志置位：声明点据此区分顶层函数声明（名绑定恒不可写）
        // 与块级函数声明（Annex B.3.3 块绑定为可变 var 绑定）。
        ctx.decl.in_hoisting_subpass = true;
        for stmt in body_stmts {
            if Self::is_body_hoisted_function_decl(stmt) {
                if let Some(reg) = self.emit_statement(stmt, ctx)? {
                    last_result_reg = Some(reg);
                    ctx.set_completion_last(reg);
                }
            }
        }
        ctx.decl.in_hoisting_subpass = false;
        for stmt in body_stmts {
            if Self::is_body_hoisted_function_decl(stmt) {
                continue;
            }
            if let Some(reg) = self.emit_statement(stmt, ctx)? {
                last_result_reg = Some(reg);
                ctx.set_completion_last(reg);
            }
        }
        ctx.pop_completion_list();
        Ok(last_result_reg)
    }
}
