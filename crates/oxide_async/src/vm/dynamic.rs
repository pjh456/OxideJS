//! 动态编译：`Function` 构造器与脚本动态编译入口，及子树 flat_id 重编号。
//! 编译经 `Vm` 持有的 `CompilerService` 句柄完成（`self.compiler`），
//! 本 crate 生产代码不直接依赖 `oxide_compiler` / `oxide_parser`。

use crate::native::NativeFn;
use crate::PropOps;
use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_types::error::VmError;
use std::sync::{Arc, OnceLock};

use oxide_bytecode::module::CompiledModule;
use oxide_bytecode::opcode::{self, OpCode};
use oxide_compiler_api::{CompilerService, ModuleKind, ModuleSourceLoader};
use oxide_runtime_api::{EvalCallForm, HostCalls, HostKernel, ModuleRecord, ModuleStatus, NativeResult};
use oxide_types::object::{JsObject, NativeFnPtr, PropAttributes};
use oxide_types::promise::Microtask;
use oxide_types::value::JsValue;

use super::Vm;
use crate::vm_support::FunctionFlags;

/// 缺省 no-op 编译服务：三方法均返 `Err`（错误消息指向「未安装编译服务」）。
///
/// 供不需要动态编译的 `Vm` 实例（构造器缺省值）；生产 entry points 与
/// 动态编译测试经 `set_compiler_service` 注入真实实现。
pub struct NoopCompilerService;

impl CompilerService for NoopCompilerService {
    fn compile_script(&self, _source: &str) -> Result<CompiledModule, oxide_diag::CompileError> {
        Err(oxide_diag::CompileError::Unsupported {
            detail: "dynamic compilation unavailable: no compiler service installed".to_string(),
        })
    }

    fn compile_eval_script(
        &self, _source: &str, _has_eval_env: bool, _with_chain_len: usize, _chain_inner: bool, _super_derived: bool,
    ) -> Result<CompiledModule, oxide_diag::CompileError> {
        Err(oxide_diag::CompileError::Unsupported {
            detail: "dynamic compilation unavailable: no compiler service installed".to_string(),
        })
    }

    fn compile_module(
        &self, _source: &str, _module_path: &str, _loader: &mut dyn ModuleSourceLoader,
    ) -> Result<CompiledModule, oxide_diag::CompileError> {
        Err(oxide_diag::CompileError::Unsupported {
            detail: "dynamic compilation unavailable: no compiler service installed".to_string(),
        })
    }
}

impl Vm {
    /// 动态编译函数（`Function` 构造器路径）：把参数列表与函数体 wrap 成匿名函数
    /// 源码，走完整编译链后取匿名函数模块追加进 VM 平表，返回对应函数对象。
    ///
    /// # 源契约
    /// `params` 与 `body` 须为 `string_forge::source_escape` 产物（源码域转义
    /// 形态）：孤立 surrogate / FFFD 单元以 `\uXXXX` 转义文本承载，反斜杠
    /// 原样透传。
    ///
    /// # 步骤
    /// 1. wrap 源码 `{prefix} anonymous(p...) { body }`（prefix 按生成器 /
    ///    异步标志取 `function` / `function*` / `async function` /
    ///    `async function*`），parse + compile。
    /// 2. 取 `sub_modules[0]`（匿名函数模块），把其子树 flat_id 重编号到平表末尾
    ///    并重写子树内每条 `CREATE_CLOSURE` 的 imm16。
    /// 3. 同步扩容当前代际的常量缓存，建函数对象并设置 name/length。
    ///
    /// # 边界与前提
    /// - 编译或解析失败返回 `Err`（由 builtin 层转 SyntaxError）。
    /// - 追加的子树原 flat_id 自 1 连续（flatten 后 1=匿名体，2…=其嵌套函数）；
    ///   新 id = 平表长度 + (old - 1)。
    /// - 动态函数在函数对象存活期间跨 run 有效：扩展落当前代际平表，存活函数
    ///   对象按代际引用保活该表；full_reset 重建 session 后失效。
    ///
    /// # 副作用
    /// - 扩展当前代际平表（`tables[current_gen]`）与常量缓存。
    pub fn create_dynamic_function(
        &mut self, params: &[String], body: &str, is_generator: bool, is_async: bool,
    ) -> Result<JsValue, VmError> {
        // wrap 源码：body 两端换行防止以行注释结尾吞掉右花括号；形参串后补
        // 换行，使形参以 HTML 注释（`<!--`/`-->`）结尾时注释在行末终止、
        // 右括号不被吞（规范按形参串与体串各自独立解析，此处以换行等价）。
        // 函数形态按生成器 / 异步标志分流，编译标志（is_generator / is_async）
        // 由 emit 层从 AST 读回，函数对象原型与 prototype 属性面随之自动分流。
        let prefix = if is_async {
            if is_generator {
                "async function*"
            } else {
                "async function"
            }
        } else if is_generator {
            "function*"
        } else {
            "function"
        };
        let params_str = params.join(", ");
        let source = format!("{prefix} anonymous({params_str}\n) {{\n{body}\n}}");

        // 动态路径源契约：调用方以源码域转义（`string_forge::source_escape`）
        // 形态传源；正则字面量源切片经 `source_escape_to_key` 还原注入
        // marker 后入池（编码源口径，区别于静态源的 `pool_key_plain`）。
        // 编译经注入的编译服务完成（parse 与 compile 串联在实现侧）。
        let mut module = self
            .compiler
            .compile_script(&source)
            .map_err(|e| VmError::Flattened(e.to_string()))?;
        let anonymous = module.sub_modules.remove(0);
        // 形参数以编译结果为准：单个实参 "a,b,c" 拼接后解析为 3 个形参
        // （ES 动态函数把非末位实参以逗号连接成参数串再解析）。
        let formal_count = anonymous.n_args as i32;

        // 子树重编号 + 追加：base = 当前代际平表长度，DFS 前序压入，push 序即新
        // flat_id。make_mut 彼时平表 Arc 强引用唯一持有者是本表，原地扩展不分叉。
        let table = self.current_table_mut();
        // 空表（新 Vm / full_reset 后首个动态函数）补占位模块：函数对象落 index 0
        // 会被 sub_module_index()==0 守卫误判为无本体函数对象。
        if table.modules.is_empty() {
            Arc::make_mut(&mut table.modules).insert(0, Arc::new(CompiledModule::new()));
            table.immutables.insert(0, OnceLock::new());
            table.si_tables.insert(0, OnceLock::new());
        }
        let base = table.modules.len() as u32;
        let mut added = Vec::new();
        rehome_subtree(&anonymous, base, &mut added);
        Arc::make_mut(&mut table.modules).extend(added);
        // 平表变长后同步扩容常量缓存与 si 侧表，否则激活新模块常量时越界 panic。
        table.immutables.resize(table.modules.len(), OnceLock::new());
        table.si_tables.resize(table.modules.len(), OnceLock::new());

        let func_val = self.create_function_object(base, self.current_gen, FunctionFlags::none());
        let func_obj = unsafe { &mut *func_val.as_js_object_ptr() };
        let length_si = self.kernel_core.perm_interner().intern("length").0;
        let name_si = self.kernel_core.perm_interner().intern("name").0;
        // length/name 为不可写不可枚举可配置，且 length 先于 name（规范属性顺序）。
        let attrs = PropAttributes::new(false, false, true);
        let length_val = JsValue::int(formal_count);
        let name_val = self.new_string("anonymous");
        self.define_data_property(func_obj, length_si, length_val, attrs)?;
        self.define_data_property(func_obj, name_si, name_val, attrs)?;
        Ok(func_val)
    }

    /// 动态编译脚本（eval 脚本模式）：把源码按脚本模式编译，var/函数声明落全局对象
    /// （属性 configurable:true，区别于普通脚本顶层的 false）。
    ///
    /// # 步骤
    /// 1. 按调用形态路由严格性：直接调用且调用方上下文严格（`current_strict()` 三级
    ///    回退）时源串前置 `"use strict";` 指令，使整串按严格编译；间接调用不前置，
    ///    源码自带指令由编译器自行判定。直接调用另在源头部（指令之后）前置标记
    ///    标签语句，emit 侧据其判定直接形态（Annex B 泄漏名免撞词法检查）；标记
    ///    完成值为空，不改变 eval 完成值。
    /// 2. parse（脚本模式）→ compile（emit_program 置 is_global_scope=true，
    ///    Compiler 置 is_eval_script=true）。调用方词法环境对象存在（对象形态，
    ///    直接调用且调用方帧存在）时另置 has_eval_env：emit 声明合成形参承接
    ///    环境对象，自由标识符读取经环境对象属性优先解析。
    /// 3. 整棵模块树（根 flat_id=0 + 嵌套函数）追加进平表：`rehome_subtree(&module, base)`，
    ///    使根落 base、子函数按 DFS 前序顺延，CREATE_CLOSURE imm16 同步重写。
    /// 4. 扩容当前代际的常量缓存，建函数对象（sub_module_index = base）返回。
    /// 5. 调用方词法环境对象（仅直接调用形态非空）与 with 对象链数组经隐藏实参
    ///    通道进入本入口；环境对象在对象形态时编译期接收（合成形参），调用期经
    ///    实参域传入函数对象。with 链的层数在编译期取自链数组长度，预置进 eval 帧
    ///    with_stack 的层在调用期同样经实参域到达（1 号合成形参）。
    ///
    /// # 边界与前提
    /// - 直接调用且严格上下文下整串按严格编译：`this`/`with`/`delete`/赋值语义随
    ///   严格模式翻转，受限名 catch 参数（eval/arguments）报 SyntaxError。
    /// - 间接调用不继承调用方严格性：源码无指令时恒按非严格编译。
    /// - 顶层 return 不报 SyntaxError（emit 无此检查，与 CLI 脚本路径一致）——已知偏差。
    /// - 动态模块在函数对象存活期间跨 run 有效（同 create_dynamic_function）。
    /// - 返回函数对象仅供内部同步调用，不设 name/length（用户不可见）。
    ///
    /// # 副作用
    /// - 扩展当前代际平表（`tables[current_gen]`）与常量缓存。
    pub fn create_dynamic_script(
        &mut self, code: &str, form: EvalCallForm, caller_env: JsValue, with_chain: JsValue,
    ) -> Result<JsValue, VmError> {
        // eval 脚本：顶层 var/function 声明落全局属性 configurable:true。
        // 动态路径源契约同 `create_dynamic_function`（源码域转义形态传源）。
        // 调用方词法环境对象存在（对象形态）才接收：编译期声明合成形参，
        // 调用期经实参域传入函数对象。undefined（间接调用或调用方帧不存在）
        // 不接收，自由标识符按全局解析。
        let has_eval_env = caller_env.is_object();
        // 调用方 with 链：调用点打包的域对象数组。层数取数组元素数（预置时
        // 逐元素物化进环境 cell 压成 with 层）；undefined（间接调用或调用点
        // with 栈为空）不预置，自由名解析不查链。
        let with_chain_len = if with_chain.is_object() {
            // SAFETY: with_chain 经 is_object 判定，指针指向存活的 JsObject。
            (unsafe { (*with_chain.as_js_object_ptr()).array_prop_count }) as usize
        } else {
            0
        };
        // 链内标记：链内形态调用方物化把环境对象放链数组 0 号槽（最外），非链内
        // 形态 0 号槽是最外 with 层域对象。指针比较判定形态；链缺失、空数组或
        // 环境非对象宽容为假（环境层最内）。
        let chain_inner = if caller_env.is_object() && with_chain.is_object() {
            // SAFETY: caller_env 与 with_chain 经 is_object 判定，指针指向存活 JsObject。
            let chain_obj = unsafe { &*with_chain.as_js_object_ptr() };
            let env_ptr = caller_env.as_js_object_ptr();
            chain_obj.is_array()
                && chain_obj.array_prop_count > 0
                && chain_obj
                    .array_elements_vec()
                    .and_then(|elems| elems.first().copied())
                    .is_some_and(|v| v.is_object() && v.as_object_ptr() == (env_ptr as *mut u8))
        } else {
            false
        };

        // 调用方派生构造器 super 上下文：调用方帧（构造器，含其实例字段初始化器）
        // 为派生构造器时置真，eval 帧编译期据此放行 super 属性读。调用帧在动态编译
        // 与函数对象创建期均在栈顶（eval 帧尚未压入），故此处读取即调用方上下文。
        let super_derived = self.frames.last().is_some_and(|f| f.is_derived_constructor);
        // 直接 eval 字符串的严格性随外层脚本与直接调用函数传播（与共识引擎口径一致）：
        // oxc 的 SourceType 无 strict 入口，调用方严格性只能由引擎前置严格指令承载，
        // 使 oxc 既有 strict 绑定检查（catch 参数受限名 eval/arguments 等）报 SyntaxError。
        // 间接 eval 按规范恒为非严格，源码自带指令由编译器自行判定。
        //
        // 派生构造器内直接 eval 的 super 属性：oxc 把 eval 体当独立 script 解析，顶层
        // super.x 无 class/method 祖先即报早期 SyntaxError。把体转块体箭头挂成派生类
        // 静态字段（oxc 放行；箭头在 eval 帧顶层创建，经 needs_home_object 从 eval
        // 函数对象继承 home，运行期 GetSuperBase 取父类原型），以 eval 的 this 调用，
        // 块完成值由末尾表达式语句承载，即原 eval 完成值。super 引用经 token 级判定
        // （整词 super 后接 `.` `[` `(` `?`），子串误报不触发；体不含 super 引用时
        // 不包，保持原 eval 语义。
        let body = if super_derived && body_has_super_reference(code) {
            wrap_derived_super_body(code)
        } else {
            code.to_string()
        };
        let source = match form {
            // 直接调用形态插入标记标签语句：emit 侧据头部语句判定直接/间接形态
            // （Annex B 泄漏名仅直接形态免撞词法检查）。插入位置与形态见
            // [`insert_direct_marker`]。
            EvalCallForm::Direct => {
                let combined = if self.current_strict() { format!("\"use strict\";\n{body}") } else { body };
                let (offset, term_end, needs_semi) = directive_prologue_end(&combined);
                insert_direct_marker(&combined, offset, term_end, needs_semi)
            }
            _ => body,
        };

        let module = self
            .compiler
            .compile_eval_script(&source, has_eval_env, with_chain_len, chain_inner, super_derived)
            .map_err(|e| VmError::Flattened(e.to_string()))?;
        // 根模块 flat_id=0 传 base，重编号后落 base（避开 sub_module_index()==0
        // 守卫）。make_mut 彼时平表 Arc 强引用唯一持有者是本表，原地扩展不分叉。
        let table = self.current_table_mut();
        // 空表（新 Vm / full_reset 后首段动态脚本）补占位模块：首个动态脚本的根
        // 落 index 0 会被 sub_module_index()==0 守卫误判为无本体函数对象。
        if table.modules.is_empty() {
            Arc::make_mut(&mut table.modules).insert(0, Arc::new(CompiledModule::new()));
            table.immutables.insert(0, OnceLock::new());
            table.si_tables.insert(0, OnceLock::new());
        }
        let base = table.modules.len() as u32;
        let mut added = Vec::new();
        rehome_subtree(&module, base, &mut added);
        Arc::make_mut(&mut table.modules).extend(added);
        // 平表变长后同步扩容常量缓存与 si 侧表，否则激活新模块常量时越界 panic。
        table.immutables.resize(table.modules.len(), OnceLock::new());
        table.si_tables.resize(table.modules.len(), OnceLock::new());
        let func = self.create_function_object(base, self.current_gen, FunctionFlags::none());
        // eval 帧严格性标记：调用上下文严格（直接 eval 随调用方，间接 eval 在严格
        // 上下文里也算严格）或 eval 源码自带严格指令时置真。dispatch_create_arguments
        // 据此给从本 eval 帧调用的 sloppy 函数写 null 调用方（V8 口径）。
        let eval_strict = module.is_strict || self.current_strict();
        // SAFETY: func 是刚创建的非空函数对象指针。
        unsafe { &mut *func.as_js_object_ptr() }.set_eval_strict_marker(eval_strict);
        // eval 帧 home object 从调用方帧 callee 继承（派生构造器 home = Class.prototype，
        // 方法 home = 其宿主对象）：eval 体内 super 属性读经 callee.home_object() 取基
        // （GetSuperBase = [[GetPrototypeOf]](home) = 父类原型）。嵌套箭头经 CREATE_CLOSURE
        // 的 needs_home_object 路径再继承本 eval 函数对象。
        if super_derived {
            if let Some(callee) = self.current_callee() {
                if callee.is_object() {
                    let home = unsafe { &*callee.as_js_object_ptr() }.home_object();
                    if home.is_object() {
                        let func_obj = unsafe { &mut *func.as_js_object_ptr() };
                        func_obj.set_home_object(home);
                    }
                }
            }
        }
        Ok(func)
    }

    /// 动态编译脚本（普通脚本模式）：顶层 var/function 声明落全局对象
    /// configurable:false，与静态脚本顶层一致（区别于 [`create_dynamic_script`]
    /// 的 eval 脚本 configurable:true 面）。
    ///
    /// 供 test262 宿主 `$262.evalScript` 使用：按 test262 harness 规范它是
    /// 当前 realm 的一段普通 script，不是 eval。
    ///
    /// # 步骤
    /// 1. parse（脚本模式）→ compile（emit_program 置 is_global_scope=true，
    ///    不设 is_eval_script，与普通脚本同一编译臂）。
    /// 2. 整棵模块树追加进平表：同 [`create_dynamic_script`]
    ///    （`rehome_subtree(&module, base)`，根落 base、子函数按 DFS 前序顺延）。
    /// 3. 扩容当前代际的常量缓存，建函数对象（sub_module_index = base）返回。
    ///
    /// # 边界与前提
    /// - 编译或解析失败返回 `Err`（由宿主层转 SyntaxError）。
    /// - 动态模块在函数对象存活期间跨 run 有效（同 create_dynamic_function）。
    /// - 返回函数对象仅供内部同步调用，不设 name/length（用户不可见）。
    ///
    /// # 副作用
    /// - 扩展当前代际平表（`tables[current_gen]`）与常量缓存。
    pub fn create_plain_dynamic_script(&mut self, code: &str) -> Result<JsValue, VmError> {
        // 普通脚本：顶层 var/function 声明落全局属性 configurable:false，
        // let/const 落全局词法环境。动态路径源契约同 `create_dynamic_function`
        // （源码域转义形态传源）。
        let module = self
            .compiler
            .compile_script(code)
            .map_err(|e| VmError::Flattened(e.to_string()))?;
        // 根模块 flat_id=0 传 base，重编号后落 base（避开 sub_module_index()==0
        // 守卫）。make_mut 彼时平表 Arc 强引用唯一持有者是本表，原地扩展不分叉。
        let table = self.current_table_mut();
        // 空表（新 Vm / full_reset 后首段动态脚本）补占位模块：首个动态脚本的根
        // 落 index 0 会被 sub_module_index()==0 守卫误判为无本体函数对象。
        if table.modules.is_empty() {
            Arc::make_mut(&mut table.modules).insert(0, Arc::new(CompiledModule::new()));
            table.immutables.insert(0, OnceLock::new());
            table.si_tables.insert(0, OnceLock::new());
        }
        let base = table.modules.len() as u32;
        let mut added = Vec::new();
        rehome_subtree(&module, base, &mut added);
        Arc::make_mut(&mut table.modules).extend(added);
        // 平表变长后同步扩容常量缓存与 si 侧表，否则激活新模块常量时越界 panic。
        table.immutables.resize(table.modules.len(), OnceLock::new());
        table.si_tables.resize(table.modules.len(), OnceLock::new());
        Ok(self.create_function_object(base, self.current_gen, FunctionFlags::none()))
    }

    /// 动态 `import()` 表达式：解析说明符（相对 base_dir）与 options（phase / with /
    /// assert），读文件编译 ES module 或数据模块，子树落平表、建工厂函数同步调用
    /// 并复用模块记录缓存，结果包 capability promise 返回。phase 取 `default` /
    /// `source` / `defer`（options.phase 可覆盖语法 phase）：source 阶段 JS 模块按
    /// 宿主口径拒绝 SyntaxError、数据模块返回 ModuleSource 对象；defer 阶段返回
    /// Deferred Namespace（读取再求值）；default 阶段同步成功立即 resolve、TLA 经
    /// then 链接、同路径重导入链接缓存。模块正在外层求值（记录 Linking 且无状态盒）
    /// 时经轮询微任务等待其结算，避免自导入重复求值。ToString、options 校验、加载、
    /// 编译与求值失败均转 Promise 拒绝（保原抛出值身份），恒不抛同步异常。
    ///
    /// # 步骤
    /// 1. ToString 说明符，失败以原抛出值拒绝 capability 返回。
    /// 2. 解析 options：非对象拒绝；phase 键覆盖语法 phase；with/assert 枚举自有
    ///    可枚举字符串键，值非字符串拒绝；type 属性映射数据模块种类。
    /// 3. 解析规范路径（`<module source>` 哨兵为空模块），按种类读源码（bytes 走
    ///    latin-1）。
    /// 4. 按 phase 分派：source / defer / default；default 先查模块记录缓存与在途
    ///    轮询，再编译求值。
    ///
    /// # 副作用
    /// - 扩展当前代际平表（`tables[current_gen]`）与常量缓存。
    /// - 写 per-module 状态与模块记录（键 = 规范路径）。
    pub fn dynamic_import(
        &mut self, spec: JsValue, options: JsValue, phase: &str, base_dir: &str,
    ) -> Result<JsValue, VmError> {
        let (promise, _resolve, _reject) = self.new_promise_capability();
        // 1. ToString 说明符：用户转换抛出时保原值身份。
        let specifier = match oxide_runtime_api::to_string_full(spec, self) {
            Ok(s) => s,
            Err(e) => {
                let err = match self.last_uncaught_value.take() {
                    Some(v) => v,
                    None => oxide_runtime_api::error::create_from_text(self, &e.to_string()),
                };
                let _ = self.reject_promise(promise, err);
                return Ok(promise);
            }
        };
        // 2. options 解析：语法 phase 打底，options.phase 覆盖；with/assert 收集属性。
        let (eff_phase, attrs) = match self.dyn_parse_options(options, phase) {
            Ok(v) => v,
            Err(reason) => {
                let _ = self.reject_promise(promise, reason);
                return Ok(promise);
            }
        };
        let kind = match attrs.iter().find(|(k, _)| k == "type").map(|(_, v)| v.as_str()) {
            Some("json") => ModuleKind::Json,
            Some("text") => ModuleKind::Text,
            Some("bytes") => ModuleKind::Bytes,
            _ => ModuleKind::Js,
        };
        // 3. 解析规范路径与源码。`<module source>` 哨兵解析为空模块。
        let is_sentinel = specifier == "<module source>";
        let (path, source) = if is_sentinel {
            ("<module source>".to_string(), String::new())
        } else {
            let full = if specifier.starts_with('/') {
                std::path::PathBuf::from(specifier.trim_start_matches('/'))
            } else {
                std::path::Path::new(base_dir).join(&specifier)
            };
            let canonical = match full.canonicalize() {
                Ok(p) => p,
                Err(e) => {
                    let error = oxide_runtime_api::error::create_from_text(
                        self,
                        &format!("cannot resolve module {specifier}: {e}"),
                    );
                    let _ = self.reject_promise(promise, error);
                    return Ok(promise);
                }
            };
            let path = canonical.to_string_lossy().to_string();
            let source = if kind == ModuleKind::Bytes {
                match std::fs::read(&canonical) {
                    Ok(bytes) => bytes.iter().map(|&b| char::from(b)).collect::<String>(),
                    Err(e) => {
                        let error = oxide_runtime_api::error::create_from_text(
                            self,
                            &format!("cannot read module {specifier}: {e}"),
                        );
                        let _ = self.reject_promise(promise, error);
                        return Ok(promise);
                    }
                }
            } else {
                match std::fs::read_to_string(&canonical) {
                    Ok(s) => s,
                    Err(e) => {
                        let error = oxide_runtime_api::error::create_from_text(
                            self,
                            &format!("cannot read module {specifier}: {e}"),
                        );
                        let _ = self.reject_promise(promise, error);
                        return Ok(promise);
                    }
                }
            };
            (path, source)
        };
        // 4. phase 分派。
        match eff_phase {
            DynImportPhase::Source => {
                if kind == ModuleKind::Js {
                    // 宿主口径：SourceTextModule 的 GetModuleSource 恒拒绝 SyntaxError。
                    let err = oxide_runtime_api::error::create_syntax_error(
                        self,
                        "source phase import is not available for JS modules",
                    );
                    let _ = self.reject_promise(promise, err);
                    return Ok(promise);
                }
                let ms = self.dyn_call_global("__moduleSourceObject", &[]);
                match ms {
                    Ok(v) => {
                        let _ = self.resolve_promise(promise, v);
                    }
                    Err(e) => {
                        let r = self.dyn_err_reason(e);
                        let _ = self.reject_promise(promise, r);
                    }
                }
                return Ok(promise);
            }
            DynImportPhase::Defer => {
                if kind != ModuleKind::Js {
                    // 数据模块：同步求值出命名空间，deferred 对象承载已求值态。
                    let ns = match self.dyn_data_namespace(kind, &source) {
                        Ok(ns) => ns,
                        Err(e) => {
                            let r = self.dyn_err_reason(e);
                            let _ = self.reject_promise(promise, r);
                            return Ok(promise);
                        }
                    };
                    self.dyn_resolve_defer(promise, JsValue::undefined(), ns, &path);
                    return Ok(promise);
                }
                // 合成 importer 模块：`import defer * as __ns from "<path>"; export { __ns };`
                // 复用静态 defer 机制：TLA 传递依赖提升急求、根本体推迟到首次命名空间
                // 访问、deferred 对象经合成模块导出携带；合成路径带序号防记录键碰撞。
                let synth_id = {
                    use std::sync::atomic::{AtomicU64, Ordering};
                    static SYNTH_COUNTER: AtomicU64 = AtomicU64::new(0);
                    SYNTH_COUNTER.fetch_add(1, Ordering::Relaxed)
                };
                let synth_path = format!("<dyn-defer-{synth_id}:{path}>");
                let escaped = path.replace('\\', "\\\\").replace('"', "\\\"");
                let synth_src = format!("import defer * as __ns from \"{escaped}\";\nexport {{ __ns }};\n");
                let module = match self.compiler.compile_module(
                    &synth_src,
                    &synth_path,
                    &mut DynDeferLoader {
                        root_source: source.clone(),
                        root_path: path.clone(),
                    },
                ) {
                    Ok(m) => m,
                    Err(e) => {
                        let error = self.dyn_compile_error(&e.to_string());
                        let _ = self.reject_promise(promise, error);
                        return Ok(promise);
                    }
                };
                let factory = self.dyn_flatten_factory(&module);
                let import_meta = self.get_module_record(&synth_path).and_then(|r| r.import_meta);
                let import_meta_src = self.get_module_record(&synth_path).and_then(|r| r.source_object);
                self.set_module_record(
                    &synth_path,
                    ModuleRecord {
                        namespace: JsValue::undefined(),
                        error: None,
                        export_names: Vec::new(),
                        status: ModuleStatus::Linking,
                        import_meta,
                        source_object: import_meta_src,
                        declared_exports: Vec::new(),
                    },
                );
                let saved = self.evaluating_module();
                self.set_evaluating_module(Some(factory));
                let result = self.call_function_sync(factory, JsValue::undefined(), &[]);
                self.set_evaluating_module(saved);
                match result {
                    Ok(v) if self.is_promise_value(v) => {
                        // 合成模块异步（含提升 TLA 依赖）：内部反应桥接，不经
                        // Promise.prototype.then（import.defer 内部不得调用它）。
                        self.set_module_eval_state(&synth_path, false, v);
                        self.dyn_bridge_promise(v, promise, &synth_path, &synth_path);
                    }
                    Ok(v) => {
                        let ns = match self.get_module_record(&synth_path) {
                            Some(r) if r.status == ModuleStatus::Evaluated => r.namespace,
                            _ => v,
                        };
                        self.set_module_eval_state(&synth_path, true, ns);
                        self.dyn_resolve_synthetic_defer(promise, ns);
                    }
                    Err(e) => {
                        let error = match self.last_uncaught_value.take() {
                            Some(val) => val,
                            None => oxide_runtime_api::error::create_from_text(self, &e.to_string()),
                        };
                        self.set_module_eval_state(&synth_path, true, JsValue::undefined());
                        self.set_module_record(
                            &synth_path,
                            ModuleRecord {
                                namespace: JsValue::undefined(),
                                error: Some(error),
                                export_names: Vec::new(),
                                status: ModuleStatus::Error,
                                import_meta,
                                source_object: import_meta_src,
                                declared_exports: Vec::new(),
                            },
                        );
                        let _ = self.reject_promise(promise, error);
                    }
                }
                return Ok(promise);
            }
            DynImportPhase::Default => {}
        }
        // default 阶段：数据模块直接求值命名空间。
        if kind != ModuleKind::Js {
            let ns = match self.dyn_data_namespace(kind, &source) {
                Ok(ns) => ns,
                Err(e) => {
                    let r = self.dyn_err_reason(e);
                    let _ = self.reject_promise(promise, r);
                    return Ok(promise);
                }
            };
            self.set_module_eval_state(&path, true, ns);
            let _ = self.resolve_promise(promise, ns);
            return Ok(promise);
        }
        // 模块记录缓存：已求值直接以缓存命名空间 resolve（记录 Error 时原值拒绝，
        // 保 sameValue 身份），启动中链接在途 capability promise。
        if let Some(state) = self.get_module_eval_state(&path) {
            if state.evaluated {
                if let Some(record) = self.get_module_record(&path) {
                    if record.status == ModuleStatus::Error {
                        if let Some(err) = record.error {
                            let _ = self.reject_promise(promise, err);
                            return Ok(promise);
                        }
                    }
                }
                let _ = self.resolve_promise(promise, state.namespace);
                return Ok(promise);
            }
            let _ = self.resolve_promise(promise, state.namespace);
            return Ok(promise);
        }
        // 在途求值（记录 Linking 且无状态盒）：外层正在求值同路径模块（自导入/
        // 重复导入），经轮询微任务等待其结算，避免重复求值。
        let rec_probe = self.get_module_record(&path);
        if rec_probe.map(|r| r.status == ModuleStatus::Linking).unwrap_or(false) {
            self.dyn_enqueue_poll(promise, &path);
            return Ok(promise);
        }
        let module = match self.compiler.compile_module(&source, &path, &mut DynamicImportLoader) {
            Ok(m) => m,
            Err(e) => {
                // 模块编译失败：解析失败为宿主解析错误，文法错误为 SyntaxError。
                let error = self.dyn_compile_error(&e.to_string());
                let _ = self.reject_promise(promise, error);
                return Ok(promise);
            }
        };
        let factory = self.dyn_flatten_factory(&module);
        // 记录协议入口：写 Linking 记录（携带既有 import_meta），随后同步调用工厂
        // 函数；cyclic 守卫标记 save/restore 同 `__moduleEval`。
        let import_meta = self.get_module_record(&path).and_then(|r| r.import_meta);
        let import_meta_src = self.get_module_record(&path).and_then(|r| r.source_object);
        self.set_module_record(
            &path,
            ModuleRecord {
                namespace: JsValue::undefined(),
                error: None,
                export_names: Vec::new(),
                status: ModuleStatus::Linking,
                import_meta,
                source_object: import_meta_src,
                declared_exports: Vec::new(),
            },
        );
        let saved = self.evaluating_module();
        self.set_evaluating_module(Some(factory));
        let result = self.call_function_sync(factory, JsValue::undefined(), &[]);
        self.set_evaluating_module(saved);
        match result {
            Ok(v) => {
                if self.is_promise_value(v) {
                    // TLA 模块：写挂起状态盒，经 then 桥接：模块 promise 结算后从模块
                    // 记录取命名空间 resolve import promise 并写回状态盒与记录。
                    self.set_module_eval_state(&path, false, v);
                    let ful = self.make_dyn_import_closure(Self::dyn_import_fulfill, promise, &path);
                    let rej = self.make_dyn_import_closure(Self::dyn_import_reject, promise, &path);
                    let then_si = self.kernel_core.perm_interner().intern("then").0;
                    // SAFETY: is_promise_value 保证指针非空且指向存活 Promise。
                    let then = {
                        let v_obj = unsafe { &*v.as_js_object_ptr() };
                        self.ordinary_get(v_obj, then_si, v).unwrap_or(JsValue::undefined())
                    };
                    if oxide_runtime_api::is_callable(then) {
                        let _ = self.call_function_sync(then, v, &[ful, rej]);
                    } else {
                        let _ = self.resolve_promise(promise, v);
                    }
                } else {
                    // 同步模块：根模块完成值为空记录（undefined），命名空间在
                    // `__moduleEnd` 写的 Evaluated 记录里；记录缺失时回退完成值。
                    let ns = match self.get_module_record(&path) {
                        Some(r) if r.status == ModuleStatus::Evaluated => r.namespace,
                        _ => v,
                    };
                    self.set_module_eval_state(&path, true, ns);
                    let _ = self.resolve_promise(promise, ns);
                }
            }
            Err(e) => {
                let error = match self.last_uncaught_value.take() {
                    Some(v) => v,
                    None => oxide_runtime_api::error::create_from_text(self, &e.to_string()),
                };
                self.set_module_eval_state(&path, true, JsValue::undefined());
                self.set_module_record(
                    &path,
                    ModuleRecord {
                        namespace: JsValue::undefined(),
                        error: Some(error),
                        export_names: Vec::new(),
                        status: ModuleStatus::Error,
                        import_meta,
                        source_object: import_meta_src,
                        declared_exports: Vec::new(),
                    },
                );
                let _ = self.reject_promise(promise, error);
            }
        }
        Ok(promise)
    }

    /// options 属性读：getter 抛出时保原值经侧通道上交，调用方转 Promise 拒绝。
    fn dyn_opt_get(&mut self, options: &JsValue, key_si: u32) -> Result<JsValue, VmError> {
        // SAFETY: 调用方保证 options 为对象。
        let obj = unsafe { &*options.as_js_object_ptr() };
        self.ordinary_get(obj, key_si, *options)
    }

    /// VmError 转 Promise 拒绝原因：用户代码抛出时取侧通道原值保身份，否则按
    /// 文本建错误对象。
    fn dyn_err_reason(&mut self, e: VmError) -> JsValue {
        match self.last_uncaught_value.take() {
            Some(v) => v,
            None => oxide_runtime_api::error::create_from_text(self, &e.to_string()),
        }
    }

    /// `Result<T, VmError>` 转 `Result<T, JsValue>`（拒绝原因）。
    fn dyn_try<T>(&mut self, r: Result<T, VmError>) -> Result<T, JsValue> {
        match r {
            Ok(v) => Ok(v),
            Err(e) => Err(self.dyn_err_reason(e)),
        }
    }

    /// 解析 import() options 第二参数：语法 phase 打底，options.phase 覆盖；with /
    /// assert 兼容并收，枚举自有可枚举字符串键，值非字符串拒绝。返回生效 phase 与
    /// 属性对，校验失败返回拒绝原因。
    fn dyn_parse_options(
        &mut self, options: JsValue, syntax_phase: &str,
    ) -> Result<(DynImportPhase, Vec<(String, String)>), JsValue> {
        let mut eff_phase = match syntax_phase {
            "source" => DynImportPhase::Source,
            "defer" => DynImportPhase::Defer,
            _ => DynImportPhase::Default,
        };
        let mut attrs: Vec<(String, String)> = Vec::new();
        if options.is_undefined() {
            return Ok((eff_phase, attrs));
        }
        if !options.is_object() {
            return Err(oxide_runtime_api::error::create_type_error(
                self,
                "import() options must be an object or undefined",
            ));
        }
        // options.phase
        let phase_key = self.kernel_core.perm_interner().intern("phase").0;
        let phase_r = self.dyn_opt_get(&options, phase_key);
        let phase_val = self.dyn_try(phase_r)?;
        if !phase_val.is_undefined() {
            if !phase_val.is_string() {
                return Err(oxide_runtime_api::error::create_type_error(self, "import() phase must be a string"));
            }
            eff_phase = match oxide_runtime_api::to_string(phase_val).as_str() {
                "source" => DynImportPhase::Source,
                "defer" => DynImportPhase::Defer,
                _ => {
                    return Err(oxide_runtime_api::error::create_type_error(
                        self,
                        "import() phase must be \"source\" or \"defer\"",
                    ))
                }
            };
        }
        // with / assert：both 兼容，值只收字符串。
        for name in ["with", "assert"] {
            let key = self.kernel_core.perm_interner().intern(name).0;
            let obj_r = self.dyn_opt_get(&options, key);
            let obj = self.dyn_try(obj_r)?;
            if obj.is_undefined() {
                continue;
            }
            if !obj.is_object() {
                return Err(oxide_runtime_api::error::create_type_error(
                    self,
                    "import() attribute container must be an object or undefined",
                ));
            }
            // SAFETY: is_object 保证指针非空；own_keys/get 不跨 GC 搬移。
            let obj_ptr = obj.as_js_object_ptr();
            let keys_r = oxide_runtime_api::HostProperties::own_keys(self, unsafe { &*obj_ptr });
            let keys = self.dyn_try(keys_r)?;
            for k in keys {
                if !k.is_string() {
                    continue;
                }
                let ks = oxide_runtime_api::to_string(k);
                let ksi = self.kernel_core.perm_interner().intern(&ks).0;
                // 仅自有可枚举键入属性集：无自有描述符（非自有键）跳过。
                let desc_r = oxide_runtime_api::HostProperties::get_own_property_desc(self, unsafe { &*obj_ptr }, ksi);
                let desc = self.dyn_try(desc_r)?;
                let Some(d) = desc else { continue };
                if d.is_object() {
                    let enum_key = self.kernel_core.perm_interner().intern("enumerable").0;
                    // SAFETY: desc 为对象。
                    let ev_r = self.ordinary_get(unsafe { &*d.as_js_object_ptr() }, enum_key, d);
                    let ev = self.dyn_try(ev_r)?;
                    if !oxide_runtime_api::to_boolean(ev) {
                        continue;
                    }
                }
                let val_r = self.ordinary_get(unsafe { &*obj_ptr }, ksi, obj);
                let val = self.dyn_try(val_r)?;
                if !val.is_string() {
                    return Err(oxide_runtime_api::error::create_type_error(
                        self,
                        "import() attribute values must be strings",
                    ));
                }
                attrs.push((ks, oxide_runtime_api::to_string(val)));
            }
        }
        Ok((eff_phase, attrs))
    }

    /// 取全局内建函数并以 undefined receiver 调用（数据模块/deferred/ModuleSource 装配）。
    fn dyn_call_global(&mut self, name: &str, args: &[JsValue]) -> Result<JsValue, VmError> {
        let g = self.global_object();
        // SAFETY: global_object 返回存活全局对象指针。
        let gobj = unsafe { &mut *(oxide_types::mem::P::as_ptr(&g) as *mut JsObject) };
        let si = self.kernel_core.perm_interner().intern(name).0;
        let recv = JsValue::from_js_object(gobj);
        let f = self.ordinary_get(gobj, si, recv)?;
        self.call_function_sync(f, recv, args)
    }

    /// 数据模块（json/text/bytes）同步求值命名空间。
    fn dyn_data_namespace(&mut self, kind: ModuleKind, content: &str) -> Result<JsValue, VmError> {
        let kind_str = match kind {
            ModuleKind::Json => "json",
            ModuleKind::Text => "text",
            ModuleKind::Bytes => "bytes",
            ModuleKind::Js => "js",
        };
        let kind_val = self.new_string(kind_str);
        let content_val = self.new_string(content);
        self.dyn_call_global("__moduleData", &[kind_val, content_val])
    }

    /// 模块编译失败转错误对象：解析/链接阶段的说明符解析失败（`cannot resolve
    /// module`）为宿主解析错误（非 SyntaxError），module code 文法错误为 SyntaxError。
    fn dyn_compile_error(&mut self, msg: &str) -> JsValue {
        // 解析/链接阶段失败（说明符解析、导出名缺失）为宿主错误（非 SyntaxError）；
        // module code 文法错误（重复声明等）与循环导入为 SyntaxError。
        if msg.starts_with("cannot resolve module") || msg.starts_with("requested module export is not exported") {
            oxide_runtime_api::error::create_from_text(self, msg)
        } else {
            oxide_runtime_api::error::create_syntax_error(self, msg)
        }
    }

    /// 建 deferred namespace 对象（`__moduleDeferObject(fn, real_ns, path)`）并
    /// resolve/reject 目标 promise。
    fn dyn_resolve_defer(&mut self, target: JsValue, fn_val: JsValue, real_ns: JsValue, path: &str) {
        let path_val = self.new_string(path);
        let defer = self.dyn_call_global("__moduleDeferObject", &[fn_val, real_ns, path_val]);
        match defer {
            Ok(d) => {
                let _ = self.resolve_promise(target, d);
            }
            Err(e) => {
                let r = self.dyn_err_reason(e);
                let _ = self.reject_promise(target, r);
            }
        }
    }

    /// 子树落平当前代际平表并建工厂函数（同 `create_dynamic_function` 契约）。
    fn dyn_flatten_factory(&mut self, module: &CompiledModule) -> JsValue {
        let table = self.current_table_mut();
        if table.modules.is_empty() {
            Arc::make_mut(&mut table.modules).insert(0, Arc::new(CompiledModule::new()));
            table.immutables.insert(0, OnceLock::new());
            table.si_tables.insert(0, OnceLock::new());
        }
        let base = table.modules.len() as u32;
        let mut added = Vec::new();
        rehome_subtree(module, base, &mut added);
        Arc::make_mut(&mut table.modules).extend(added);
        table.immutables.resize(table.modules.len(), OnceLock::new());
        table.si_tables.resize(table.modules.len(), OnceLock::new());
        self.create_function_object(base, self.current_gen, FunctionFlags::none())
    }

    /// 在途求值轮询入队：登记携带 import promise 与路径的轮询闭包，记录结算后
    /// resolve/reject import promise，未结算则再排一轮。
    fn dyn_enqueue_poll(&mut self, import_p: JsValue, path: &str) {
        let (_dp, dr, dj) = self.new_promise_capability();
        let handler = self.make_dyn_import_closure(Self::dyn_import_poll, import_p, path);
        self.job_queue.push_back(Microtask::Reaction {
            is_fulfill: true,
            handler,
            argument: JsValue::undefined(),
            resolve: dr,
            reject: dj,
        });
    }

    /// 动态 import TLA 桥接闭包构造：携带 import promise 与模块路径的 native
    /// 函数（fulfill / reject 角色各一）。
    fn make_dyn_import_closure(&mut self, native: NativeFn, import_p: JsValue, path: &str) -> JsValue {
        let fn_proto = self.realm.session.borrow().builtin_world().fn_proto_val();
        let mut func = JsObject::new_empty(EMPTY_SHAPE_ID, fn_proto);
        func.set_function(true);
        // SAFETY: native 是合法 NativeFn 函数项。
        func.set_native_fn(Some(unsafe { NativeFnPtr::from_raw(native as *const ()) }));
        func.set_native_arg_count(1);
        let ptr = self.alloc_object(func);
        // SAFETY: alloc_object 返回非空 arena 指针，后续属性分配不改对象地址。
        let obj = unsafe { &mut *ptr };
        let si = self.kernel_core.perm_interner().intern(DYN_IMPORT_PROMISE_PROP).0;
        self.set_or_create_prop_value(obj, si, import_p);
        let psi = self.kernel_core.perm_interner().intern(DYN_IMPORT_PATH_PROP).0;
        let path_val = self.new_string(path);
        self.set_or_create_prop_value(obj, psi, path_val);
        self.add_fn_name_length(obj, "", 1);
        JsValue::from_js_object(ptr)
    }

    /// TLA 桥接 fulfill：模块 promise 结算后从模块记录取命名空间，写回状态盒与
    /// 记录（保留既有导出名快照），resolve import promise。
    fn dyn_import_fulfill(&mut self, _args: &[u8]) -> NativeResult {
        let (import_p, path) = self.dyn_import_closure_props();
        let ns = self
            .get_module_record(&path)
            .map(|r| r.namespace)
            .unwrap_or(JsValue::undefined());
        // 写回状态盒与记录：TLA 结算后二次导入走缓存分支取同一命名空间。
        self.set_module_eval_state(&path, true, ns);
        let _ = self.resolve_promise(import_p, ns);
        NativeResult::Ok(JsValue::undefined())
    }

    /// TLA 桥接 reject：模块 promise 拒绝时以拒绝原因（保原值身份）拒绝 import
    /// promise，并写回状态盒与 Error 记录。拒绝原因在实参区第 0 槽（args[1]，
    /// args[0] 为 receiver 槽）。
    fn dyn_import_reject(&mut self, args: &[u8]) -> NativeResult {
        let (import_p, path) = self.dyn_import_closure_props();
        let reason = self.reg(if args.len() > 1 { args[1] } else { 0 });
        let err = if reason.is_object() {
            reason
        } else {
            oxide_runtime_api::error::create_from_text(self, &oxide_runtime_api::to_string(reason))
        };
        self.set_module_eval_state(&path, true, JsValue::undefined());
        let import_meta = self.get_module_record(&path).and_then(|r| r.import_meta);
        let import_meta_src = self.get_module_record(&path).and_then(|r| r.source_object);
        self.set_module_record(
            &path,
            ModuleRecord {
                namespace: JsValue::undefined(),
                error: Some(err),
                export_names: Vec::new(),
                status: ModuleStatus::Error,
                import_meta,
                source_object: import_meta_src,
                declared_exports: Vec::new(),
            },
        );
        let _ = self.reject_promise(import_p, reason);
        NativeResult::Ok(JsValue::undefined())
    }

    /// TLA defer 桥接 fulfill：合成模块 promise 结算后取其命名空间（含 `__ns`
    /// deferred 导出），写回状态盒并 resolve import promise。
    fn dyn_import_defer_fulfill(&mut self, _args: &[u8]) -> NativeResult {
        let (import_p, path) = self.dyn_import_closure_props();
        let ns = self
            .get_module_record(&path)
            .map(|r| r.namespace)
            .unwrap_or(JsValue::undefined());
        self.set_module_eval_state(&path, true, ns);
        self.dyn_resolve_synthetic_defer(import_p, ns);
        NativeResult::Ok(JsValue::undefined())
    }

    /// 内部反应桥接：直接往 promise 状态盒推 fulfill/reject 两条反应，不经
    /// `Promise.prototype.then`（import.defer 内部调用它会计入用户可见计数）。
    /// handler 置空直通：结算值原样交给能力闭包。
    fn dyn_bridge_promise(&mut self, v: JsValue, import_p: JsValue, fulfill_path: &str, reject_path: &str) {
        let ful = self.make_dyn_import_closure(Self::dyn_import_defer_fulfill, import_p, fulfill_path);
        let rej = self.make_dyn_import_closure(Self::dyn_import_reject, import_p, reject_path);
        let state_ptr = self.promise_state_ptr(v);
        // SAFETY: promise_state_ptr 返回存活状态盒指针；推两条反应，写期间无 GC 搬移。
        unsafe {
            let state = &mut *state_ptr;
            state.reactions.push(oxide_types::promise::PromiseReaction {
                promise: v,
                resolve: ful,
                reject: JsValue::undefined(),
                handler: JsValue::undefined(),
                is_fulfill: true,
            });
            state.reactions.push(oxide_types::promise::PromiseReaction {
                promise: v,
                resolve: JsValue::undefined(),
                reject: rej,
                handler: JsValue::undefined(),
                is_fulfill: false,
            });
        }
    }

    /// 从合成模块命名空间取 `__ns` deferred 导出并 resolve 目标 promise。
    fn dyn_resolve_synthetic_defer(&mut self, target: JsValue, ns: JsValue) {
        let ns_si = self.kernel_core.perm_interner().intern("__ns").0;
        if !ns.is_object() {
            let _ = self.resolve_promise(target, ns);
            return;
        }
        // SAFETY: is_object 保证指针非空。
        let get_r = self.ordinary_get(unsafe { &*ns.as_js_object_ptr() }, ns_si, ns);
        match get_r {
            Ok(defer_ns) => {
                let _ = self.resolve_promise(target, defer_ns);
            }
            Err(e) => {
                let r = self.dyn_err_reason(e);
                let _ = self.reject_promise(target, r);
            }
        }
    }

    /// 在途求值轮询：记录已结算（Evaluated/Error）则 resolve/reject import
    /// promise，未结算再排一轮轮询。
    fn dyn_import_poll(&mut self, _args: &[u8]) -> NativeResult {
        let (import_p, path) = self.dyn_import_closure_props();
        match self.get_module_record(&path) {
            Some(r) if r.status == ModuleStatus::Evaluated => {
                self.set_module_eval_state(&path, true, r.namespace);
                let _ = self.resolve_promise(import_p, r.namespace);
            }
            Some(r) if r.status == ModuleStatus::Error => {
                if let Some(err) = r.error {
                    let _ = self.reject_promise(import_p, err);
                }
            }
            _ => self.dyn_enqueue_poll(import_p, &path),
        }
        NativeResult::Ok(JsValue::undefined())
    }

    /// 读桥接闭包上的 import promise 与模块规范路径两隐藏属性。
    fn dyn_import_closure_props(&mut self) -> (JsValue, String) {
        let callee = self.regs[254];
        if !callee.is_object() {
            return (JsValue::undefined(), String::new());
        }
        // SAFETY: is_object 保证指针非空；只读两 prop，不跨 GC。
        let obj = unsafe { &*callee.as_js_object_ptr() };
        let si = self.kernel_core.perm_interner().intern(DYN_IMPORT_PROMISE_PROP).0;
        let p = self.resolve_property(obj, si).unwrap_or(JsValue::undefined());
        let psi = self.kernel_core.perm_interner().intern(DYN_IMPORT_PATH_PROP).0;
        let path = self
            .resolve_property(obj, psi)
            .map(oxide_runtime_api::to_string)
            .unwrap_or_default();
        (p, path)
    }
}

/// 动态 import 生效 phase：语法 phase 与 options.phase 合并后的结果。
#[derive(Clone, Copy, PartialEq, Eq)]
enum DynImportPhase {
    Default,
    Source,
    Defer,
}

/// 动态 import TLA 桥接闭包的隐藏属性键：import promise 与模块规范路径。
const DYN_IMPORT_PROMISE_PROP: &str = "@@dyn_import_promise";
const DYN_IMPORT_PATH_PROP: &str = "@@dyn_import_path";

/// 动态 import 的文件加载器：相对说明符以 base_dir 为基准解析读磁盘源码；被导入
/// 模块的静态依赖同样经此解析。
struct DynamicImportLoader;

/// 合成 defer importer 的加载器：根路径精确返回根源码，其余说明符走文件加载
/// 口径（相对 join base_dir、绝对去前导斜杠），供根本体与传递依赖解析。
struct DynDeferLoader {
    root_source: String,
    root_path: String,
}

impl oxide_compiler_api::ModuleSourceLoader for DynDeferLoader {
    fn resolve(&mut self, base_dir: &str, specifier: &str) -> Result<(String, String), oxide_diag::CompileError> {
        if specifier == self.root_path {
            return Ok((self.root_source.clone(), self.root_path.clone()));
        }
        let base = std::path::Path::new(base_dir);
        let full = if specifier.starts_with('/') {
            std::path::PathBuf::from(specifier.trim_start_matches('/'))
        } else {
            base.join(specifier)
        };
        let canonical = full.canonicalize().map_err(|e| oxide_diag::CompileError::Unsupported {
            detail: format!("cannot resolve module {specifier}: {e}"),
        })?;
        let content = std::fs::read_to_string(&canonical).map_err(|e| oxide_diag::CompileError::Unsupported {
            detail: format!("cannot read module {specifier}: {e}"),
        })?;
        Ok((content, canonical.to_string_lossy().to_string()))
    }
}

impl oxide_compiler_api::ModuleSourceLoader for DynamicImportLoader {
    fn resolve(&mut self, base_dir: &str, specifier: &str) -> Result<(String, String), oxide_diag::CompileError> {
        let base = std::path::Path::new(base_dir);
        let full = if specifier.starts_with('/') {
            std::path::PathBuf::from(specifier.trim_start_matches('/'))
        } else {
            base.join(specifier)
        };
        let canonical = full.canonicalize().map_err(|e| oxide_diag::CompileError::Unsupported {
            detail: format!("cannot resolve module {specifier}: {e}"),
        })?;
        let content = std::fs::read_to_string(&canonical).map_err(|e| oxide_diag::CompileError::Unsupported {
            detail: format!("cannot read module {specifier}: {e}"),
        })?;
        Ok((content, canonical.to_string_lossy().to_string()))
    }
}

/// 把 flatten 后的子模块子树重编号到平表偏移 `base`：DFS 前序拷贝进 `out`，
/// 槽位 = base + DFS 前序下标。原子树 flat_id 不保证自 1 连续（同步根为 0、
/// 异步占位槽为 0），故先按 DFS 前序建「旧 flat_id → 新槽位」映射，再逐节点
/// 重写 `CREATE_CLOSURE` 的 imm16，`out` 下标对齐平表槽位。
fn rehome_subtree(module: &CompiledModule, base: u32, out: &mut Vec<Arc<CompiledModule>>) {
    let mut dfs: Vec<&CompiledModule> = Vec::new();
    collect_dfs_preorder(module, &mut dfs);
    let mut slot_of: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    for (i, node) in dfs.iter().enumerate() {
        slot_of.insert(node.flat_id, base + i as u32);
    }
    for (i, node) in dfs.iter().enumerate() {
        let new_slot = base + i as u32;
        let mut bytecode = node.bytecode.to_vec();
        for instr in &mut bytecode {
            if opcode::opcode(*instr) == OpCode::CREATE_CLOSURE {
                let old = opcode::imm16(*instr) as u32;
                let new_flat = slot_of.get(&old).copied().unwrap_or(new_slot);
                *instr = opcode::encode(
                    OpCode::CREATE_CLOSURE,
                    opcode::rd(*instr),
                    (new_flat & 0xFF) as u8,
                    ((new_flat >> 8) & 0xFF) as u8,
                );
            }
        }
        let mut rehomed = (*node).clone();
        rehomed.bytecode = Arc::from(bytecode);
        rehomed.flat_id = new_slot;
        out.push(Arc::new(rehomed));
    }
}

/// DFS 前序收集节点（节点自身先于其子树），与 `rehome_subtree` 的 `out` 拷贝序一致。
fn collect_dfs_preorder<'a>(module: &'a CompiledModule, out: &mut Vec<&'a CompiledModule>) {
    out.push(module);
    for sub in &module.sub_modules {
        collect_dfs_preorder(sub, out);
    }
}

/// 派生构造器内直接 eval 体的 super 包装：把顶层语句转块体箭头函数体，挂成派生类
/// `_E` 的静态字段 `_m`（oxc 放行派生类字段初始化器内 super.x；`_E` 在 eval 帧
/// 顶层求值，静态字段箭头经 needs_home_object 从 eval 函数对象继承 home，运行期
/// GetSuperBase = [[GetPrototypeOf]](调用方类原型) = 父类原型），取 `._m` 以 eval 的
/// this 调用。块体容纳任意顶层语句形态（控制语句、var/let/const 声明、顶层 return）。
///
/// 完成值物化：函数体无隐式块完成值返回，末片段按形态承载——表达式、throw 等
/// 可前缀 return 的片段转 `return <片段>;`；顶层 return 片段原样（已承载完成值）；
/// 声明、控制语句、块、标签片段完成值为空或不可前缀 return，原样保留并追加
/// `return undefined;`（控制语句作末片段时支臂完成值丢失，属已知边界）。
///
/// 顶层语句片段以 `\n;\n` 连接：分隔符独占一行，不会被片段末尾的行注释吞掉。
/// 体为空时包成空块（完成值 undefined）。
fn wrap_derived_super_body(code: &str) -> String {
    let (stmts, _) = scan_eval_body(code);
    let mut inner = String::new();
    if let Some((last, rest)) = stmts.split_last() {
        for s in rest {
            inner.push_str(s);
            inner.push_str("\n;\n");
        }
        match fragment_completion_shape(last) {
            FragmentCompletion::Returnable => {
                inner.push_str("return ");
                inner.push_str(last);
                inner.push(';');
            }
            FragmentCompletion::AlreadyReturn => inner.push_str(last),
            FragmentCompletion::Empty => {
                inner.push_str(last);
                inner.push_str("\nreturn undefined;");
            }
        }
    }
    format!("(class _E extends (class{{}}){{ static _m = () => {{\n{inner}\n}}; }})._m.call(this)")
}

/// 末片段的完成值承载形态。
enum FragmentCompletion {
    /// 表达式、throw 等：可直接前缀 return。
    Returnable,
    /// 顶层 return 片段：已承载完成值，原样保留。
    AlreadyReturn,
    /// 声明、控制语句、块、标签：完成值为空或 return 前缀非法，
    /// 原样保留并追加 `return undefined;`。
    Empty,
}

/// 判定末片段的完成值承载形态：按首个词（空白切分）分类。
fn fragment_completion_shape(frag: &str) -> FragmentCompletion {
    let first = frag.split_whitespace().next().unwrap_or("");
    if first == "return" {
        return FragmentCompletion::AlreadyReturn;
    }
    if matches!(first, "var" | "let" | "const" | "class" | "function" | "using") {
        return FragmentCompletion::Empty;
    }
    if matches!(first, "if" | "for" | "while" | "switch" | "do" | "try" | "with")
        || first.starts_with('{')
        || first.ends_with(':')
    {
        return FragmentCompletion::Empty;
    }
    FragmentCompletion::Returnable
}

/// eval 体是否含 super 词引用（token 级判定）：整词 `super`（非更长标识符的子串）
/// 后接 `.`、`[`、`(` 或 `?`（中间跳过空白与注释）。字符串、注释与模板文本里的
/// super 不计，`superclass` 一类标识符不计。
fn body_has_super_reference(code: &str) -> bool {
    scan_eval_body(code).1
}

/// 跨换行的表达式延续前瞻：`at` 起（换行处）跳过空白（含换行与连续空行）与注释
/// （行注释至行尾，块注释可跨行）后看首个非空白记号，是串表达式之后能延续的记号
/// 返回 true。node 的 ASI 判定：换行只在下一记号无法延续前一表达式时才补分号。
///
/// # 边界与前提
/// - 延续集合：`(`、`[`、反引号、`.`、`,`、算术/位运算/比较/赋值运算符、`?`，
///   以及字级 `instanceof` 与 `in`。`=>`、`**`、`>>>` 等多字符记号由首字符覆盖。
/// - `!`、`~`、`:`、`}` 与普通标识符不能延续，返回 false。
/// - 跳到源末尾仍是空白或注释时返回 false。
fn continues_expression_after_newline(b: &[u8], mut at: usize) -> bool {
    // 空白跳过含换行，连续空行一并跳过；注释跳过与指令扫描器串后内层循环一致。
    loop {
        while at < b.len() && (b[at] == b' ' || b[at] == b'\t' || b[at] == b'\r' || b[at] == b'\n') {
            at += 1;
        }
        if at + 1 < b.len() && b[at] == b'/' && b[at + 1] == b'/' {
            while at < b.len() && b[at] != b'\n' {
                at += 1;
            }
            continue;
        }
        if at + 1 < b.len() && b[at] == b'/' && b[at + 1] == b'*' {
            at += 2;
            while at + 1 < b.len() && !(b[at] == b'*' && b[at + 1] == b'/') {
                at += 1;
            }
            at = (at + 2).min(b.len());
            continue;
        }
        break;
    }
    if at >= b.len() {
        return false;
    }
    match b[at] {
        b'(' | b'[' | b'`' | b'.' | b',' | b'+' | b'-' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^' | b'<' | b'>'
        | b'=' | b'?' => true,
        b'i' => is_word_at(b, at, b"instanceof") || is_word_at(b, at, b"in"),
        _ => false,
    }
}

/// 整词匹配：`at` 处是完整单词 `word`（字节比对），且单词后不是标识符字符
/// （字母、数字、`_`、`$`），更长的标识符不计。
fn is_word_at(b: &[u8], at: usize, word: &[u8]) -> bool {
    if !b[at..].starts_with(word) {
        return false;
    }
    let next = at + word.len();
    !(next < b.len() && (b[next].is_ascii_alphanumeric() || b[next] == b'_' || b[next] == b'$'))
}

/// 扫描源头部指令序言，返回三个值：首个非指令记号的偏移（全是指令时等于源长度）、
/// 最后一个指令终结符之后的偏移、最后一个指令是否为无分号的 ASI 形态（是则标记前
/// 需补分号）。指令连续消费：换行结束的串（ASI 指令）之后若还有引号串继续消费，
/// 序言只在非引号记号或源末尾终结。直接 eval 的形态标记插在最后一个指令终结符之后：
/// 标记标签不是指令，插在用户指令之前会终结 oxc 的指令序言，解析期严格检查
/// （catch 受限名等）随之失效；紧随终结符插入不添新行，源码行号与字节偏移不错位。
/// 头部非指令返回 0；串后接表达式延续记号（运算符/括号等，含跨换行）时该串不是指令，
/// 返回串前偏移；字符串未闭合返回源长度（走全指令臂，不插标记，解析器照常报错）。
fn directive_prologue_end(source: &str) -> (usize, usize, bool) {
    let b = source.as_bytes();
    let mut i = 0usize;
    let mut term_end = 0usize;
    let mut needs_semi = false;
    loop {
        // 跳过空白与注释。
        while i < b.len() {
            let c = b[i];
            if c == b' ' || c == b'\t' || c == b'\r' || c == b'\n' {
                i += 1;
            } else if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            } else if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(b.len());
            } else {
                break;
            }
        }
        // 指令条目：引号字符串。
        if i >= b.len() || (b[i] != b'"' && b[i] != b'\'') {
            return (i, term_end, needs_semi);
        }
        let string_start = i;
        let quote = b[i];
        i += 1;
        let mut closed = false;
        while i < b.len() {
            let c = b[i];
            if c == b'\\' {
                i = (i + 2).min(b.len());
                continue;
            }
            if c == quote {
                i += 1;
                closed = true;
                break;
            }
            i += 1;
        }
        if !closed {
            return (i, term_end, needs_semi);
        }
        // 串后判定：跳过同行空白与注释后，分号（分号形指令）消费分号继续；末尾或
        // 换行（ASI 指令）记录终结符位置并跨换行继续消费后续指令；其他字符
        // （运算符/括号/调用等表达式延续）说明该串是指令序言之外的表达式语句，
        // 序言止于串前。
        let mut j = i;
        loop {
            while j < b.len() && (b[j] == b' ' || b[j] == b'\t' || b[j] == b'\r') {
                j += 1;
            }
            if j + 1 < b.len() && b[j] == b'/' && b[j + 1] == b'/' {
                while j < b.len() && b[j] != b'\n' {
                    j += 1;
                }
                continue;
            }
            if j + 1 < b.len() && b[j] == b'/' && b[j + 1] == b'*' {
                j += 2;
                while j + 1 < b.len() && !(b[j] == b'*' && b[j + 1] == b'/') {
                    j += 1;
                }
                j = (j + 2).min(b.len());
                continue;
            }
            break;
        }
        if j < b.len() && b[j] == b';' {
            term_end = j + 1;
            needs_semi = false;
            i = term_end;
            continue;
        }
        if j >= b.len() || b[j] == b'\n' || b[j] == b'\r' {
            // ASI 指令：串本身是终结符。源末尾则序言止于此；换行则跨换行继续，
            // 下一条指令（若存在）由外层循环消费。
            // 换行后首个记号是表达式延续记号时，该串是指令序言之外的表达式语句
            // 起点：返回串前偏移并保留旧终结符值，标记落在整段表达式之前，
            // oxc 把串与后继记号解析成同一表达式（node 对照：换行只在下一记号
            // 无法延续前一表达式时才补分号）。
            if j < b.len() && continues_expression_after_newline(b, j) {
                return (string_start, term_end, needs_semi);
            }
            term_end = i;
            needs_semi = true;
            if j >= b.len() {
                return (i, term_end, needs_semi);
            }
            i = j;
            continue;
        }
        return (string_start, term_end, needs_semi);
    }
}

/// 把直接调用形态的标记标签语句插入 eval 源，返回插入后的源。
///
/// # 步骤
/// 1. 全源皆指令（offset 等于源长）：不插。无声明可免撞检查，完成值保持。
/// 2. 头部无指令（term_end 为 0）：前导空白与注释原样保留，标记插在首个
///    非指令记号之前。前缀含换行时标记落在首记号所在行，源码行号与字节
///    偏移不错位（node 对照：`eval('// c\nx=1')` 的代码与语法错误行号一致）。
/// 3. 头部有指令：标记紧跟最后一个指令终结符插入；最后一个指令是无分号
///    ASI 形态时先补分号。
///
/// # 边界与前提
/// - offset 为首个非指令记号偏移，term_end 为最后指令终结符后偏移，均取自
///   [`directive_prologue_end`] 且落在源内；源可为空（两偏移均 0，走全指令臂）。
/// - 标记是带标签空语句：完成值为空，不改变 eval 完成值；标记标签不是指令，
///   插在用户指令之前会终结 oxc 的指令序言，故有指令时只能插在终结符之后。
fn insert_direct_marker(combined: &str, offset: usize, term_end: usize, needs_semi: bool) -> String {
    if offset == combined.len() {
        return combined.to_string();
    }
    if term_end == 0 {
        return format!(
            "{}{}:;{}",
            &combined[..offset],
            oxide_bytecode::opcode::EVAL_DIRECT_MARKER,
            &combined[offset..]
        );
    }
    let semi = if needs_semi { ";" } else { "" };
    format!(
        "{}{}{}:;{}",
        &combined[..term_end],
        semi,
        oxide_bytecode::opcode::EVAL_DIRECT_MARKER,
        &combined[term_end..]
    )
}

/// eval 体顶层切分与 super 引用检测，单次词法扫描完成。
///
/// 切分：跟踪括号深度、字符串/模板字面量、行/块注释与正则字面量；仅顶层 `;`
/// 视为语句分隔（for(;;) 等内部分号随括号深度保留在片段内），返回各语句 trim 后的
/// 非空片段（保持源码序）。
/// super 检测：整词 `super` 后接下一个有意义字符 `.`、`[`、`(` 或 `?`（跳过空白与
/// 注释）计为引用；模板插值内的 super 词同样计入。
fn scan_eval_body(code: &str) -> (Vec<String>, bool) {
    let b = code.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    let mut prev_meaningful: Option<u8> = None;
    let mut super_seen = false;
    while i < b.len() {
        let c = b[i];
        // 注释
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            continue;
        }
        // 正则字面量：`/` 在表达式位置（前一个有意义字符非标识符/数字/`)`/`]`/`}`）
        if c == b'/' {
            let regex_pos = match prev_meaningful {
                None => true,
                Some(p) => {
                    !(p.is_ascii_alphanumeric()
                        || p == b'_'
                        || p == b')'
                        || p == b']'
                        || p == b'"'
                        || p == b'\''
                        || p == b'`')
                }
            };
            if regex_pos {
                i += 1;
                let mut in_class = false;
                while i < b.len() {
                    let r = b[i];
                    if r == b'\\' {
                        i += 2;
                        continue;
                    }
                    if r == b'[' {
                        in_class = true;
                    } else if r == b']' {
                        in_class = false;
                    } else if (r == b'/' && !in_class) || r == b'\n' {
                        // 正则体内未转义的 `/`（非字符类）或裸换行：正则字面量结束。
                        break;
                    }
                    i += 1;
                }
                i = (i + 1).min(b.len());
                // 跳过后缀标志
                while i < b.len() && b[i].is_ascii_alphabetic() {
                    i += 1;
                }
                prev_meaningful = Some(b'/');
                continue;
            }
        }
        // 字符串
        if c == b'\'' || c == b'"' {
            let quote = c;
            i += 1;
            while i < b.len() && b[i] != quote {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(b.len());
            prev_meaningful = Some(quote);
            continue;
        }
        // 模板字面量（含 ${} 插值）
        if c == b'`' {
            i += 1;
            while i < b.len() {
                let t = b[i];
                if t == b'\\' {
                    i += 2;
                    continue;
                }
                if t == b'`' {
                    i += 1;
                    break;
                }
                if t == b'$' && i + 1 < b.len() && b[i + 1] == b'{' {
                    // 进入插值：递归扫描到配对 `}`（用深度跟踪）
                    i += 2;
                    let mut td = 1i32;
                    while i < b.len() && td > 0 {
                        let u = b[i];
                        if u == b'{' {
                            td += 1;
                        } else if u == b'}' {
                            td -= 1;
                        } else if u == b'`' || u == b'\'' || u == b'"' {
                            // 插值内嵌套字符串：跳到结尾
                            let q = u;
                            i += 1;
                            while i < b.len() && b[i] != q {
                                if b[i] == b'\\' {
                                    i += 1;
                                }
                                i += 1;
                            }
                        } else if u == b's'
                            && b[i..].starts_with(b"super")
                            && prev_ident_byte(b, i)
                            && next_ident_byte(b, i + 5)
                            && super_ref_ahead(code, i + 5)
                        {
                            // 插值内 super 词引用：与顶层同判
                            super_seen = true;
                        }
                        i += 1;
                    }
                    continue;
                }
                i += 1;
            }
            prev_meaningful = Some(b'`');
            continue;
        }
        // 标识符：整词扫描；super 词按后随有意义字符判定引用
        if c.is_ascii_alphabetic() || c == b'_' || c == b'$' {
            let word_start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$') {
                i += 1;
            }
            if &code[word_start..i] == "super" && prev_ident_byte(b, word_start) && super_ref_ahead(code, i) {
                super_seen = true;
            }
            prev_meaningful = b.get(i.wrapping_sub(1)).copied();
            continue;
        }
        // 括号深度
        match c {
            b'(' | b'[' | b'{' => {
                depth += 1;
                prev_meaningful = Some(c);
            }
            b')' | b']' | b'}' => {
                depth -= 1;
                prev_meaningful = Some(c);
            }
            b';' if depth == 0 => {
                let seg = &code[start..i];
                let trimmed = seg.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
                i += 1;
                start = i;
                prev_meaningful = Some(b';');
                continue;
            }
            _ => {
                if !c.is_ascii_whitespace() {
                    prev_meaningful = Some(c);
                }
            }
        }
        i += 1;
    }
    let last = &code[start..];
    let trimmed = last.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
    // 去除末尾空片段由 trim 保证；语句内部分号（depth>0）原样保留在片段里。
    out.retain(|s| !s.is_empty());
    (out, super_seen)
}

/// 标识符前边界：位置 `i` 之前不是标识符字符（i=0 视为边界）。
fn prev_ident_byte(b: &[u8], i: usize) -> bool {
    i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'$')
}

/// 标识符后边界：位置 `i` 处不是标识符字符（越界视为边界）。
fn next_ident_byte(b: &[u8], i: usize) -> bool {
    i >= b.len() || !(b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$')
}

/// super 词之后跳过空白与注释，下一个有意义字符是 `.`、`[`、`(` 或 `?` 时为引用
/// （成员读写、调用与可选链）。无后随字符（super 为体末词）不算。
fn super_ref_ahead(code: &str, from: usize) -> bool {
    let b = code.as_bytes();
    let mut i = from;
    loop {
        if i >= b.len() {
            return false;
        }
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
        } else {
            return matches!(c, b'.' | b'[' | b'(' | b'?');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 多语句顶层切分：声明、控制语句、for(;;)、顶层 return 各成一片段，
    // for(;;) 内部分号随括号深度保留。
    #[test]
    fn scan_eval_body_splits_statements() {
        let (stmts, sup) = scan_eval_body(
            "let x = 1; if (a) { b(); } else { c(); }; for (var i = 0; i < 3; i++) foo(); const z = 1; return super.x;",
        );
        assert_eq!(
            stmts.join("|"),
            "let x = 1|if (a) { b(); } else { c(); }|for (var i = 0; i < 3; i++) foo()|const z = 1|return super.x"
        );
        assert!(sup);
    }

    // 无分号 ASI 形态：两个表达式并入同一片段（块体包装后由 ASI 恢复两条语句）。
    #[test]
    fn scan_eval_body_asi_form_merges_fragments() {
        let (stmts, sup) = scan_eval_body("super.x\nfoo()");
        assert_eq!(stmts, vec!["super.x\nfoo()".to_string()]);
        assert!(sup);
    }

    // super 引用的 token 级判定：整词后接 `.` `[` `(` `?` 计数；
    // 标识符子串（superclass）、字符串、行/块注释里的 super 不计。
    #[test]
    fn body_super_reference_token_level() {
        assert!(body_has_super_reference("super.x"));
        assert!(body_has_super_reference("super[x]"));
        assert!(body_has_super_reference("super()"));
        assert!(body_has_super_reference("super?.x"));
        assert!(body_has_super_reference("super . y"));
        assert!(!body_has_super_reference("var superclass = 1; superclass"));
        assert!(!body_has_super_reference("var s = 'super.x'; s"));
        assert!(!body_has_super_reference("// super.x\nfoo()"));
        assert!(!body_has_super_reference("x /* super.x */ foo()"));
        assert!(!body_has_super_reference("foo()"));
    }

    // 模板插值内的 super 词引用计入检测。
    #[test]
    fn body_super_reference_in_template_interpolation() {
        assert!(body_has_super_reference("`${super.x}`"));
        assert!(!body_has_super_reference("`${x}`"));
    }

    // 包装形态：块体箭头，非末片段以独占一行的 `;` 连接，末片段 return 承载完成值，
    // 末尾取 `._m` 以 this 调用。
    #[test]
    fn wrap_derived_super_body_uses_block_arrow() {
        let wrapped = wrap_derived_super_body("let x = 1; super.x");
        assert!(wrapped.contains("() => {"), "缺块体箭头: {wrapped}");
        assert!(wrapped.contains("let x = 1\n;\nreturn super.x;"), "片段连接错误: {wrapped}");
        assert!(wrapped.ends_with("._m.call(this)"), "末尾调用错误: {wrapped}");
    }

    // 末片段形态：顶层 return 原样；声明与控制语句追加 return undefined。
    #[test]
    fn wrap_derived_super_body_last_fragment_shapes() {
        let ret = wrap_derived_super_body("super.x; return 5");
        assert!(ret.contains("return 5"), "顶层 return 丢失: {ret}");
        assert!(!ret.contains("return undefined"), "多余空完成值: {ret}");
        let decl = wrap_derived_super_body("super.x; let y = 2");
        assert!(decl.contains("let y = 2\nreturn undefined;"), "声明形态错误: {decl}");
        let ctrl = wrap_derived_super_body("super.x; if (a) b()");
        assert!(ctrl.contains("if (a) b()\nreturn undefined;"), "控制语句形态错误: {ctrl}");
    }

    // 控制语句与顶层 return 原样进块体；空体包成空块。
    #[test]
    fn wrap_derived_super_body_control_flow_and_empty() {
        let wrapped = wrap_derived_super_body("if (super.x) return 1; let y = 2;");
        assert!(wrapped.contains("if (super.x) return 1"), "控制语句丢失: {wrapped}");
        assert!(wrapped.contains("let y = 2"), "声明丢失: {wrapped}");
        let empty = wrap_derived_super_body("");
        assert!(empty.contains("() => {"), "空体包装错误: {empty}");
    }

    // 标记插入：头部无指令形态保留前导空白与注释，标记插在首记号之前，
    // 代码行号与 node 对齐（node 对照：eval('// c\nx=1') 的代码在第 2 行）。
    #[test]
    fn insert_direct_marker_preserves_head_prefix() {
        // 前导行注释含换行：前缀原样保留，代码仍在第 2 行。
        let (offset, term_end, needs_semi) = directive_prologue_end("// c\nx=1");
        let src = insert_direct_marker("// c\nx=1", offset, term_end, needs_semi);
        assert_eq!(src, "// c\noxide_eval_direct:;x=1");
        assert_eq!(src.lines().nth(1), Some("oxide_eval_direct:;x=1"), "代码行号偏移: {src}");
        // 前导多行注释：行数不变。
        let (offset, term_end, needs_semi) = directive_prologue_end("// c\n// d\nx=1");
        let src = insert_direct_marker("// c\n// d\nx=1", offset, term_end, needs_semi);
        assert_eq!(src, "// c\n// d\noxide_eval_direct:;x=1");
        // 前导空白与块注释：不添新行，标记同行。
        let (offset, term_end, needs_semi) = directive_prologue_end("  x=1");
        assert_eq!(insert_direct_marker("  x=1", offset, term_end, needs_semi), "  oxide_eval_direct:;x=1");
        let (offset, term_end, needs_semi) = directive_prologue_end("/* c */x=1");
        assert_eq!(
            insert_direct_marker("/* c */x=1", offset, term_end, needs_semi),
            "/* c */oxide_eval_direct:;x=1"
        );
        // 指令形态不回归：ASI 指令补分号后插标记（换行随余部保留），分号形指令链标记在末尾终结符后。
        let (offset, term_end, needs_semi) = directive_prologue_end("\"a\"\ng = 9");
        assert_eq!(
            insert_direct_marker("\"a\"\ng = 9", offset, term_end, needs_semi),
            "\"a\";oxide_eval_direct:;\ng = 9"
        );
        let (offset, term_end, needs_semi) = directive_prologue_end("\"use strict\";x=1");
        assert_eq!(
            insert_direct_marker("\"use strict\";x=1", offset, term_end, needs_semi),
            "\"use strict\";oxide_eval_direct:;x=1"
        );
        // 全指令源不插标记；串后表达式延续形态标记落串前。
        let (offset, term_end, needs_semi) = directive_prologue_end("\"a\"");
        assert_eq!(insert_direct_marker("\"a\"", offset, term_end, needs_semi), "\"a\"");
        let (offset, term_end, needs_semi) = directive_prologue_end("\"a\" + \"b\"");
        assert_eq!(
            insert_direct_marker("\"a\" + \"b\"", offset, term_end, needs_semi),
            "oxide_eval_direct:;\"a\" + \"b\""
        );
    }

    // ASI 跨换行延续：换行后首个记号是表达式延续记号时，串不是指令，序言止于
    // 串前，旧终结符值保留。标识符、串、显式分号不延续，维持 ASI 指令路径。
    #[test]
    fn directive_prologue_asi_continuation_across_newline() {
        // 无前置指令：返回串前偏移 0 与终结符值 0（走头部保留分支）。
        assert_eq!(directive_prologue_end("\"a\"\n(\"b\")"), (0, 0, false));
        // 前置分号形指令：返回第二串的串前偏移与分号后的终结符。
        assert_eq!(directive_prologue_end("\"x\";\n\"a\"\n(\"b\")"), (5, 4, false));
        // 注释跨行与连续空行：前瞻跳过注释后命中延续记号。
        assert_eq!(directive_prologue_end("\"a\"\n// c\n(\"b\")"), (0, 0, false));
        assert_eq!(directive_prologue_end("\"a\"\n/* c */\n(\"b\")"), (0, 0, false));
        assert_eq!(directive_prologue_end("\"a\"\n\n(\"b\")"), (0, 0, false));
        // 字级延续：instanceof 与 in 命中；更长标识符不计。
        assert_eq!(directive_prologue_end("\"a\"\ninstanceof String"), (0, 0, false));
        assert_eq!(directive_prologue_end("\"a\"\nin obj"), (0, 0, false));
        assert_eq!(directive_prologue_end("\"a\"\ninternals"), (4, 3, true));
        // 不延续形态维持现状：标识符与串走 ASI 指令路径。
        assert_eq!(directive_prologue_end("\"a\"\nb"), (4, 3, true));
        assert_eq!(directive_prologue_end("\"a\"\n\"b\""), (7, 7, true));
    }

    /// 全功能 VM 引导：宿主钩子 + 内置注册表 + DefaultCompilerService，供动态
    /// import 运行期用例编译并执行真实模块。
    fn dyn_test_vm() -> Vm {
        use std::sync::Arc;
        oxide_host::register_host_hooks();
        oxide_test262::test262_host::register_host_hook();
        if oxide_runtime_api::builtin_registry().is_none() {
            let mut specs = oxide_builtins_primitives::builtin_specs::build_builtin_specs::<Vm>().into_specs();
            specs.extend(oxide_vm::bindings::builtin_registry::vm_local_builtin_specs());
            let registry: &'static oxide_runtime_api::BuiltinRegistry =
                Box::leak(Box::new(oxide_runtime_api::BuiltinRegistry::new(specs)));
            oxide_runtime_api::register_builtin_registry(registry);
            oxide_builtins_primitives::register_ta_vtable::<Vm>();
        }
        let mut vm = Vm::new();
        vm.set_compiler_service(Arc::new(oxide_compiler::DefaultCompilerService));
        vm
    }

    /// 在临时目录写模块文件并返回规范路径。
    fn dyn_write(dir: &std::path::Path, name: &str, src: &str) -> String {
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, src).unwrap();
        p.canonicalize().unwrap().to_string_lossy().into_owned()
    }

    struct DynMemLoader(std::collections::HashMap<String, String>);
    impl oxide_emit::module::ModuleSourceLoader for DynMemLoader {
        fn resolve(
            &mut self, _base: &str, spec: &str, _attrs: &[(&str, &str)],
        ) -> Result<oxide_emit::module::ResolvedModule, oxide_diag::CompileError> {
            if spec == "<module source>" {
                return Ok(oxide_emit::module::ResolvedModule {
                    source: String::new(),
                    path: "<module source>".to_string(),
                    kind: oxide_emit::module::ModuleKind::Js,
                });
            }
            self.0
                .get(spec)
                .map(|s| oxide_emit::module::ResolvedModule {
                    source: s.clone(),
                    path: spec.to_string(),
                    kind: oxide_emit::module::ModuleKind::Js,
                })
                .ok_or_else(|| oxide_diag::CompileError::Unsupported { detail: format!("no {spec}") })
        }
    }

    /// 读全局对象上的字符串属性（探针）。
    fn dyn_read_global(vm: &mut Vm, name: &str) -> String {
        use oxide_runtime_api::HostKernel;
        let g = vm.global_object();
        let obj = unsafe { &mut *(oxide_types::mem::P::as_ptr(&g) as *mut oxide_types::object::JsObject) };
        let si = vm.kernel_core.perm_interner().intern(name).0;
        let v = vm.resolve_property(obj, si).unwrap_or(JsValue::undefined());
        oxide_runtime_api::to_string(v)
    }

    // TDZ 变体矩阵：TLA/非 TLA、直接读/import 读、嵌套层级。
    fn dyn_tdz_variant(main_src: &str, tla: bool) -> String {
        let dir = std::env::temp_dir().join(format!("oxide_dyn_tdzv_{}_{}", std::process::id(), main_src.len()));
        let _ = dyn_write(&dir, "dep.mjs", "export default 42;\n");
        let main = dyn_write(&dir, "main.mjs", main_src);
        let mut vm = dyn_test_vm();
        let mut loader = DynMemLoader::new_map(&[]);
        let allocator = oxide_parser::Allocator::default();
        let src = std::fs::read_to_string(&main).unwrap();
        let program = oxide_parser::parse_module(&allocator, &src).unwrap();
        let module = oxide_compiler::compiler::Compiler::new()
            .compile_module(&program, &main, &mut loader)
            .unwrap();
        let m = std::sync::Arc::new(module);
        if tla {
            vm.run_tla(&m).unwrap_or(JsValue::undefined());
        } else {
            vm.run(&m).unwrap_or(JsValue::undefined());
        }
        dyn_read_global(&mut vm, "__r")
    }

    #[test]
    fn dyn_repro_assignment_expression_tdz() {
        // 模块级 const 作 import() 说明符（含裸标识符与二元运算）在 TLA 模块嵌套
        // 闭包内读取：捕获扫描须把说明符与 options 实参纳入捕获，否则落 TDZ 占位读。
        let cases = [
            ("const a = './dep.mjs';\nasync function fn() { const ns = await import(a); globalThis.__r = String(ns.default); }\ntry { await fn(); } catch (e) { globalThis.__r = 'ERR:' + e.message; }\n", "42"),
            ("const a = './dep.mjs';\nasync function fn() { const ns = await import(a + ''); globalThis.__r = String(ns.default); }\ntry { await fn(); } catch (e) { globalThis.__r = 'ERR:' + e.message; }\n", "42"),
            ("const a = './dep.mjs';\nasync function fn() { const o = {}; const ns = await import(a, o); globalThis.__r = String(ns.default); }\ntry { await fn(); } catch (e) { globalThis.__r = 'ERR:' + e.message; }\n", "42"),
        ];
        for (i, (src, expect)) in cases.iter().enumerate() {
            let got = dyn_tdz_variant(src, true);
            assert_eq!(&got, expect, "case {i}");
        }
    }

    impl DynMemLoader {
        fn new_map(pairs: &[(String, String)]) -> DynMemLoader {
            DynMemLoader(pairs.iter().cloned().collect())
        }
    }

    // ASI 跨换行延续的插入形态：无前置指令时标记插串前（头部保留分支），有前置
    // 指令时插旧终结符后（终结符分支），串与延续记号留给 oxc 解析成同一表达式。
    #[test]
    fn insert_direct_marker_asi_continuation_shapes() {
        let (offset, term_end, needs_semi) = directive_prologue_end("\"a\"\n(\"b\")");
        assert_eq!(
            insert_direct_marker("\"a\"\n(\"b\")", offset, term_end, needs_semi),
            "oxide_eval_direct:;\"a\"\n(\"b\")"
        );
        let (offset, term_end, needs_semi) = directive_prologue_end("\"x\";\n\"a\"\n(\"b\")");
        assert_eq!(
            insert_direct_marker("\"x\";\n\"a\"\n(\"b\")", offset, term_end, needs_semi),
            "\"x\";oxide_eval_direct:;\n\"a\"\n(\"b\")"
        );
    }
}
