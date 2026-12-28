//! 顶层程序发射：`emit_program`（全局声明实例化与 sub-pass 调度）与全局写入族。
//!
//! 关键不变式：
//! - `BUILTIN_GLOBALS` / `NON_WRITABLE_GLOBAL_BUILTINS` 是全 crate 的内置名集
//!   单一真值，`compile_ctx` 各编译期谓词经此二表引用；
//! - GDI 序言名集 = 顶层 var 名 ∪ 块级函数泄漏名；顶层函数声明名不进序言
//!   （其 A 侧值由首 sub-pass 的声明写以真闭包建立）；
//! - `Emitter` 结构体留 `emit.rs`，本文件以跨文件 `impl` 块扩展之。

use std::collections::HashSet;

use oxide_bytecode::module::Constant;
use oxide_bytecode::opcode::OpCode;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_ir::IRFunction;
use oxide_parser::{Expression, Statement, VariableDeclarationKind};

use crate::capture::{
    collect_captured_bindings, collect_eval_prescan, collect_fn_scope_names, merge_injected_capture_names,
    own_layer_from_envs, CaptureEnv,
};
use crate::compile_ctx::{collect_unsuppressed_block_fn_positions, CompileCtx};
use crate::shared::env_record::EnvKind;
use crate::Emitter;
use oxide_diag::CompileError;

pub(crate) const BUILTIN_GLOBALS: &[&str] = &[
    "NaN",
    "undefined",
    "Infinity",
    "globalThis",
    "Object",
    "Array",
    "String",
    "Number",
    "Boolean",
    "Function",
    "Error",
    "TypeError",
    "ReferenceError",
    "RangeError",
    "SyntaxError",
    "URIError",
    "EvalError",
    "eval",
    "SuppressedError",
    "DisposableStack",
    "AsyncDisposableStack",
    "Math",
    "JSON",
    "Promise",
    "AggregateError",
    "Date",
    "Set",
    "Map",
    "RegExp",
    "Symbol",
    "parseInt",
    "parseFloat",
    "isNaN",
    "isFinite",
    "Proxy",
    "WeakMap",
    "WeakSet",
    "WeakRef",
    "FinalizationRegistry",
    "Atomics",
    "SharedArrayBuffer",
    "ArrayBuffer",
    "DataView",
    "Iterator",
    "BigInt",
    "TypedArray",
    "Int8Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "Int16Array",
    "Uint16Array",
    "Int32Array",
    "Uint32Array",
    "Float32Array",
    "Float64Array",
    "BigInt64Array",
    "BigUint64Array",
    "Reflect",
    "escape",
    "unescape",
    "encodeURI",
    "decodeURI",
    "encodeURIComponent",
    "decodeURIComponent",
    // test262 宿主对象：编译期按已知全局解析，运行期由 VM 绑定（详见 bind_test262_host）。
    "$262",
];

/// 只读全局内置名：全局对象上的数据属性为 {writable:false, configurable:false}，
/// 对它们的 put 永不成功。写路径命中这些名字的全局绑定（非局部遮蔽）时编译期
/// 拦截：sloppy 静默丢弃、strict 抛 TypeError；BUILTIN_GLOBALS 内其余名属性可写
/// （writable:true），标识符写须双写全局属性（见 targets_writable_builtin）。
pub(crate) const NON_WRITABLE_GLOBAL_BUILTINS: &[&str] = &["undefined", "NaN", "Infinity"];

impl Emitter {
    /// 隐式全局写（sloppy 未声明标识符写）：把值寄存器写到全局对象可写/可枚举/
    /// 可配置数据属性（未解析引用上的 PutValue 语义）。全局对象由 VM 运行期从
    /// session 解析，不依赖 this。
    ///
    /// # 边界与前提
    /// - 仅读写登记集并集命中的寄存器调用（未声明标识符写）：未声明名谁先引用谁
    ///   登记全局槽，读侧与写侧登记同属一个全局槽，写一律须穿透到全局对象。
    ///
    /// # 副作用
    /// - 定义全局对象数据属性（可写/可枚举/可配置），属性缺失时新建。
    pub(crate) fn emit_implicit_global_write(&self, name: &str, val_reg: u32, ctx: &mut CompileCtx) {
        let idx = ctx.add_constant(Constant::String(name.to_string()));
        ctx.inst(Inst::define_global_prop_c(Operand::Reg(val_reg), idx));
    }

    /// 严格模式未声明写：发射运行期全局对象自有属性回退写（`DEFINE_GLOBAL_PROP_C_STRICT`）——
    /// 自有属性存在按 PutValue 语义更值（不可写 strict 抛 TypeError、accessor 走 Set），
    /// 绑定缺失抛 ReferenceError（未解析引用不可 put）。此前为编译期无条件抛错，
    /// 宿主顶层 var 与既有全局属性上的严格写被误抛。错误消息格式与读侧 LOAD_GLOBAL
    /// 运行期消息一致。
    ///
    /// # 副作用
    /// - 发射一条 `DEFINE_GLOBAL_PROP_C_STRICT`（ext=键常量下标、a=值寄存器）。
    pub(crate) fn emit_strict_undeclared_write(
        &self, name: &str, val_reg: u32, ctx: &mut CompileCtx,
    ) -> Result<u32, CompileError> {
        let idx = ctx.add_constant(Constant::String(name.to_string()));
        ctx.inst(Inst::define_global_prop_c_strict(Operand::Reg(val_reg), idx));
        Ok(val_reg)
    }

    /// 把脚本顶层 var/function 绑定的当前值同步写入全局对象属性，使顶层声明
    /// 可经 `globalThis` 反射（脚本环境记录的 var 绑定全局对象属性）。
    ///
    /// # 边界与前提
    /// - 仅顶层模块上下文调用。
    /// - let/const/class 不落全局对象，不得调用本函数。
    ///
    /// # 副作用
    /// - 普通脚本：定义可写/可枚举/不可配置数据属性（经顶层 `this` = 全局对象）。
    /// - eval 脚本（`is_eval_script`）：属性可配置（configurable:true），全局对象
    ///   经 session 解析——eval var 声明允许后续 redefine/delete。
    pub(crate) fn emit_global_prop_write(&self, name: &str, val_reg: u32, ctx: &mut CompileCtx) {
        let idx = ctx.add_constant(Constant::String(name.to_string()));
        if ctx.is_eval_script {
            ctx.inst(Inst::define_global_prop_c(Operand::Reg(val_reg), idx));
        } else {
            let key_reg = ctx.alloc_reg();
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
            ctx.inst(Inst::define_global_prop(Operand::This, Operand::Reg(val_reg), Operand::Reg(key_reg)));
        }
    }

    /// 顶层函数声明的全局对象属性同步写：eval 脚本走 `DEFINE_GLOBAL_FUNC_BIND_C`
    /// （CreateGlobalFunctionBinding eval 面，deletable=true，session 解析全局对象，
    /// 不依赖顶层 this——函数帧内直接 eval 的 this 不一定是全局对象）；普通脚本经
    /// 顶层 This 走 `DEFINE_GLOBAL_FUNC_BIND`（规范 CreateGlobalFunctionBinding 三臂，
    /// 声明检查由 GlobalDeclarationInstantiation（脚本顶层声明实例化）序言的
    /// `CAN_DECLARE_GLOBAL_FUNC` 段预先完成）。
    pub(crate) fn emit_global_func_bind_write(&self, name: &str, val_reg: u32, ctx: &mut CompileCtx) {
        if ctx.is_eval_script {
            let idx = ctx.add_constant(Constant::String(name.to_string()));
            ctx.inst(Inst::define_global_func_bind_c(Operand::Reg(val_reg), idx));
            return;
        }
        let idx = ctx.add_constant(Constant::String(name.to_string()));
        let key_reg = ctx.alloc_reg();
        ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
        ctx.inst(Inst::define_global_func_bind(Operand::This, Operand::Reg(val_reg), Operand::Reg(key_reg)));
    }

    /// 顶层 var 声明带初始化的全局对象属性同步：PutValue 语义——既有不可写数据
    /// 属性 strict 抛 TypeError / sloppy 静默 no-op；可写照原描述符仅更值。脚本与
    /// eval 均经 session 解析全局对象，不依赖顶层 this。
    ///
    /// # 边界与前提
    /// - 仅顶层模块上下文调用；builtin 名不走本写点（该名由
    ///   GlobalDeclarationInstantiation（脚本顶层声明实例化）序言写点处理：属性
    ///   已存在时不改动值，仅缺失时新建）。
    ///
    /// # 副作用
    /// - 更新全局对象数据属性，失败面抛 TypeError（strict 不可写）。
    pub(crate) fn emit_global_put_write(&self, name: &str, val_reg: u32, ctx: &mut CompileCtx) {
        let idx = ctx.add_constant(Constant::String(name.to_string()));
        ctx.inst(Inst::define_global_prop_c(Operand::Reg(val_reg), idx));
    }

    /// 直接 eval 脚本带调用方词法环境时的顶层声明落点：把声明值写入调用方
    /// 环境对象属性，不写全局对象。环境对象是堆上对象，声明写直接落其属性，
    /// 不经调用返回时整窗口回拷的寄存器，声明不被调用方旧值覆盖。
    ///
    /// # 边界与前提
    /// - 仅 `is_eval_script && eval_env_reg` 有值（调用方帧存在且物化出环境对象）
    ///   时调用；否则声明维持既有全局落点。
    /// - 声明初始化是 PutValue 语义：环境对象已有同名属性则更值、缺失则新建，
    ///   一律不抛 ReferenceError（声明语义不因调用方严格性翻转）。
    ///
    /// # 副作用
    /// - 指令流追加运行期 const 门与 `SET_PROP_DYNAMIC`（基对象 = 环境对象、键 = 声明名）。
    pub(crate) fn emit_eval_env_decl_write(&self, name: &str, val_reg: u32, ctx: &mut CompileCtx) -> bool {
        let Some(env_reg) = ctx.eval_env_reg() else {
            return false;
        };
        let idx = ctx.add_constant(Constant::String(name.to_string()));
        let key_reg = ctx.alloc_reg();
        ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
        // 调用方词法 const 写门：const 合成形参寄存器携名 → true 映射。名字在集内
        // 说明裸写命中调用方 const 绑定，赋值点抛 TypeError（node 的 Assignment to
        // constant variable）；映射缺失（无环境帧 / 调用方无词法绑定）查得 undefined，
        // jmp_if_false 跳过。声明写不经此门：撞调用方词法时成员探测命中已跳过环境
        // 同步，门只见赋值。
        if let Some(cmap_reg) = ctx.eval_const_reg() {
            let const_map_skip = ctx.next_label_id();
            ctx.inst(Inst::jmp_if_nullish(cmap_reg, const_map_skip));
            let const_hit_reg = ctx.alloc_reg();
            ctx.inst(Inst::new(
                OpCode::GET_PROP,
                Operand::Reg(cmap_reg),
                Operand::Reg(const_hit_reg),
                Operand::Reg(key_reg),
            ));
            let const_skip = ctx.next_label_id();
            ctx.inst(Inst::jmp_if_false(const_hit_reg, const_skip));
            let _ = self.emit_throw_error("TypeError", "Assignment to constant variable.", ctx);
            ctx.labels.set_label_pos(const_skip, ctx.insts.len());
            ctx.labels.set_label_pos(const_map_skip, ctx.insts.len());
        }
        ctx.inst(Inst::new(
            OpCode::SET_PROP_DYNAMIC,
            Operand::Reg(env_reg),
            Operand::Reg(key_reg),
            Operand::Reg(val_reg),
        ));
        // 声明 overlay 追加落点：overlay 合成形参寄存器（sloppy 语义声明落调用方
        // 变量环境，调用返回后的读取见声明值）。寄存器缺失时跳过，声明维持环境
        // 对象单落点。
        if let Some(ov_reg) = ctx.eval_overlay_reg() {
            let ov_skip = ctx.next_label_id();
            ctx.inst(Inst::jmp_if_nullish(ov_reg, ov_skip));
            ctx.inst(Inst::new(
                OpCode::SET_PROP_DYNAMIC,
                Operand::Reg(ov_reg),
                Operand::Reg(key_reg),
                Operand::Reg(val_reg),
            ));
            ctx.labels.set_label_pos(ov_skip, ctx.insts.len());
        }
        true
    }

    /// 判定名字的裸写是否落全局对象属性。
    ///
    /// 判定条件：名字在顶层 var/函数声明名集内，且当前作用域解析落在全局作用域
    /// （scope 0）。嵌套函数内的同名局部绑定遮蔽顶层绑定时，解析命中更高作用域，
    /// 判定为局部绑定，写走既有 cell/寄存器路径，不触全局对象。
    ///
    /// 收窄边界：直接 eval 携带调用方词法环境时恒判 false。顶层声明名的存储走
    /// 环境对象属性与 eval 局部绑定，不再命中全局属性臂。块级函数泄漏名不在
    /// 收窄范围内：其写回臂与 delete 判定直接读名集字段，不受本判定影响。
    pub(crate) fn is_global_tier_name(&self, ctx: &CompileCtx, name: &str) -> bool {
        if ctx.is_eval_script_with_env {
            return false;
        }
        ctx.decl.global_tier_names.contains(name) && matches!(ctx.scopes.symbols.lookup_any_binding(name), Some((_, 0)))
    }

    /// 顶层已声明 var 的裸写落到全局对象属性（顶层 var 的唯一存储）：顶层普通
    /// 脚本经 This=全局对象走 `DEFINE_GLOBAL_PROP`；顶层 eval 与嵌套函数
    /// This≠全局对象，经 session 解析走 `DEFINE_GLOBAL_PROP_C`（configurable:true；
    /// 既有 configurable:false 描述符不升级，仅更新值）。
    pub(crate) fn emit_tier_global_write(&self, name: &str, val_reg: u32, ctx: &mut CompileCtx) {
        let idx = ctx.add_constant(Constant::String(name.to_string()));
        if ctx.is_global_scope && !ctx.is_eval_script {
            let key_reg = ctx.alloc_reg();
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
            ctx.inst(Inst::define_global_prop(Operand::This, Operand::Reg(val_reg), Operand::Reg(key_reg)));
        } else {
            ctx.inst(Inst::define_global_prop_c(Operand::Reg(val_reg), idx));
        }
    }

    /// GlobalDeclarationInstantiation（脚本顶层声明实例化）序言：顶层 var 全局
    /// 属性 define-if-absent。既有属性（数据或 accessor）不改动值——
    /// CreateGlobalVarBinding 对既有数据描述符零修改（不更值）；仅属性缺失时新建。
    /// 顶层普通脚本经 This 走 `DEFINE_GLOBAL_PROP_IF_ABSENT`；eval 经
    /// KernelSession 解析全局对象走 `DEFINE_GLOBAL_PROP_C_IF_ABSENT`。
    ///
    /// # 边界与前提
    /// - 直接 eval 带调用方词法环境时序言保留：声明落点已改写环境对象属性，
    ///   全局属性不再被声明写更值，但属性本身仍创建（值 undefined）。声明前
    ///   读取经全局属性解析见 undefined（与声明落点改写前一致），声明后读取
    ///   亦见 undefined——全局属性不被声明初始化写更值是声明落点改写的预期。
    pub(crate) fn emit_global_prop_write_if_absent(&self, name: &str, val_reg: u32, ctx: &mut CompileCtx) {
        let idx = ctx.add_constant(Constant::String(name.to_string()));
        if ctx.is_eval_script {
            ctx.inst(Inst::define_global_prop_c_if_absent(Operand::Reg(val_reg), idx));
        } else {
            let key_reg = ctx.alloc_reg();
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
            ctx.inst(Inst::define_global_prop_if_absent(
                Operand::This,
                Operand::Reg(val_reg),
                Operand::Reg(key_reg),
            ));
        }
    }

    /// 规范 GlobalDeclarationInstantiation step 9（函数臂）的检查阶段：顶层函数
    /// 声明名按声明逆序逐名去重，每名发一条 `CAN_DECLARE_GLOBAL_FUNC`
    /// （CanDeclareGlobalFunction 运行期判定，撞既有不可配置非可写数据属性或
    /// 不可扩展上的缺失名抛 TypeError）。发射位必须位于 var 序言之先——
    /// 检查失败时任何绑定（含 var 序言新建属性）不得实例化。
    ///
    /// # 边界与前提
    /// - 仅普通脚本调用（`is_eval_script` 面由调用点按条件判定排除）；eval 动态
    ///   路径与 eval 三常量编译期条件开关零触碰。
    /// - `names` 为顶层函数声明名列表（声明序，由调用点经合并单趟收集）：仅
    ///   直接子级具名函数声明（生成器/异步声明同节点类型，天然覆盖）；块内函数
    ///   声明与 `export default function` 不入全局检查面。
    pub(crate) fn emit_gdi_func_decl_checks(&self, names: &[String], ctx: &mut CompileCtx) {
        let mut seen = HashSet::new();
        for name in names.iter().rev() {
            // 逆序首见即源序最后声明者（规范去重口径），重名只查一次。
            if !seen.insert(name.as_str()) {
                continue;
            }
            let idx = ctx.add_constant(Constant::String(name.clone()));
            let key_reg = ctx.alloc_reg();
            ctx.inst(Inst::load_const(Operand::Reg(key_reg), idx));
            ctx.inst(Inst::can_declare_global_func(Operand::This, Operand::Reg(key_reg)));
        }
    }

    /// 把完整程序编译为顶层模块体的 IRFunction。
    ///
    /// 调用方为 `oxide_compiler::Compiler::compile`：本函数完成 emit 半程，
    /// 随后由 `oxide_ir::lower::lower` 降为字节码。
    /// `repl_persist` 为 true 时脚本顶层 let/const 也写全局对象（REPL 跨轮次持久）；
    /// `is_eval_script` 为 true 时顶层 var/function 声明落全局属性 configurable:true。
    /// `has_env` 为 true 且是 eval 脚本时，声明单个合成形参（`@@env`）承接
    /// 调用方词法环境对象，并把该环境层预置进 with_stack，自由标识符读取经
    /// 环境对象属性优先解析（调用点物化的环境对象经实参传入）。调用方 with 链
    /// 长度（`Emitter::eval_with_chain_len`）大于 0 时另声明链合成形参
    /// （`@@with_chain`），逐元素物化进环境 cell 预置成 with 层，先于环境层
    /// 与静态回退参与自由名解析。
    /// 顶层 var 的全局对象属性在求值开始前统一创建（值 undefined），声明语句
    /// 保持赋值语义——声明语句出现之前的读取（typeof/反射/自引用）即见绑定。
    pub fn emit_program(
        &self, program: &oxide_parser::Program, repl_persist: bool, is_eval_script: bool, has_env: bool,
    ) -> Result<IRFunction, CompileError> {
        emit_debug!("emit_program: {} stmts", program.body.len());
        let mut ctx = CompileCtx::new();
        // 脚本臂带模块规范路径时（test262 script 臂等）：ctx.module_path 置位，
        // import() 的 base_dir 烤成其父目录绝对路径。路径归一为规范绝对路径，
        // 文件不存在时保留原路径（同 emit_program_module 口径）。
        if let Some(p) = &self.script_module_path {
            let canonical = std::fs::canonicalize(p)
                .map(|c| c.to_string_lossy().into_owned())
                .unwrap_or_else(|_| p.clone());
            ctx.module_path = Some(canonical);
        }
        ctx.frame_env = ctx.scopes.symbols.current_env();
        // 脚本顶层：var/function 声明需落到全局对象，let/const/class 不进全局。
        ctx.is_global_scope = true;
        ctx.repl_persist = repl_persist;
        ctx.is_eval_script = is_eval_script;
        // 直接/间接调用形态标记：动态编译入口对直接形态在指令序言终结符之后插入
        // 带标签空语句 `oxide_eval_direct:;`（严格指令之后、用户体之前，不添新行）。
        // 标记完成值为空，不改变 eval 完成值。只扫头部：首语句即标记，或首语句为
        // 指令（字符串表达式）且次语句为标记；用户体自身的同名标签不计。直接形态的
        // Annex B 块函数泄漏名免撞词法检查（与调用方词法绑定共享绑定），间接形态照常。
        let is_direct_marker = |stmt: &Statement| matches!(stmt, Statement::LabeledStatement(ls) if ls.label.name.as_str() == oxide_bytecode::opcode::EVAL_DIRECT_MARKER);
        // 标记置于指令序言之后（动态编译入口扫描序言后插入）：首个非字符串表达式
        // 语句即标记候选；全串皆字符串表达式（无标记）判否。
        let eval_direct = is_eval_script
            && program
                .body
                .iter()
                .position(|stmt| !matches!(stmt, Statement::ExpressionStatement(e) if matches!(e.expression, Expression::StringLiteral(_))))
                .and_then(|idx| program.body.get(idx))
                .is_some_and(is_direct_marker);
        // 派生构造器（含其实例字段初始化器）内的直接 eval：eval 帧放行 super 属性读。
        // 运行期 home object 经调用方帧 callee 继承（见 create_dynamic_script），super()
        // 调用在 eval 帧仍为 SyntaxError（eval 非构造器体词法位置）。
        if is_eval_script && self.eval_super_derived {
            ctx.in_derived_constructor = true;
        }
        // eval 起源随嵌套函数继承，供 delete 分类判定 eval 顶层可删名；与
        // `is_eval_script` 区分——后者只标识当前顶层程序，传播会误改全局写点。
        ctx.is_eval_origin = is_eval_script;
        // 宿主脚本根：顶层词法绑定落全局词法镜像，嵌套函数继承词法名据此
        // 回退镜像路径（eval 脚本与动态编译的顶层词法无镜像存储）。
        ctx.global_lexical_root = !is_eval_script;
        ctx.source_encoded = self.source_encoded;
        // 脚本顶层严格模式由源码 "use strict" directive 决定（嵌套函数经父 ctx 继承）。
        // 形态标记置于指令序言之后，指令序言完整保留，解析期严格检查不受标记影响。
        ctx.is_strict = program.has_use_strict_directive();
        // 环境通道所属 eval 帧的严格性：驻留名写回判定看本帧（严格 eval 帧的 var
        // 绑定是局部的不写回；sloppy eval 帧内的严格嵌套闭包仍写回）。
        ctx.eval_env_frame_strict = ctx.is_strict;
        // 直接 eval 且带调用方词法环境：声明合成形参并把环境层预置进 with_stack。
        // 预置深度取 0（程序顶层，任何用户声明都在其内）：自由标识符一律先查
        // 环境对象属性，未命中回退 eval 自身声明与全局（回退顺序复核结论）。
        // 环境层与链层的压栈序由链内标记决定（[`CompileCtx::eval_env_outermost`]）：
        // 调用点 with 栈最内层为帧自有 with 语句时，调用方物化把环境对象包裹进链
        // 数组 0 号槽（最外）、块对象入末槽（最内），本帧不另推独立环境层，链预置
        // 按数组序逐层压栈：块对象最后压入（最内），自由名解析先查块对象再查链层
        // 最后查环境对象，与 node 的块环境在 with 对象之内、with 对象在函数环境
        // 之内一致。继承层（Upvalue 或物化深度 0）时环境对象独立物化，最后压入
        // （最内层），解析由内向外先查环境对象再查链层。嵌套打包跳过环境对象
        // （环境实参自载）。预置指令发在程序头部，读取的寄存器由压帧实参拷贝
        // 写入，恒良定义。
        let env_first = is_eval_script && has_env && self.eval_chain_inner;
        if env_first {
            // 链内形态：环境对象经链数组 0 号槽承载（调用方包裹），本帧只声明
            // 合成形参不推独立环境层；eval_env_outermost 置真供嵌套打包跳过
            // 0 号元素（环境对象由合成形参寄存器承载）。
            ctx.eval_env_outermost = true;
            ctx.is_eval_script_with_env = true;
            ctx.eval_env_param = Some(crate::EVAL_ENV_PARAM_NAME.to_string());
            self.declare_eval_env_param(&mut ctx)?;
            // 链式帧另分配 @@env 专用环境 cell：环境对象占链数组 0 号槽、
            // 帧无独立环境层，嵌套帧注入的 upvalue 需要一个帧内 cell 来源。
            // 程序头部把合成形参寄存器的环境对象初始化进该 cell。
            let env_cell = ctx.alloc_cell_idx();
            let env_reg = ctx.eval_env_reg().expect("链式 eval 帧环境合成形参寄存器须已声明");
            ctx.eval_env_cell = Some(env_cell);
            ctx.inst(Inst::new(
                OpCode::MAKE_CELL_FRESH,
                Operand::Reg(env_reg),
                Operand::Imm(env_cell as u16),
                Operand::None,
            ));
        }
        // 辅助合成形参（lex/nodel/const/overlay）恒 4-7 号：带环境的直接 eval 在 3 号
        // 放 meta 数组寄存器，帧头从 meta 解包 lex/nodel/const/overlay 进四个辅助寄存器，
        // 声明四个绑定与入口 cell（嵌套帧经 upvalue 捕获 cell 来源），0 号是调用
        // 结果槽、1 号环境、2 号链、3 号 meta，预留起点抬到 8 并把 next_reg 顶到 8，
        // 寄存器分配从 8 号起发放，不与 0-7 号形参槽及内置镜像槽相撞。声明先于链预置：
        // 预置循环的临时寄存器从 8 号起分配。
        if is_eval_script && has_env {
            ctx.reserved_reg_start = ctx.reserved_reg_start.max(8);
            ctx.reserve_reg(7);
            self.unpack_eval_meta_aux(&mut ctx)?;
            self.declare_eval_aux_params(&mut ctx)?;
        }
        if is_eval_script && self.eval_with_chain_len > 0 {
            ctx.eval_with_chain_param = Some(crate::EVAL_WITH_CHAIN_PARAM_NAME.to_string());
            self.declare_eval_with_chain_param(&mut ctx)?;
            // 链合成形参占 2 号寄存器（0 号结果槽、1 号环境槽）。带环境形态
            // reserve_reg(6) 已覆盖；仅带链无环境（顶层直接 eval）时补预留 0-2 号，
            // 寄存器分配从 3 号起发放，链预置的 idx/obj 临时寄存器不与链形参相撞。
            if !has_env {
                ctx.reserve_reg(2);
            }
            let arr_reg = ctx.eval_with_chain_reg().expect("eval 帧 with 链合成形参寄存器须已声明");
            for i in 0..self.eval_with_chain_len {
                let idx_const = ctx.add_constant(Constant::Int(i as i32));
                let idx_reg = ctx.alloc_reg();
                ctx.inst(Inst::load_const(Operand::Reg(idx_reg), idx_const));
                let obj_reg = ctx.alloc_reg();
                ctx.inst(Inst::new(
                    OpCode::GET_PROP,
                    Operand::Reg(arr_reg),
                    Operand::Reg(obj_reg),
                    Operand::Reg(idx_reg),
                ));
                let cell_idx = ctx.alloc_cell_idx();
                ctx.inst(Inst::new(
                    OpCode::MAKE_CELL_FRESH,
                    Operand::Reg(obj_reg),
                    Operand::Imm(cell_idx as u16),
                    Operand::None,
                ));
                // 链层深度记 0：eval 帧顶层声明（作用域 0）即自身声明层，判定门
                // 据此把声明判为内部绑定，不被链对象遮蔽（宿主形态 with 体是块
                // 语句，let 下标至少 1，天然免疫，两形态判定语义由此对齐）。
                ctx.push_with(obj_reg, cell_idx, 0);
            }
        }
        // 环境层最后压入（最内层，链内标记为假时）：自由名解析先查调用方词法快照
        // （环境层），再查链层，最后静态回退。
        if !env_first && is_eval_script && has_env {
            ctx.is_eval_script_with_env = true;
            ctx.eval_env_param = Some(crate::EVAL_ENV_PARAM_NAME.to_string());
            self.declare_eval_env_param(&mut ctx)?;
            let env_cell = ctx.alloc_cell_idx();
            let env_reg = ctx.eval_env_reg().expect("eval 环境层合成形参绑定已声明");
            ctx.push_with(env_reg, env_cell, ctx.scopes.symbols.scopes.len());
            ctx.eval_env_cell = Some(env_cell);
            ctx.inst(Inst::new(
                OpCode::MAKE_CELL_FRESH,
                Operand::Reg(env_reg),
                Operand::Imm(env_cell as u16),
                Operand::None,
            ));
        }

        // 程序作用域八个名字面单趟收集（程序无形参，param_names 传空）：
        // GDI 检查 / eval 门禁 / builtin 排除 / 块函数 / own 绑定 / tier 名集 /
        // 入口实例化各调用点共用此结果。程序帧的顶层绑定归全局环境。
        let scope_names = collect_fn_scope_names(&[], &program.body, EnvKind::Global);

        // eval 代码顶层函数声明撞不可写全局内置（三常量的全局绑定在任何符合规范的
        // 实现中均不可配置，声明实例化无法建立全局绑定）：规范在建立全局 var 绑定
        // 之前抛 TypeError（step 8 的 abrupt 先于绑定实例化），故 throw 发为程序首
        // 指令，其后预声明/序言/声明发射均不可达（寄存器保持良定义，运行期零开销）。
        // 严格 eval 代码函数声明绑定 eval 自身 lexical 环境、不触全局、不抛，门禁
        // 随 !is_strict 关闭，其写点抑制在声明发射处。
        if ctx.is_eval_script && !ctx.is_strict {
            for name in &scope_names.top_level_function_names_ordered {
                if NON_WRITABLE_GLOBAL_BUILTINS.contains(&name.as_str()) {
                    let _ = self.emit_throw_error(
                        "TypeError",
                        &format!("Cannot declare function '{name}': global property is not configurable"),
                        &mut ctx,
                    )?;
                    break;
                }
            }
        }

        // sloppy eval 声明实例化 HasLexicalDeclaration 检查，按是否带调用方词法环境拆两臂：
        // 不带环境（间接 eval 与顶层直接 eval）查全局词法镜像自有属性（顶层 let/const/
        // class 真源），每名一条 CHECK_VAR_LEX_COLLISION；带环境（函数帧直接 eval）查
        // meta[1] 词法名集数组（调用方帧词法绑定的物化快照，eval 帧解包进合成形参槽），
        // 每名一条 CHECK_VAR_LEX_COLLISION_ENV。全局词法环境是运行期结构（取决于已执行过
        // 哪些脚本），检查发为运行期指令。发射点先于 GDI 序言与声明实例化，抛错时任何
        // 绑定都不创建。严格 eval 无撞词法检查（规范 strict 臂不做 HasLexicalDeclaration），
        // 两臂同跳过。
        if ctx.is_eval_script && !ctx.is_strict {
            let mut collision_names: Vec<String> = scope_names.var_binding_names.iter().cloned().collect();
            collision_names.extend(scope_names.top_level_function_names.iter().cloned());
            // 块级函数名并入：sloppy 下未被抑制的块级函数声明按 Annex B 泄漏进 eval
            // var 环境，与 var/函数声明同受撞词法检查。抑制面与泄漏门控同源
            // （block_fn_suppressed：词法与形参名），被抑制的名不建 var 绑定，不检查。
            // 直接调用形态豁免：泄漏名走 Annex B.3.3.3 的 bindingExists 共享循环，
            // 撞调用方词法绑定时不抛（读取与写入都命中既有绑定）；仅间接调用的
            // 泄漏名（varEnv 为全局环境记录）撞全局词法声明仍抛。
            if !eval_direct {
                for name in &scope_names.block_function_names {
                    if !scope_names.block_fn_suppressed.contains(name) {
                        collision_names.push(name.clone());
                    }
                }
            }
            // HashSet 迭代序带随机种子，排序去重后检查发射序跨进程稳定。
            collision_names.sort();
            collision_names.dedup();
            // 带环境臂的扫描素材是 lex 合成形参寄存器（上方声明预置，恒存在）。
            let lex_reg = if ctx.is_eval_script_with_env {
                Some(ctx.eval_lex_reg().expect("带环境的 eval 帧 lex 合成形参寄存器须已声明"))
            } else {
                None
            };
            for name in &collision_names {
                let key_idx = ctx.add_constant(Constant::String(name.clone()));
                match lex_reg {
                    Some(reg) => ctx.inst(Inst::check_var_lex_collision_env(reg, key_idx)),
                    None => ctx.inst(Inst::check_var_lex_collision(key_idx)),
                }
            }
        }

        // GDI step 9 函数臂检查阶段（运行期，先于任何绑定实例化）：普通脚本
        // 顶层函数声明撞既有不可配置全局属性抛 TypeError，sloppy/strict 同形。
        // eval 面零触碰：静态三常量面由上方 eval 三常量编译期门禁拦，动态臂另归口。
        if !ctx.is_eval_script {
            self.emit_gdi_func_decl_checks(&scope_names.top_level_function_names_ordered, &mut ctx);
        }

        self.predeclare_function_declarations(&program.body, &mut ctx);

        // 预注册 builtin 引用（先于任何临时寄存器），builtin 槽不进入临时寄存器池。
        // 顶层词法声明名（let/const/class）排除登记：词法绑定遮蔽同名全局属性，
        // 镜像占位先建会与词法预声明撞 scope 0 致合法遮蔽形被编译期误拒。
        let lexical_excluded = scope_names.direct_lexical_names.clone();
        self.pre_register_builtin_references(&program.body, &lexical_excluded, &mut ctx);

        // 预声明顶层 `var` 名，使首个 sub-pass 中提升的函数声明能解析外层 var。
        self.predeclare_var_declarations(&program.body, &mut ctx);

        // 预声明顶层 `let`/`const`/`class`（未初始化 TDZ 占位）。
        self.predeclare_lexical_declarations(&program.body, &mut ctx)?;

        // 顶层块级函数名按 sloppy 模式下与浏览器/web 实现惯例兼容的行为处理
        // （块级函数声明建外层 var 绑定并求值写回；sloppy eval 代码同走
        // Annex B.3.3.3，其名并入 eval 的 var 环境）：实例化 var 绑定
        // （新建 var 槽；顶层只读三常量名不可声明不建）、并入顶层 var 名集
        // （裸读/写路由全局对象属性）、GlobalDeclarationInstantiation 序言建属性
        // （define-if-absent，既有属性不改动值）。strict 代码不建。非 eval 按位置
        // 口径：全部位置被词法压掉的名不建承载（与门控/写回同源）；eval 依扁平
        // 抑制集。
        let mut block_fn_names: Vec<String> = Vec::new();
        if !ctx.is_strict {
            ctx.decl.block_fn_suppressed = scope_names.block_fn_suppressed.clone();
            ctx.decl.unsuppressed_block_fn_positions = collect_unsuppressed_block_fn_positions(&program.body);
            block_fn_names = scope_names.block_function_names.clone();
            for name in &block_fn_names {
                let carrier_ok = if ctx.is_eval_script {
                    !ctx.decl.block_fn_suppressed.contains(name)
                } else {
                    ctx.decl.unsuppressed_block_fn_positions.contains(name)
                };
                if carrier_ok && !CompileCtx::is_non_writable_global_builtin(name) {
                    self.predeclare_var_name(name, &mut ctx);
                }
            }
        }

        // 带环境的 eval 帧入口为泄漏块函数名补调用方变量环境绑定。规范
        // B.3.3.3 步骤 a.ii：varEnv 非全局环境记录时，名字不在声明集内且
        // HasBinding 为假则 CreateMutableBinding + InitializeBinding(undefined)。
        // 调用方已有同名绑定（形参或外层 var）时 HasBinding 为真，不动其值。
        // 随后用环境对象值初始化 eval var 槽：调用方有绑定见其值，无则见
        // undefined，静态读（eval 槽）即见正确初值。WITH_HAS 判定与
        // SET_PROP_DYNAMIC / GET_PROP_DYNAMIC 配对，与 emit_with_dynamic_write
        // 的判定分支相同。
        if ctx.is_eval_script_with_env {
            let env_reg = ctx.eval_env_reg();
            for name in &scope_names.var_binding_names {
                let Some(env_reg) = env_reg else { continue };
                if let Some(slot_reg) = ctx.scopes.symbols.lookup_any(name) {
                    let key_idx = ctx.add_constant(Constant::String(name.clone()));
                    let key_reg = ctx.alloc_reg();
                    ctx.inst(Inst::load_const(Operand::Reg(key_reg), key_idx));
                    ctx.inst(Inst::new(
                        OpCode::GET_PROP_DYNAMIC,
                        Operand::Reg(env_reg),
                        Operand::Reg(key_reg),
                        Operand::Reg(slot_reg),
                    ));
                }
            }
            for name in &block_fn_names {
                if ctx.decl.block_fn_suppressed.contains(name) || CompileCtx::is_non_writable_global_builtin(name) {
                    continue;
                }
                let Some(env_reg) = env_reg else { continue };
                let (key_reg, has_reg, _obj_reg) = self.emit_with_has(name, &mut ctx);
                let end_label = ctx.next_label_id();
                // 调用方已有绑定（HasBinding 真）：保留其值，不置 undefined。
                ctx.inst(Inst::jmp_if_true(has_reg, end_label));
                let undef_reg = self.emit_undefined(&mut ctx);
                ctx.inst(Inst::new(
                    OpCode::SET_PROP_DYNAMIC,
                    Operand::Reg(env_reg),
                    Operand::Reg(key_reg),
                    Operand::Reg(undef_reg),
                ));
                // overlay 同步写 undefined：调用返回后的自由读经 overlay 命中（overlay
                // 以调用方变量环境身份压 with 栈）。只写环境对象不写 overlay，调用方读
                // 漏掉该名（环境对象不是调用返回后的读取落点）。overlay 寄存器缺失时
                // 跳过，环境对象维持单落点。
                if let Some(ov_reg) = ctx.eval_overlay_reg() {
                    let ov_skip = ctx.next_label_id();
                    ctx.inst(Inst::jmp_if_nullish(ov_reg, ov_skip));
                    ctx.inst(Inst::new(
                        OpCode::SET_PROP_DYNAMIC,
                        Operand::Reg(ov_reg),
                        Operand::Reg(key_reg),
                        Operand::Reg(undef_reg),
                    ));
                    ctx.labels.set_label_pos(ov_skip, ctx.insts.len());
                }
                ctx.labels.set_label_pos(end_label, ctx.insts.len());
                // eval var 槽用环境对象值初始化：调用方有绑定见其值，无则 undefined。
                if let Some(slot_reg) = ctx.scopes.symbols.lookup_any(name) {
                    ctx.inst(Inst::new(
                        OpCode::GET_PROP_DYNAMIC,
                        Operand::Reg(env_reg),
                        Operand::Reg(key_reg),
                        Operand::Reg(slot_reg),
                    ));
                }
            }
        }

        // 闭包捕获分析（AST 级，emit 前确定）
        ctx.bindings.own_bindings = scope_names.own_binding_names.clone();
        // 顶层已声明名（全局对象属性为唯一存储）：裸读走全局对象属性、裸写走感知
        // 全局对象属性描述符的写，不落引擎侧镜像副本——从捕获集剔除，使嵌套函数经
        // 继承 scope 0 直连全局。
        // 集 = 顶层 var 名 ∪ 顶层函数声明名：函数值是编译闭包，编译期不可得，
        // 其全局对象属性值由首个 sub-pass（`emit_program` 顶层的内部阶段划分：先
        // 声明实例化、后用户代码发射）以真闭包建立，先于任何用户代码。
        // 仅在此顶层调用点过滤：嵌套函数的局部同名遮蔽是独立绑定，其调用点不过滤。
        let var_names = scope_names.var_binding_names.clone();
        // 直接 eval 携带调用方词法环境时，顶层 var 名与顶层函数声明名不并入
        // tier 名集：声明存储走环境对象属性与 eval 局部绑定，不命中全局属性臂。
        // 严格 eval 同形：var/函数声明绑定 eval 自身声明式环境（局部绑定，调用返回
        // 即弃），不落全局对象——tier 名集置空，裸读写走局部寄存器/cell 路径。
        let mut tier_names = if ctx.is_eval_script_with_env || (ctx.is_eval_script && ctx.is_strict) {
            HashSet::new()
        } else {
            let mut names = var_names.clone();
            names.extend(scope_names.top_level_function_names.iter().cloned());
            names
        };
        // 块级函数泄漏名并入：求值期写回与块入口头写同走全局对象属性（全局对象
        // 属性为唯一存储）。泄漏名不在收窄范围内，照常并入。带环境的 eval 例外：
        // 泄漏名落调用方变量环境（环境对象），不并入 tier 名集——tier 语义是全局
        // 对象属性唯一存储，并入会使泄漏名被捕获集剔除而不建 cell，嵌套闭包写
        // 落环境对象后 eval 帧静态读见声明旧值。
        if !ctx.is_eval_script_with_env {
            for name in &block_fn_names {
                if !ctx.decl.block_fn_suppressed.contains(name) && !CompileCtx::is_non_writable_global_builtin(name) {
                    tier_names.insert(name.clone());
                }
            }
        }
        // eval 自身的声明名集：声明落 eval 帧本地绑定。严格 eval 落自身声明式
        // 环境（读写不触全局对象）；sloppy 带环境 eval 落环境对象与 overlay。
        // 名集 = 顶层 var 名 ∪ 顶层函数声明名。
        if ctx.is_eval_script {
            let mut local_names = var_names.clone();
            local_names.extend(scope_names.top_level_function_names.iter().cloned());
            ctx.decl.eval_local_var_names = local_names;
        }
        ctx.decl.global_tier_names = tier_names;
        // 合成 cell 错位：环境层背书 cell 与链预置 cell（及此前任何预声明 cell）
        // 占据低段索引，捕获分析的名字排序索引从 0 起重算，两者原位相撞——入口
        // TDZ 占位与声明写会覆掉链/环境 cell 现值。捕获名 cell 整体错位到合成段
        // 之上，计数器同步抬升，后续追加索引不与两段重叠。
        let synthetic_cells = ctx.bindings.next_cell_idx;
        // 捕获扫描环境上下文：程序帧归全局环境，父链读编译上下文环境描述。
        let capture_env = CaptureEnv::from_ctx(&ctx, EnvKind::Global);
        let captured = collect_captured_bindings(&capture_env, &program.body, &[], &ctx.bindings.own_bindings);
        // eval 可见名并入：嵌套直接 eval 点可见的顶层名建 cell（eval 字符串对 AST
        // 分析不透明，仅被 eval 引用的名字不进静态捕获集）。块级声明名一并纳入
        // 自身层（与函数帧/模块帧同规则）：块级词法名建 cell 后物化按运行期初始化
        // 态判定，提升编译的嵌套帧不再因编译期未初始化标志误落 TDZ 哨兵。
        // 自身层按环境描述构造：帧环境绑定携带环境归属，块级名补块环境种类。
        let eval_own_layer = own_layer_from_envs(&ctx.bindings.own_bindings, &scope_names, capture_env.frame);
        let eval_prescan = collect_eval_prescan(capture_env, &eval_own_layer, &program.body);
        let captured = merge_injected_capture_names(captured, &eval_prescan.own_at_nested);
        ctx.set_captured_bindings(captured);
        if synthetic_cells > 0 {
            for idx in ctx.bindings.captured_bindings.values_mut() {
                *idx = idx.saturating_add(synthetic_cells);
            }
            ctx.bindings.next_cell_idx = ctx.bindings.next_cell_idx.saturating_add(synthetic_cells);
        }
        // 帧入口预置 eval overlay cell：含直接 eval 调用点的脚本帧在指令流最前段
        // 把空 overlay 对象放进保留 cell，消费端不受调用点被分支跳转跳过的影响。
        if !eval_prescan.site_decls.is_empty() {
            self.emit_eval_overlay_cell_init(&mut ctx);
        }
        // 顶层 tier 名（顶层 var/函数）的全局对象属性是唯一存储，从捕获集剔除；
        // 被同名块级绑定（catch 参数 / 块级 let/const）遮蔽时保留，使块级绑定能
        // 追加新索引供闭包捕获（顶层 var 本身不建 cell，回填与解析点均跳过）。
        let block_level_names = scope_names.block_level_decl_names.clone();
        ctx.bindings
            .captured_bindings
            .retain(|n, _| !ctx.decl.global_tier_names.contains(n) || block_level_names.contains(n));
        // 顶层函数级绑定 cell 索引回填：预声明已完成，绑定已齐。
        ctx.backfill_captured_cell_idxs();

        // 顶层 var 入口实例化：被捕获的 var 名统一 MAKE_CELL(undefined)，使 var
        // 声明语句执行前创建的闭包读取到 undefined（脚本 GlobalDeclarationInstantiation
        // 语义），而非占位 cell 的 TDZ 误报。声明语句的 MAKE_CELL 覆盖此初值。
        // 名集保持 var-only：函数声明名从不入捕获集（tier 剔除），无需入口 cell。
        // tier 名（全局对象属性为唯一存储）不建入口 cell。
        // 泄漏块函数名并入：其承载 cell（eval var 绑定 cell）入口初始化 undefined。
        // switch 形 case 未执行时声明写回整体跳过，承载 cell 若不由入口初始化则停在
        // TDZ 占位，声明前的嵌套写与调用方读均撞 TDZ。非 eval 上下文泄漏名属 tier
        // 名集，经下方过滤排除，不受影响。
        let mut entry_cell_names: Vec<String> = var_names.into_iter().collect();
        entry_cell_names.extend(
            block_fn_names
                .iter()
                .filter(|n| !ctx.decl.block_fn_suppressed.contains(*n))
                .cloned(),
        );
        entry_cell_names.sort();
        entry_cell_names.dedup();
        let mut var_names: Vec<String> = entry_cell_names
            .into_iter()
            .filter(|n| ctx.bindings.captured_bindings.contains_key(n) && !ctx.decl.global_tier_names.contains(n))
            .collect();
        // HashSet 迭代序带随机种子，排序后入口 MAKE_CELL 发射序跨进程稳定。
        var_names.sort();
        if !var_names.is_empty() {
            let undef_reg = self.emit_undefined(&mut ctx);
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

        // 被捕获顶层词法（let/const/class）入口 TDZ 占位 cell：声明语句执行前
        // 创建的闭包指向此未初始化 cell，声明前读写经运行时抛真 TDZ；声明语句
        // 的 MAKE_CELL 按占位更新语义原位翻转为已初始化。名集取捕获集交集
        // （直接子级词法名，块级名不提升到顶层），排序保证发射序跨进程稳定。
        let mut lex_names: Vec<String> = scope_names
            .direct_lexical_names
            .iter()
            .filter(|n| ctx.bindings.captured_bindings.contains_key(*n))
            .cloned()
            .collect();
        lex_names.sort();
        if !lex_names.is_empty() {
            let undef_reg = self.emit_undefined(&mut ctx);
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

        // 全局声明实例化序言：脚本求值前为顶层 var 名创建全局对象属性（值 undefined），
        // 使声明语句执行前的读取（typeof、反射、自引用）可经全局对象见绑定。
        // 顶层函数声明名不进序言：函数值是编译闭包，编译期不可得，其全局对象属性值
        // 由首个 sub-pass 的声明写以真闭包建立，先于任何用户代码（首个 sub-pass 仅发
        // 函数声明），无 undefined 读窗口。
        // CreateGlobalVarBinding 对既有属性不改动值：define-if-absent 只在属性缺失时
        // 新建，可写/不可写/可配置既有属性（含值）一律保留。内置名的全局属性
        // 运行期预存（session 绑定）：缺失分支写入值取内置名镜像槽（本轮求值开始前
        // 把全局属性值预载进固定寄存器槽），既有属性不改动值，值幂等保留。
        // 序言名集 = 顶层 var 名 ∪ 顶层块级函数泄漏名（sloppy 模式浏览器兼容行为的
        // 外层绑定同样在求值前实例化，同走 define-if-absent）。
        // 带环境的 eval：泄漏块函数名与顶层 var 名都属调用方变量环境（环境对象），
        // 不建全局对象属性，序言整体跳过；var 声明在声明点经 emit_eval_env_decl_write
        // 写回调用方变量环境。
        let mut gdi_var_names: Vec<String> = Vec::new();
        if !ctx.is_eval_script_with_env {
            gdi_var_names.extend(scope_names.var_binding_names.iter().cloned());
            gdi_var_names.extend(
                block_fn_names
                    .iter()
                    .filter(|n| {
                        !ctx.decl.block_fn_suppressed.contains(*n) && !CompileCtx::is_non_writable_global_builtin(n)
                    })
                    .cloned(),
            );
        }
        // HashSet 迭代序带随机种子，排序后 GDI 序言与内置镜像槽分配序跨进程稳定。
        gdi_var_names.sort();
        // 严格 eval 的 var 绑定是局部的（eval 自身声明式环境），无需全局对象属性，
        // GDI 序言跳过；带环境的 eval 名集为空，同样跳过；
        // 无环境的 sloppy eval 与普通脚本照常建属性。
        if !(ctx.is_eval_script && ctx.is_strict) && !gdi_var_names.is_empty() {
            let undef_reg = self.emit_undefined(&mut ctx);
            for name in &gdi_var_names {
                let value_reg = if CompileCtx::is_known_builtin(name) {
                    // 内置名镜像槽未预登记时（解构 pattern 名等）就地登记，本轮求值
                    // 开始前预载全局属性值。
                    ctx.lookup_or_builtin(name).unwrap_or(undef_reg)
                } else {
                    undef_reg
                };
                self.emit_global_prop_write_if_absent(name, value_reg, &mut ctx);
            }
        }

        // 首个 sub-pass：发函数声明（hoisting），保证任何代码运行前函数对象已就绪。
        // 提升 sub-pass 标志置位：声明点据此区分顶层函数声明（名绑定恒不可写）
        // 与块级函数声明（Annex B.3.3 块绑定为可变 var 绑定）。
        ctx.decl.in_hoisting_subpass = true;
        for stmt in &program.body {
            if matches!(stmt, Statement::FunctionDeclaration(_)) {
                self.emit_statement(stmt, &mut ctx)?;
            }
        }
        ctx.decl.in_hoisting_subpass = false;

        // 第二个 sub-pass：发其余所有语句。
        let mut last_result: Option<u32> = None;
        // 程序体语句列表帧：每条非空语句记最后非空值寄存器，嵌套标签出口寄存器
        // 初值与 break 携值解析据此取程序体累积值。
        ctx.push_completion_list();
        // directive 序言是 AST 独立字段（顶格字符串字面量，不在 body）：作为语句
        // 序列的头前缀按源序先于 body 发射。完成值即字符串值本身，参与"最后非空
        // 完成值"收敛；严格模式标志由 has_use_strict_directive 独立处理，此处不涉。
        for dir in &program.directives {
            let r = self.emit_string_literal_expression(&dir.expression, &mut ctx)?;
            last_result = Some(r);
            ctx.set_completion_last(r);
        }
        for stmt in &program.body {
            if matches!(stmt, Statement::FunctionDeclaration(_)) {
                continue; // Already emitted above
            }
            // 空完成值语句（变量/函数等声明）不覆写此前结果：保留最后一个非空
            // 完成值，与函数体 emit_body_stmts 的收敛口径一致。
            if let Some(r) = self.emit_statement(stmt, &mut ctx)? {
                last_result = Some(r);
                ctx.set_completion_last(r);
            }
        }
        ctx.pop_completion_list();
        if let Some(r) = last_result {
            ctx.inst(Inst::new(OpCode::LOAD_VAR, Operand::None, Operand::Reg(r), Operand::None));
        } else {
            let undef_idx = ctx.add_constant(Constant::Undefined);
            ctx.inst(Inst::load_const(Operand::None, undef_idx));
        }
        ctx.inst(Inst::new(OpCode::HALT, Operand::None, Operand::None, Operand::None));

        let ir = ctx.assemble_ir(
            oxide_ir::ParamLayout {
                // 带合成形参的 eval 帧：0 号是调用结果槽，形参从 1 号起（param_base=1）。
                // 顶层模块无父函数时 base 不含父函数槽偏移。
                base: if ctx.is_eval_script_with_env || ctx.eval_with_chain_param.is_some() {
                    1
                } else {
                    0
                },
                // 合成形参使 count 覆盖到最远形参位：带环境的直接 eval 声明七个合成槽
                // （环境、链、meta、lex、nodel、const、overlay），压帧实参拷贝按 count
                // 复制实参域写入 1-7 号寄存器（base=1，调用方只传环境/链/meta 三值，
                // 4-7 号补 undefined 后由帧头从 meta 解包覆盖）。count 同时让 regalloc
                // 恒等预着色 1-7 号物理槽，运行期按固定物理号读取的探针（删除保护容器
                // 等）不受重排。仅带链无环境（顶层直接 eval，调用方帧不存在）时链占
                // 2 号、count 2（1 号补 undefined）。间接形态无合成形参，count 0。
                count: if ctx.is_eval_script_with_env {
                    7
                } else if ctx.eval_with_chain_param.is_some() {
                    2
                } else {
                    0
                },
            },
            None,
        );
        Ok(ir)
    }

    /// 直接 eval 脚本的合成形参声明：登记单个绑定 `@@env`，1 号寄存器是环境槽
    /// （压帧实参拷贝的写入目标）。不发指令：环境对象在压帧时经实参拷贝写入
    /// 环境槽；间接调用形态不携带环境对象，实参域为空，压帧补 undefined 已覆盖，
    /// 寄存器恒良定义。
    ///
    /// # 步骤
    /// 1. 符号表作用域 0 登记绑定（已初始化，非词法，不占捕获集）。
    /// 2. 无指令发射：环境对象在压帧时经实参拷贝写入形参寄存器。
    ///
    /// # 边界与前提
    /// - 仅 `is_eval_script && has_env` 路径调用；调用方帧不存在时环境对象
    ///   恒 undefined，不接收（`has_env` 为 false）。
    /// - 合成形参不进捕获集与 tier 名集，用户代码与物化发射器均不可见。
    ///
    /// # 副作用
    /// - 符号表多一条绑定；不发射指令。
    fn declare_eval_env_param(&self, ctx: &mut CompileCtx) -> Result<(), CompileError> {
        let name = ctx.eval_env_param.as_deref().expect("合成形参名已置位");
        ctx.scopes.symbols.declare_initialized(name, 1, VariableDeclarationKind::Var)?;
        Ok(())
    }

    /// 帧头从 meta 数组解包辅助容器：meta 在 3 号寄存器，承载
    /// `[marker, lex, nodel, const, overlay]`。把 meta[1..5] 解包进 4-7 号辅助寄存器
    /// （lex/nodel/const/overlay），供 [`Emitter::declare_eval_aux_params`] 登记绑定与
    /// 入口 cell。marker（meta[0]）是占位，帧内不消费。
    ///
    /// # 步骤
    /// 1. 逐辅助容器发一条 GET_PROP：键常量 = meta 下标（1-4），目标 = 辅助寄存器。
    ///
    /// # 副作用
    /// - 指令流追加四条 GET_PROP（临时下标寄存器从 next_reg 起分配，不与 4-7 号相撞）。
    fn unpack_eval_meta_aux(&self, ctx: &mut CompileCtx) -> Result<(), CompileError> {
        let meta_reg = 3u32;
        for (slot, reg) in [(1u32, 4u32), (2, 5), (3, 6), (4, 7)] {
            let idx_const = ctx.add_constant(Constant::Int(slot as i32));
            let idx_reg = ctx.alloc_reg();
            ctx.inst(Inst::load_const(Operand::Reg(idx_reg), idx_const));
            ctx.inst(Inst::new(
                OpCode::GET_PROP,
                Operand::Reg(meta_reg),
                Operand::Reg(reg),
                Operand::Reg(idx_reg),
            ));
        }
        Ok(())
    }

    /// 声明四个辅助合成形参（lex 4 号、nodel 5 号、const 6 号、overlay 7 号）
    /// 并各分配一个入口 cell：MAKE_CELL_FRESH 把形参寄存器的值放进 cell，
    /// 嵌套帧经 upvalue 捕获时以 cell 为来源。0 号是调用结果槽，1 号环境，
    /// 2 号链，3 号 meta（[`Emitter::unpack_eval_meta_aux`] 已解包进 4-7 号）。
    ///
    /// # 步骤
    /// 1. 符号表作用域 0 依次登记四个绑定（已初始化，非词法）。
    /// 2. 每个形参分配 cell 并发 MAKE_CELL_FRESH（程序头部，解包之后）。
    ///
    /// # 副作用
    /// - 符号表多四条绑定；四个 cell 置位；指令流追加四条 MAKE_CELL_FRESH。
    fn declare_eval_aux_params(&self, ctx: &mut CompileCtx) -> Result<(), CompileError> {
        // 逐形参展开：登记绑定、分配 cell、MAKE_CELL_FRESH 入 cell。
        macro_rules! declare_aux {
            ($name:expr, $reg:expr, $slot:expr) => {{
                ctx.scopes
                    .symbols
                    .declare_initialized($name, $reg, VariableDeclarationKind::Var)?;
                let cell_idx = ctx.alloc_cell_idx();
                ctx.inst(Inst::new(
                    OpCode::MAKE_CELL_FRESH,
                    Operand::Reg($reg),
                    Operand::Imm(cell_idx as u16),
                    Operand::None,
                ));
                // 辅助合成形参 vreg 由 ParamLayout count 覆盖恒等预着色（见 emit_program），
                // 不进 builtin 槽表，避免 reload_builtin_mirror_slots 在压帧时把 4-7 号
                // 清成 undefined。
                *$slot = Some(cell_idx);
            }};
        }
        declare_aux!(crate::EVAL_LEX_PARAM_NAME, 4u32, &mut ctx.eval_lex_cell);
        declare_aux!(crate::EVAL_NODEL_PARAM_NAME, 5, &mut ctx.eval_nodel_cell);
        declare_aux!(crate::EVAL_CONST_PARAM_NAME, 6, &mut ctx.eval_const_cell);
        declare_aux!(crate::EVAL_OVERLAY_PARAM_NAME, 7, &mut ctx.eval_overlay_param_cell);
        Ok(())
    }

    /// 声明接收调用方 with 链的合成形参：恒 2 号寄存器（0 号结果槽、1 号环境槽，
    /// 压帧实参拷贝按位置写入）。预置循环经 `eval_with_chain_reg` 取回该寄存器。
    fn declare_eval_with_chain_param(&self, ctx: &mut CompileCtx) -> Result<(), CompileError> {
        let name = ctx.eval_with_chain_param.as_deref().expect("合成形参名已置位");
        ctx.scopes.symbols.declare_initialized(name, 2, VariableDeclarationKind::Var)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{BUILTIN_GLOBALS, NON_WRITABLE_GLOBAL_BUILTINS};

    /// 漂移守卫：只读名单是 builtin 母集子集，且只读/可写两谓词对母集构成
    /// 划分（不重不漏）——防三常量集或母集改名/删名时拦截面与双写面单边漂移。
    #[test]
    fn readonly_and_writable_partition_builtin_globals() {
        for name in NON_WRITABLE_GLOBAL_BUILTINS {
            assert!(BUILTIN_GLOBALS.contains(name), "只读全局名缺失于 builtin 名单：{name}");
        }
        for name in BUILTIN_GLOBALS {
            let readonly = NON_WRITABLE_GLOBAL_BUILTINS.contains(name);
            let writable = crate::CompileCtx::is_writable_builtin_global(name);
            assert!(readonly ^ writable, "builtin 名只读/可写归属漂移：{name}");
        }
    }

    /// 漂移守卫：可删名集自可写划分派生（可删 ⊆ 可写、只读三常量不入可删），
    /// 且宿主名 $262 恒不可删——防派生口径改动时 delete 面单边漂移。
    #[test]
    fn deletable_global_builtins_derive_from_writable_partition() {
        for name in BUILTIN_GLOBALS {
            let deletable = crate::CompileCtx::is_deletable_global_builtin(name);
            let writable = crate::CompileCtx::is_writable_builtin_global(name);
            assert!(!deletable || writable, "可删名缺失于可写划分：{name}");
            if NON_WRITABLE_GLOBAL_BUILTINS.contains(name) {
                assert!(!deletable, "只读三常量名误入可删集：{name}");
            }
        }
        assert!(!crate::CompileCtx::is_deletable_global_builtin("$262"), "不可删名误入可删集：$262");
    }
}
