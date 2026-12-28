//! 直接 eval 调用的调用方词法环境物化与传参通道：调用点在实参末尾追加环境、
//! 链、meta 三个隐藏寄存器，运行期剥出后经隐藏实参通道传给 eval 内置，
//! 再转传动态编译入口。本文件钉住通道不破坏既有语义：物化发射在函数帧与
//! 全局脚本域都正常执行，eval 代码的自由标识符先查环境对象属性（环境对象属性优先通道），
//! 未命中回退 eval 自身声明与全局。覆盖：函数内 var 绑定的直接 eval、带用户
//! 实参的直接 eval、eval 内 var 声明落调用方变量环境且 globalThis 不建属性、
//! 严格函数内直接 eval、间接 eval
//! 不变、顶层直接 eval、嵌套函数内直接 eval、eval 内函数声明仍落全局、eval
//! 代码走 eval 编译入口、调用方绑定读写、同名遮蔽时物化收集保留最内层绑定、
//! 全局层名（宿主顶层 var）不进环境对象而回退全局对象属性读写、间接 eval
//! 函数声明对既有可配置全局属性的全重配，以及嵌套 eval 的环境继承：内层
//! 直接 eval 复用外层 eval 帧的环境对象，调用点刷新本帧绑定并构建写回名单。
//! 撞词法检查：函数内直接 eval 的 var/函数声明名撞调用方词法
//! 绑定（let/const/class/块级 let/TDZ 期）抛 SyntaxError，括号形态同判，
//! 嵌套 eval 查调用方名集与外层 eval 帧词法名的并集，形参/var/隔帧不撞。
//! eval 脚本帧作用域 0：eval 帧（间接 eval 与顶层直接 eval）自身
//! 顶层 let 入内层 eval 环境对象与撞词法名集，写回本帧寄存器；TDZ 名以哨兵
//! 串物化，内层读取按 TDZ 语义抛 ReferenceError；var 名仍经 tier 名集排除
//! 回退全局解析；with 交叉形态同判。
//! delete 与写回：调用方物化条目（var/let/TDZ/块级/继承）的 delete
//! 是空操作（false）且值保留（@@nodel 保护名集容器，嵌套路径并入 eval 帧
//! 上下文槽等价名）；eval 自有 var/函数 delete 真删（varEnv 移除口径，带环境
//! 帧清局部寄存器）；eval 自有 let 与块级 let 不可删；嵌套 eval 写回覆盖
//! cell 条目（eval 帧块级 let 被内层闭包捕获的写回流）。
//! eval 帧内嵌套闭包写回：环境标志与 @@env 经 upvalue 注入嵌套帧并在
//! 入口物化，嵌套闭包写泄漏 var、泄漏块函数名、自增/复合赋值同步帧内绑定与
//! 调用方环境，严格嵌套闭包同样写回（node 口径），双层嵌套按捕获位置透传。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use oxide_bytecode::module::CompiledModule;
use oxide_compiler::DefaultCompilerService;
use oxide_runtime_api::{CompilerService, ModuleSourceLoader};

// 本独立目标不用 to_str 与 EvalResult，共享模块的未用导出按目标豁免。
#[allow(dead_code, unused_imports)]
#[path = "support/mod.rs"]
mod support;

/// 探针编译服务：eval 脚本编译只记录发生，不做源码加工。
struct ProbeService {
    eval_seen: AtomicBool,
}

impl CompilerService for ProbeService {
    fn compile_script(&self, source: &str) -> Result<CompiledModule, oxide_diag::CompileError> {
        DefaultCompilerService.compile_script(source)
    }
    fn compile_eval_script(
        &self, source: &str, has_eval_env: bool, with_chain_len: usize, chain_inner: bool, super_derived: bool,
    ) -> Result<CompiledModule, oxide_diag::CompileError> {
        self.eval_seen.store(true, Ordering::SeqCst);
        DefaultCompilerService.compile_eval_script(source, has_eval_env, with_chain_len, chain_inner, super_derived)
    }
    fn compile_module(
        &self, source: &str, module_path: &str, loader: &mut dyn ModuleSourceLoader,
    ) -> Result<CompiledModule, oxide_diag::CompileError> {
        DefaultCompilerService.compile_module(source, module_path, loader)
    }
}

fn run_str(source: &str) -> String {
    let mut vm = support::new_vm_with_default_service();
    let val = support::run(&mut vm, source).unwrap_or_else(|e| {
        let (kind, rest) = e.message.split_once(": ").unwrap_or(("", e.message.as_str()));
        let detail = match kind {
            "parse error" => format!("parse: {}", e.debug),
            "compile error" => format!("compile: {}", e.debug),
            _ => format!("run failed: {rest}"),
        };
        panic!("{detail}\nsource: {source}");
    });
    if val.is_string() {
        // SAFETY: val 是字符串值，其 JsString 指针在 VM 存活期内有效。
        return unsafe { (*val.as_string_ptr()).to_owned_string() };
    }
    format!("{val}")
}

fn assert_str(got: &str, expected: &str, source: &str) {
    assert!(got == expected, "expected {expected:?}, got {got:?}\nsource: {source}");
}

// ── 函数内 var 绑定的直接 eval：物化发射后 eval 正常完成 ──
#[test]
fn direct_eval_in_function_var_binding_completes() {
    let source = "(function(){ var v = 'str1'; return eval('1 + 2'); })()";
    assert_str(&run_str(source), "3", source);
}

// ── 调用方 var 绑定读取：eval 自由标识符经环境对象命中 ──
#[test]
fn direct_eval_reads_caller_var_binding() {
    // 调用方绑定读取：eval 内自由标识符先查调用方词法环境对象（v 是调用方绑定，物化进
    // 环境对象属性），命中即读真实值。
    let source = "(function(){ var v = 'str1'; return eval(\"'str1' === v\"); })()";
    assert_str(&run_str(source), "true", source);
}

// ── 调用方 var 绑定写入：eval 裸写落环境对象属性，调用后写回调用方寄存器 ──
#[test]
fn direct_eval_writes_caller_var_binding() {
    // 调用方绑定写入：eval 内对调用方绑定裸写走 with 动态写臂落环境对象属性；
    // 调用返回后写回序列把属性读回调用方帧的绑定寄存器，调用方 var 见新值。
    let source = "(function(){ var v = 'a'; eval('v = \"b\"'); return v; })()";
    assert_str(&run_str(source), "b", source);
}

// ── eval 自身声明遮蔽调用方同名绑定：静态解析优先 ──
#[test]
fn direct_eval_own_shadowing_wins_over_env() {
    // 调用方 var w 物化进环境对象，eval 自由读 w 命中环境属性读 "outer"；
    // 内层函数声明 var w = 'inner' 遮蔽后读 "inner"。eval 自身声明同名时
    // 判内部走静态解析，不被环境对象属性遮蔽。
    let source = "(function(){ var w = 'outer'; return eval(\"typeof w + ':' + (function(){ var w = 'inner'; return w; })()\"); })()";
    assert_str(&run_str(source), "string:inner", source);
}

// ── 函数内直接 eval 带用户实参：实参与环境、链、meta 寄存器共存 ──
#[test]
fn direct_eval_in_function_with_user_args() {
    let source = "(function(a, b){ return eval('1 + 2', a); })(1, 2)";
    assert_str(&run_str(source), "3", source);
}

// ── 边界：eval 内 var 声明落调用者变量环境，不污染全局属性值 ──
#[test]
fn direct_eval_in_function_var_decl_lands_on_caller_env() {
    // eval 内 var 声明落调用方变量环境（声明 overlay）：调用返回后的自由读经
    // overlay 命中声明值（node 口径 typeof 得 number），全局对象属性不建不写
    // （globalThis.ev_probe_1 保持 undefined）。声明初始化值同样不进全局属性。
    let source =
        "(function(){ eval('var ev_probe_1 = 7'); return typeof ev_probe_1 + ':' + typeof globalThis.ev_probe_1; })()";
    let val = run_str(source);
    assert!(val == "number:undefined", "expected number:undefined, got {val:?}\nsource: {source}");
    // 声明初始化值不进全局属性：全局对象上该属性不存在。
    let source2 = "(function(){ eval('var ev_probe_2 = 7'); return globalThis.ev_probe_2 === undefined; })()";
    assert_str(&run_str(source2), "true", source2);
}

// ── 带环境 eval 的 var 名不建全局属性（属性存在性断言，区分「无属性」与「undefined」）──

#[test]
fn direct_eval_top_level_var_no_global_property() {
    // 顶层 var 落调用方变量环境：globalThis 不建属性（in 与描述符均不见），
    // 调用返回后的自由读经 overlay 命中声明值（node v20.19.2 对照 false:true:7）。
    let source =
        "(function(){ eval('var gp1 = 7'); return ('gp1' in globalThis) + ':' + (Object.getOwnPropertyDescriptor(globalThis, 'gp1') === undefined) + ':' + gp1; })()";
    assert_str(&run_str(source), "false:true:7", source);
}

#[test]
fn direct_eval_bare_var_no_global_property() {
    // 裸 var 无初始化器同形：globalThis 不建属性，调用方读到 undefined 绑定。
    let source =
        "(function(){ eval('var gp2'); return ('gp2' in globalThis) + ':' + (Object.getOwnPropertyDescriptor(globalThis, 'gp2') === undefined) + ':' + typeof gp2; })()";
    assert_str(&run_str(source), "false:true:undefined", source);
}

#[test]
fn direct_eval_block_var_no_global_property() {
    // 块内 var 提升到 eval 的变量环境（即调用方变量环境）：globalThis 不建属性。
    let source =
        "(function(){ eval('{ var gp3 = 3; }'); return ('gp3' in globalThis) + ':' + (Object.getOwnPropertyDescriptor(globalThis, 'gp3') === undefined) + ':' + gp3; })()";
    assert_str(&run_str(source), "false:true:3", source);
}

#[test]
fn direct_eval_for_var_no_global_property() {
    // for 内 var 声明同落调用方变量环境；循环条件立即为假且无增量，
    // 避开裸赋值不写回调用方的已知缺口，调用方读声明值（node 对照 false:true:4）。
    let source =
        "(function(){ eval('for (var gp4 = 4; gp4 < 3;) ;'); return ('gp4' in globalThis) + ':' + (Object.getOwnPropertyDescriptor(globalThis, 'gp4') === undefined) + ':' + gp4; })()";
    assert_str(&run_str(source), "false:true:4", source);
}

// ── 严格函数内直接 eval：严格编译与物化共存 ──
#[test]
fn direct_eval_in_strict_function_completes() {
    let source = "(function(){ 'use strict'; var v = 1; return eval('3 + 4'); })()";
    assert_str(&run_str(source), "7", source);
}

// ── 间接 eval：行为不变 ──
#[test]
fn indirect_eval_unaffected() {
    // 间接 eval 不继承严格性且无环境通道：双层 eval 正常完成。
    let source = "(function(){ var g = eval('eval(\"5 * 5\")'); return g; })()";
    assert_str(&run_str(source), "25", source);
}

// ── 顶层直接 eval：全局脚本域过滤后环境为 undefined ──
#[test]
fn top_level_direct_eval_completes() {
    let source = "eval('1 + 1')";
    assert_str(&run_str(source), "2", source);
}

// ── 嵌套函数内直接 eval：本帧绑定收集不炸 ──
#[test]
fn direct_eval_in_nested_function_completes() {
    // 内帧直接 eval 收集本帧绑定（含外层捕获绑定）；eval 代码自含表达式。
    let source = "(function outer(){ var a = 1; return (function inner(){ var b = 2; return eval('2 + 3'); })(); })()";
    assert_str(&run_str(source), "5", source);
}

// ── 边界：eval 内函数声明落调用者变量环境，不污染全局属性值 ──
#[test]
fn direct_eval_in_function_func_decl_lands_on_caller_env() {
    // eval 内函数声明落调用方变量环境（声明 overlay）：调用返回后的自由读经
    // overlay 命中函数值（node 口径 typeof 得 function），全局对象属性不建不写。
    let source = "(function(){ eval('function ef_probe(){ return 9; }'); return typeof ef_probe + ':' + typeof globalThis.ef_probe; })()";
    let val = run_str(source);
    assert!(val == "function:undefined", "expected function:undefined, got {val:?}\nsource: {source}");
    let source2 =
        "(function(){ eval('function ef_probe2(){ return 9; }'); return globalThis.ef_probe2 === undefined; })()";
    assert_str(&run_str(source2), "true", source2);
}

// ── 编译探针：直接 eval 经 compile_eval_script 入口 ──
#[test]
fn direct_eval_goes_through_eval_compile_entry() {
    let service = Arc::new(ProbeService {
        eval_seen: AtomicBool::new(false),
    });
    let mut vm = support::new_vm_with_default_service();
    vm.set_compiler_service(service.clone());
    let source = "(function(){ var v = 1; return eval('42'); })()";
    support::run(&mut vm, source).expect("run");
    assert!(service.eval_seen.load(Ordering::SeqCst), "eval 代码须走 compile_eval_script 入口");
}

// ── 遮蔽判别：全局脚本域同名 var 与函数内同名 var 遮蔽，eval 读函数内值 ──
#[test]
fn direct_eval_reads_innermost_binding_when_global_var_shadows() {
    // 全局脚本域顶层 var v 与函数内 var v 同名：物化收集只保留最内层（函数内）
    // 绑定，eval 自由读 v 命中函数内真实值。外层同名绑定被遮蔽不物化。
    let source = "var v = 'str'; (function(){ var v = 'str1'; return eval(\"'str1' === v\"); })()";
    assert_str(&run_str(source), "true", source);
}

// ── 遮蔽判别：嵌套函数帧内层遮蔽外层，eval 读最内层值 ──
#[test]
fn direct_eval_reads_innermost_binding_in_nested_function() {
    // 外层函数 var w 与内层函数 var w 同名：内层帧物化收集保留内层（最内层）
    // 绑定，eval 自由读 w 命中内层真实值。
    let source =
        "(function(){ var w = 'outer'; return (function(){ var w = 'inner'; return eval(\"'inner' === w\"); })(); })()";
    assert_str(&run_str(source), "true", source);
}

// ── 遮蔽判别：全局 var 与函数内 var 同名，eval 读到的是函数内值而非全局旧值 ──
#[test]
fn direct_eval_env_binding_shadows_global_var_value() {
    // 判别力核心：若物化收集误取外层（全局）绑定，eval 读到全局旧值 'str'，
    // 本用例返回 false。命中函数内绑定才返回 true。
    let source = "var g = 'global'; (function(){ var g = 'local'; return eval(\"g === 'local'\"); })()";
    assert_str(&run_str(source), "true", source);
}

// ── 全局层名回退：函数帧内严格直接 eval 写宿主顶层 var 落全局对象属性 ──
#[test]
fn direct_eval_strict_writes_global_tier_name_to_global_property() {
    // 全局层名（宿主顶层 var）不进环境对象：写回退全局对象自有属性（严格模式
    // 运行期在位检查），调用方读经全局属性见新值。此前写落环境快照丢失、
    // 严格模式编译期误抛 ReferenceError。
    let source = "var gtier = 1; (function(){ 'use strict'; var local = 7; eval('gtier = 42'); return gtier; })()";
    assert_str(&run_str(source), "42", source);
}

// ── 全局层名回退：sloppy 函数帧内直接 eval 写宿主顶层 var 同形落全局属性 ──
#[test]
fn direct_eval_sloppy_writes_global_tier_name_to_global_property() {
    let source = "var gsr = 1; (function(){ var local = 7; eval('gsr = 44'); return gsr; })()";
    assert_str(&run_str(source), "44", source);
}

// ── 严格直接 eval 写全局对象缺失名：运行期抛 ReferenceError ──
#[test]
fn direct_eval_strict_undeclared_missing_name_throws_reference() {
    let source = "(function(){ 'use strict'; var local = 7; var r; \
        try { eval('gtier_missing_xyz = 1'); r = 'no-throw'; } \
        catch (e) { r = e instanceof ReferenceError ? 'ref' : 'other'; } \
        return r; })()";
    assert_str(&run_str(source), "ref", source);
}

// ── 顶层严格直接 eval（无环境对象）写既有全局属性：回退更值不抛 ──
#[test]
fn top_level_strict_eval_writes_existing_global_property() {
    let source = "var hprop = 1; eval(\"'use strict'; hprop = 8; String(hprop)\")";
    assert_str(&run_str(source), "8", source);
}

// ── 间接 eval 函数声明初始化既有可配置全局属性：CreateGlobalFunctionBinding 全重配 ──
#[test]
fn indirect_eval_func_decl_redefines_configurable_global_property() {
    // 既有属性 configurable:true（不可写不可枚举）：函数声明初始化全重配为
    // {可写, 可枚举, 可配置}，声明前读取经全局属性见函数值。此前走 PutValue
    // 语义在不可写属性上静默 no-op，描述符与值均不更新。
    let source = "var initial = null; \
        Object.defineProperty(globalThis, 'fdb_c', { enumerable: false, writable: false, configurable: true }); \
        (0, eval)('initial = fdb_c; function fdb_c() { return 345; }'); \
        var d = Object.getOwnPropertyDescriptor(globalThis, 'fdb_c'); \
        d.writable + ':' + d.enumerable + ':' + d.configurable + ':' + (typeof initial === 'function' && initial() === 345)";
    assert_str(&run_str(source), "true:true:true:true", source);
}

// ── 写回：函数内 var 绑定被 eval 裸写后，调用方寄存器见新值 ──
#[test]
fn direct_eval_writeback_var_binding() {
    // eval 裸写 g2 落环境对象属性，调用后的写回序列把属性读回调用方帧的绑定
    // 寄存器，调用方读取见新值。
    let source = "(function(){ var g2 = 1; eval('g2 = 44'); return g2; })()";
    assert_str(&run_str(source), "44", source);
}

// ── 写回：严格 eval 代码同走写回 ──
#[test]
fn direct_eval_writeback_strict_eval() {
    // eval 源码带严格指令：裸写同样落环境对象属性并写回调用方寄存器。
    let source = "(function(){ var g2 = 1; eval('\"use strict\"; g2 = 44'); return g2; })()";
    assert_str(&run_str(source), "44", source);
}

// ── 写回：let 绑定与形参绑定同走寄存器路径 ──
#[test]
fn direct_eval_writeback_let_and_param() {
    // 未被捕获的 let 绑定持普通寄存器，与 var 同路径写回。
    let source_let = "(function(){ let g2 = 1; eval('g2 = 44'); return g2; })()";
    assert_str(&run_str(source_let), "44", source_let);
    // 形参绑定持本帧寄存器，同样写回。
    let source_param = "(function(g2){ eval('g2 = 44'); return g2; })(1)";
    assert_str(&run_str(source_param), "44", source_param);
}

// ── 写回：内层遮蔽判别，自声明绑定不被误判为继承副本 ──
#[test]
fn direct_eval_writeback_innermost_shadowing() {
    // 内层帧自声明 var w 的寄存器不低于本帧保留寄存器起点，写回命中内层绑定；
    // 外层同名绑定经继承进内层作用域时持父帧寄存器，被寄存器过滤剔除不参与写回。
    let source =
        "(function(){ var w = 'outer'; return (function(){ var w = 'inner'; eval('w = \"mid\"'); return w; })(); })()";
    assert_str(&run_str(source), "mid", source);
}

// ── 写回：被捕获绑定经 cell 写回，eval 的写对调用方与捕获闭包同时可见 ──
#[test]
fn direct_eval_writeback_captured_binding_keeps_cell() {
    // m 被箭头函数捕获由 cell 承载：物化读 cell 现值入环境对象，eval 写环境属性后
    // 调用点读回 cell（哨兵守卫：TDZ 期哨兵不写回），m 与 f() 同见 44（node 口径）。
    let source = "(function(){ let m = 1; let f = () => m; eval('m = 44'); return m + f(); })()";
    assert_str(&run_str(source), "88", source);
}

// ── 写回：eval 抛错时展开跳过写回（与 V8 部分写入语义的偏差，钉现状） ──
#[test]
fn direct_eval_writeback_skipped_on_eval_throw() {
    // g2 = 44 已落环境对象属性后 eval 抛错：异常展开跳过调用指令后的写回
    // 序列，调用方帧仍读旧值 1。V8 的部分写入语义得 44，修复需要 VM 层
    // 异常钩子，当前按展开跳过钉住。
    let source = "(function(){ var g2 = 1; try { eval('g2 = 44; throw 1'); } catch (e) {} return g2; })()";
    assert_str(&run_str(source), "1", source);
}

// ── 写回：循环每轮的物化与写回都生效 ──
#[test]
fn direct_eval_writeback_per_loop_iteration() {
    // 每轮直接 eval 都重新物化环境对象并从寄存器快照读 g2，写回更值寄存器，
    // 三轮累加得 3。
    let source = "(function(){ var g2 = 0; for (var i = 0; i < 3; i++) { eval('g2 = g2 + 1'); } return g2; })()";
    assert_str(&run_str(source), "3", source);
}

// ── 读改写：eval 自身顶层 var 的自增/自减（槽路径）写回调用方变量环境 ──
#[test]
fn direct_eval_writeback_update_postfix() {
    // v 声明在 eval 顶层落调用方 varEnv：后缀自增落 eval 槽后同步写环境对象与
    // overlay，调用返回后读见 1（node v20.19.2 对照）。
    let source = "(function(){ eval('var v = 0; v++;'); return v; })()";
    assert_str(&run_str(source), "1", source);
}

#[test]
fn direct_eval_writeback_update_prefix() {
    // 前缀形新值直接落槽寄存器，写回取同一寄存器。
    let source = "(function(){ eval('var v = 0; ++v'); return v; })()";
    assert_str(&run_str(source), "1", source);
}

#[test]
fn direct_eval_writeback_update_decrement() {
    // 自减与自增同形：初值 2 自减后调用方读见 1。
    let source = "(function(){ eval('var v = 2; v--;'); return v; })()";
    assert_str(&run_str(source), "1", source);
}

// ── 读改写：eval 自身顶层 var 的复合赋值写回 ──
#[test]
fn direct_eval_writeback_compound_assign() {
    // 复合赋值是独立读改写指令序列：v+=2、v-=2、v*=2 各自写回（node 对照 3/3/6）。
    let source_add = "(function(){ eval('var v = 1; v += 2'); return v; })()";
    assert_str(&run_str(source_add), "3", source_add);
    let source_sub = "(function(){ eval('var v = 5; v -= 2'); return v; })()";
    assert_str(&run_str(source_sub), "3", source_sub);
    let source_mul = "(function(){ eval('var v = 3; v *= 2'); return v; })()";
    assert_str(&run_str(source_mul), "6", source_mul);
}

// ── 读改写：for 更新段与循环体的自增写回 ──
#[test]
fn direct_eval_writeback_for_update_and_body() {
    // for 更新段 i++ 与体内 i++ 都是自增形：调用方读 for 变量见终值（node 对照 3）。
    let source_update = "(function(){ eval('var iu = 0; for (; iu < 3; iu++) {}'); return iu; })()";
    assert_str(&run_str(source_update), "3", source_update);
    let source_body = "(function(){ eval('var ib = 0; for (;;) { ib++; if (ib >= 3) break; }'); return ib; })()";
    assert_str(&run_str(source_body), "3", source_body);
}

// ── 读改写：被 eval 内闭包捕获的名走 cell 路径写回 ──
#[test]
fn direct_eval_writeback_captured_update() {
    // v 被 eval 内闭包捕获由 cell 承载：自增与复合赋值经 cell 写后同形写回
    // （node 对照 1 与 3）。
    let source_update = "(function(){ eval('var v = 0; (function(){ v; }); v++;'); return v; })()";
    assert_str(&run_str(source_update), "1", source_update);
    let source_compound = "(function(){ eval('var v = 1; (function(){ v; }); v += 2'); return v; })()";
    assert_str(&run_str(source_compound), "3", source_compound);
}

// ── 读改写：后缀形表达式值不回归 ──
#[test]
fn direct_eval_writeback_postfix_value_unchanged() {
    // 后缀形表达式值是旧值：eval 返回 0，写回只追加指令不改返回值。
    let source = "(function(){ return eval('var v = 0; v++'); })()";
    assert_str(&run_str(source), "0", source);
}

// ── 读改写：严格 eval 的 var 是局部绑定，不写回 ──
#[test]
fn direct_eval_writeback_strict_eval_local() {
    // 严格指令压掉写回守卫：自增只落 eval 局部槽，调用方自由读 undefined。
    let source = "(function(){ eval('\"use strict\"; var v = 0; v++;'); return typeof v; })()";
    assert_str(&run_str(source), "undefined", source);
}

// ── 读改写：未声明名走隐式全局臂，驻留判定不写回 ──
#[test]
fn direct_eval_writeback_undeclared_implicit_global() {
    // 未声明名 v = 5 落隐式全局属性，v++ 走隐式全局臂读旧值更值，
    // 调用方读见 6（node 对照）；写回守卫经 is_implicit 门排除。
    let source = "(function(){ eval('v5 = 5; v5++'); return v5; })()";
    assert_str(&run_str(source), "6", source);
}

// ── 读改写：逻辑赋值短路通过的写写回（||=、&&=、??=） ──
#[test]
fn direct_eval_writeback_logical_assign() {
    // 短路通过时新值写回调用方变量环境（node 对照：v=0 的 ||= 得 2、v=1 的
    // &&= 得 2、v=null 的 ??= 得 2）；短路未通过不写，调用方见声明初值。
    let source_or = "(function(){ eval('var v = 0; v ||= 2'); return v; })()";
    assert_str(&run_str(source_or), "2", source_or);
    let source_or_keep = "(function(){ eval('var v = 1; v ||= 2'); return v; })()";
    assert_str(&run_str(source_or_keep), "1", source_or_keep);
    let source_and = "(function(){ eval('var v = 1; v &&= 2'); return v; })()";
    assert_str(&run_str(source_and), "2", source_and);
    let source_nullish = "(function(){ eval('var v = null; v ??= 2'); return v; })()";
    assert_str(&run_str(source_nullish), "2", source_nullish);
}

#[test]
fn direct_eval_writeback_logical_captured() {
    // 被 eval 内闭包捕获的名走 cell 路径，逻辑赋值写回同形（node 对照 2）。
    let source = "(function(){ eval('var v = 0; (function(){ v; }); v ||= 2'); return v; })()";
    assert_str(&run_str(source), "2", source);
}

// ── 嵌套 eval：内层直接 eval 继承外层 eval 帧的环境对象 E1 ──

// ── 嵌套：内层读外层 eval 的 var 声明（test262 global-env-rec-eval 形状） ──
#[test]
fn nested_eval_reads_outer_eval_var_decl() {
    // 外层 eval 的 var 声明写 E1 属性；内层 eval 的环境层就是 E1 本身，
    // 声明名经环境属性命中，不再按无环境编译落全局解析。
    let source =
        "(function(){ var g5 = 'str1'; var r = eval(\"var g5 = 'str2'; eval(\\\"'str2' === g5\\\")\"); return r; })()";
    assert_str(&run_str(source), "true", source);
}

// ── 嵌套：eval var 声明遮蔽调用方局部，内层读见声明值 ──
#[test]
fn nested_eval_shadow_of_caller_var() {
    let source = "(function(){ var n = 'local'; return eval(\"var n = 'outer'; eval('n')\"); })()";
    assert_str(&run_str(source), "outer", source);
}

// ── 嵌套：外层 eval 裸写调用方接收名后内层读 ──
#[test]
fn nested_eval_reads_received_name_write() {
    // nn 是调用方绑定（物化进 E1）：外层 eval 裸写经环境层落 E1 属性，
    // 内层 eval 继承 E1 读到更值；调用方写回名单在调用返回后把更值读回寄存器。
    let source = "(function(){ var nn = 'localX'; return eval(\"nn = 'x2'; eval('nn')\"); })()";
    assert_str(&run_str(source), "x2", source);
}

// ── 嵌套：内层声明对外层 eval 可见（Q4 形状） ──
#[test]
fn nested_eval_inner_decl_visible_to_outer() {
    // 内层 eval 的 var 声明写 E1 属性（向外可见性）：外层 eval 读 zq 经
    // 环境层命中内层声明值。
    let source = "(function(){ return eval(\"eval('var zq = 42;'); typeof zq\"); })()";
    assert_str(&run_str(source), "number", source);
}

// ── 嵌套：函数自身 let 经嵌套 eval 读（合成形参与 builtin 槽撞色守卫） ──
#[test]
fn nested_eval_reads_caller_own_let() {
    // x 是调用方帧自身词法声明（物化进 E1）；外层 eval 帧引用 eval 内置，
    // 其 builtin 镜像槽与合成形参曾同占一个物理槽（压帧实参拷贝后被 builtin
    // 重载覆写），让色后 E1 完整抵达内层帧。
    let source = "(function(){ let x = 'lx3'; return eval(\"eval('x')\"); })()";
    assert_str(&run_str(source), "lx3", source);
}

// ── 嵌套：内层裸写外层 eval 自身声明，外层读回更值 ──
#[test]
fn nested_eval_writeback_to_outer_decl() {
    // v7 = 5 经环境层落 E1 属性；调用返回后写回序列把 E1 现值读回外层帧
    // 寄存器，外层静态读（内部绑定）见更值。
    let source = "(function(){ return eval(\"var v7 = 1; eval('v7 = 5'); v7\"); })()";
    assert_str(&run_str(source), "5", source);
}

// ── 嵌套：var 更值后内层读见最新值（调用点刷新） ──
#[test]
fn nested_eval_reads_refreshed_var_value() {
    // v = 2 是寄存器更值（不落 E1）；内层调用点的刷新序列把寄存器现值写回
    // E1 属性，内层读到 2 而非声明时的 1。
    let source = "(function(){ return eval(\"var v = 1; v = 2; eval('v')\"); })()";
    assert_str(&run_str(source), "2", source);
}

// ── 嵌套：eval 帧自身 let/const 声明经内层 eval 读 ──
#[test]
fn nested_eval_reads_outer_let_and_const() {
    let source_let = "(function(){ return eval(\"let lv = 1; eval('lv')\"); })()";
    assert_str(&run_str(source_let), "1", source_let);
    let source_const = "(function(){ return eval(\"const cv = 3; eval('cv')\"); })()";
    assert_str(&run_str(source_const), "3", source_const);
}

// ── 嵌套：eval 帧块级声明经内层 eval 读（调用点扩展 E1） ──
#[test]
fn nested_eval_reads_outer_block_let() {
    let source = "(function(){ var z = 0; return eval(\"{ let bb = 'blk2'; eval('bb'); }\"); })()";
    assert_str(&run_str(source), "blk2", source);
}

// ── 嵌套：函数帧包裹的顶层形状（调用方帧存在时内层仍读外层声明） ──
#[test]
fn nested_eval_function_frame_wrapped() {
    let source = "(function(){ return eval(\"var qB = 'B'; eval('qB')\"); })()";
    assert_str(&run_str(source), "B", source);
}

// ── 撞词法检查：运行结果提取，错误消息形态 "SyntaxError:…" ──
fn run_outcome(source: &str) -> Result<String, String> {
    let mut vm = support::new_vm_with_default_service();
    let val = match support::run(&mut vm, source) {
        Ok(val) => val,
        Err(e) => {
            let (kind, rest) = e.message.split_once(": ").unwrap_or(("", e.message.as_str()));
            match kind {
                "parse error" => panic!("parse: {}", e.debug),
                "compile error" => panic!("compile: {}", e.debug),
                _ => return Err(rest.to_string()),
            }
        }
    };
    if val.is_string() {
        // SAFETY: val 是字符串值，其 JsString 指针在 VM 存活期内有效。
        Ok(unsafe { (*val.as_string_ptr()).to_owned_string() })
    } else {
        Ok(format!("{val}"))
    }
}

/// 断言源码抛 SyntaxError 且消息含指定标识符的已声明文案（node 20.19.2 对照）。
fn assert_collision(source: &str, name: &str) {
    let err = match run_outcome(source) {
        Ok(v) => panic!("expected collision SyntaxError, got ok: {v:?}\nsource: {source}"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("SyntaxError")
            && err
                .to_string()
                .contains(&format!("Identifier '{name}' has already been declared")),
        "expected SyntaxError Identifier '{name}' has already been declared, got {err:?}\nsource: {source}"
    );
}

// ── 抛错形态：同帧 let 撞 ──
#[test]
fn direct_eval_collision_caller_let() {
    assert_collision("(function(){ let y = 1; eval(\"var y = 2\"); return y; })()", "y");
}

// ── 抛错形态：同帧 const 撞 ──
#[test]
fn direct_eval_collision_caller_const() {
    assert_collision("(function(){ const y = 1; eval(\"var y = 2\"); return y; })()", "y");
}

// ── 抛错形态：同块块级 let 撞 ──
#[test]
fn direct_eval_collision_block_let() {
    assert_collision("(function(){ { let y = 1; eval(\"var y = 2\"); } return 1; })()", "y");
}

// ── 抛错形态：TDZ 期块级 let 撞（声明在 eval 之后，预声明占位即命中） ──
#[test]
fn direct_eval_collision_block_let_tdz() {
    assert_collision("(function(){ { eval(\"var y = 2\"); let y = 1; } return 1; })()", "y");
}

// ── 抛错形态：class 名撞 ──
#[test]
fn direct_eval_collision_class_name() {
    assert_collision("(function(){ class Y {} eval(\"var Y = 2\"); return 1; })()", "Y");
}

// ── 抛错形态：eval 函数声明名撞调用方 let ──
#[test]
fn direct_eval_collision_func_decl_caller_let() {
    assert_collision("(function(){ let f = 1; eval(\"function f(){}\"); return 1; })()", "f");
}

// ── 抛错形态：括号形态同帧 let 撞（剥括号后走直接调用协议） ──
#[test]
fn direct_eval_collision_paren_form() {
    assert_collision("(function(){ let y = 1; (eval)(\"var y = 2\"); return y; })()", "y");
}

// ── 抛错形态：嵌套 eval 撞外层 eval 帧自身的 let（并集刷新的本帧增量） ──
#[test]
fn nested_eval_collision_outer_eval_frame_let() {
    assert_collision("(function(){ return eval(\"let z = 1; eval(\\\"var z = 2\\\"); 42\"); })()", "z");
}

// ── 抛错形态：嵌套 eval 撞原始调用方函数帧的 let（并集刷新的既有部分） ──
#[test]
fn nested_eval_collision_caller_frame_let() {
    assert_collision("(function(){ let w = 1; return eval(\"eval(\\\"var w = 2\\\"); 42\"); })()", "w");
}

// ── 抛错形态：嵌套并集两侧同时在场，调用方 let 命中 ──
#[test]
fn nested_eval_collision_union_both_sides() {
    assert_collision(
        "(function(){ let w = 1; return eval(\"let z = 1; eval(\\\"var w = 2\\\"); 42\"); })()",
        "w",
    );
}

// ── 不撞：形参撞（eval var 直接覆盖形参绑定，node 得 2） ──
#[test]
fn direct_eval_param_collision_overwrites() {
    let source = "(function(y){ eval(\"var y = 2\"); return y; })(1)";
    assert_str(&run_str(source), "2", source);
}

// ── 不撞：var 撞 var（同一 var 环境重声明，node 得 2） ──
#[test]
fn direct_eval_var_collision_var() {
    let source = "(function(){ var y = 1; eval(\"var y = 2\"); return y; })()";
    assert_str(&run_str(source), "2", source);
}

// ── 不撞：函数声明名撞调用方 var（node 得 function） ──
#[test]
fn direct_eval_func_decl_vs_caller_var() {
    let source = "(function(){ var f = 1; eval(\"function f(){}\"); return typeof f; })()";
    assert_str(&run_str(source), "function", source);
}

// ── 不撞：闭包隔一帧 let（函数帧截断，node 得 2） ──
#[test]
fn direct_eval_closure_frame_cut() {
    let source = "(function outer(){ let a = 1; return (function inner(){ return eval(\"var a = 2; a\"); })(); })()";
    assert_str(&run_str(source), "2", source);
}

// ── 不撞：弹出块级 let（块环境已弹，不撞；eval var 声明落调用方变量环境，
// 调用返回后的自由读经 overlay 命中声明值，与 node 一致） ──
#[test]
fn direct_eval_popped_block_let_no_collision() {
    let source = "(function(){ { let c = 1; } eval(\"var c = 2\"); return typeof c; })()";
    assert_str(&run_str(source), "number", source);
}

// ── 不撞：严格直接 eval（strict 臂无撞词法检查，调用方 let 原值不变） ──
#[test]
fn direct_eval_strict_no_collision_check() {
    let source = "(function(){ \"use strict\"; let y = 1; eval(\"var y = 2\"); return y; })()";
    assert_str(&run_str(source), "1", source);
}

// ── 误抛回归门：函数帧裸 eval 撞全局 let 不抛（空绑定集函数帧靠 eval 占位绑定
// 保持环境非空，走名字集臂；node 得 1） ──
#[test]
fn direct_eval_global_let_no_false_throw() {
    let source = "let gk = 0; (function(){ return eval(\"var gk = 1; gk\"); })()";
    assert_str(&run_str(source), "1", source);
}

// ── 误抛回归门：函数帧括号 eval 撞全局 let 不抛（剥括号后环境协议激活） ──
#[test]
fn direct_eval_paren_global_let_no_false_throw() {
    let source = "let gk2 = 0; (function(){ return (eval)(\"var gk2 = 1; gk2\"); })()";
    assert_str(&run_str(source), "1", source);
}

// ── 误抛回归门：顶层直接 eval 撞全局 let 照旧抛（0xF6 全局镜像臂不回退） ──
#[test]
fn top_level_direct_eval_global_let_collision_throws() {
    assert_collision("let gk3 = 0; eval(\"var gk3 = 1\")", "gk3");
}

// ── 调用方 with 链接入 eval 解析链 ──

// ── Q5：with 独有名在 eval 内读命中域对象（函数帧调用方） ──
#[test]
fn direct_eval_reads_caller_with_object_name() {
    // wo 是 with 域对象独有名：调用点 with 栈打包成链数组传入 eval 帧，
    // 预置成 with 层先于环境对象与静态回退参与解析，命中域对象属性。
    let source = "(function(){ with({wo:'WONLY'}){ return eval('wo'); } })()";
    assert_str(&run_str(source), "WONLY", source);
}

// ── Q5 顶层形态：调用方帧不存在（环境 undefined）时 with 链仍携带 ──
#[test]
fn top_level_direct_eval_reads_with_object_name() {
    // 顶层脚本直接 eval：物化过滤后环境对象为空集写 undefined，但 with 链
    // 独立于环境通道，预置成唯一 with 层，自由名解析命中域对象。
    let source = "with({wo2:'WONLY2'}){ eval('wo2') }";
    assert_str(&run_str(source), "WONLY2", source);
}

// ── P5b：with 域对象与调用方局部同名，eval 读命中域对象 ──
#[test]
fn direct_eval_with_object_shadows_caller_local() {
    // 调用方 var n 物化进环境对象（值 str1），with 域对象 n=str2：解析由内
    // 向外先查链层，命中域对象得 str2，环境快照不遮蔽。
    let source = "(function(){ var n = 'str1'; with({n:'str2'}){ return eval('n'); } })()";
    assert_str(&run_str(source), "str2", source);
}

// ── P6：with 内 eval 赋值写域对象，调用方局部保持原值 ──
#[test]
fn direct_eval_with_write_lands_on_object() {
    // 赋值命中链层写域对象 w.n=written；环境对象 E1.n 保持调用时刻快照 str1，
    // 写回名单读回 str1，调用方局部不变。node 对照 [str1, written]。
    let source = "(function(){ var n = 'str1'; var w = {n:'str2'}; with(w){ eval('n = \"written\"'); } return n + ':' + w.n; })()";
    assert_str(&run_str(source), "str1:written", source);
}

// ── eval 自身声明遮蔽 with 域对象：内部绑定判定优先 ──
#[test]
fn direct_eval_own_decl_shadows_with_object() {
    // eval 内 var n 是内部绑定走静态解析（eval 自身 var 环境最内），不被
    // with 域对象属性遮蔽。node 对照 own。
    let source = "(function(){ with({n:'str2'}){ return eval(\"var n = 'own'; n\"); } })()";
    assert_str(&run_str(source), "own", source);
}

// ── 嵌套：with 内嵌套 eval 继承调用方 with 链（跳过环境层打包） ──
#[test]
fn nested_eval_inherits_caller_with_chain() {
    // 外层 eval 帧预置链层后，内层 eval 调用点的打包跳过第 0 层环境层，
    // 链层原样传递，内层读 n 命中域对象 str2。
    let source = "(function(){ var n = 'str1'; with({n:'str2'}){ return eval(\"eval('n')\"); } })()";
    assert_str(&run_str(source), "str2", source);
}

// ── 闭包隔帧：with 内嵌套函数的直接 eval 继承唤醒的 with 层 ──
#[test]
fn direct_eval_in_closure_under_with_inherits_chain() {
    // 内层函数的 with 层经快照唤醒为 upvalue 层，直接 eval 调用点打包经
    // LOAD_UPVALUE 取域对象现值，eval 帧命中域对象。
    let source = "(function(){ with({n:'str2'}){ return (function(){ return eval('n'); })(); } })()";
    assert_str(&run_str(source), "str2", source);
}

// ── 链未命中回退：with 内 eval 读缺失名走静态回退臂 ──
#[test]
fn direct_eval_with_miss_falls_back_to_static() {
    // 域对象无 wo_missing：链层全部未命中落静态回退，eval 自由名按全局解析，
    // typeof 对缺失名求值 undefined 不抛。
    let source = "(function(){ with({wo3:1}){ return eval(\"typeof wo3_missing\"); } })()";
    assert_str(&run_str(source), "undefined", source);
}

// ── eval 脚本帧作用域 0 词法名入内层环境对象 ──

// ── 间接 eval 帧自身顶层 let 对内层直接 eval 可见 ──
#[test]
fn eval_script_frame_scope0_let_visible_to_inner_eval() {
    let source = "(0,eval)(\"let a = 5; eval('a')\")";
    assert_str(&run_str(source), "5", source);
}

// ── 顶层直接 eval 帧自身顶层 let 对内层直接 eval 可见 ──
#[test]
fn top_level_direct_eval_frame_scope0_let_visible_to_inner_eval() {
    let source = "eval(\"let d = 5; eval('d')\")";
    assert_str(&run_str(source), "5", source);
}

// ── 间接 eval 帧顶层 var 对照：tier 名集排除，内层经全局解析仍可读 ──
#[test]
fn eval_script_frame_scope0_var_still_resolves_via_global() {
    let source = "(0,eval)(\"var b = 5; eval('b')\")";
    assert_str(&run_str(source), "5", source);
}

// ── 间接 eval 帧顶层 let 写回：内层写经环境对象回本帧寄存器 ──
#[test]
fn eval_script_frame_scope0_let_writeback() {
    let source = "(0,eval)(\"let a = 5; eval('a = 9'); a\")";
    assert_str(&run_str(source), "9", source);
}

// ── 抛错形态：间接 eval 帧顶层 let 撞内层 var 声明 ──
#[test]
fn eval_script_frame_collision_scope0_let() {
    assert_collision("(0,eval)(\"let wq = 1; eval(\\\"var wq = 2\\\")\")", "wq");
}

// ── 抛错形态：顶层直接 eval 帧顶层 let（无初始化器）撞内层 var 声明 ──
#[test]
fn eval_script_frame_collision_scope0_let_uninitialized() {
    assert_collision("eval(\"let z; eval(\\\"var z = 1\\\"); 42\")", "z");
}

// ── 抛错形态：间接 eval 帧 TDZ 期顶层 let 撞内层 var 声明（预声明占位命中名集） ──
#[test]
fn eval_script_frame_collision_scope0_let_tdz() {
    assert_collision("(0,eval)(\"eval('var wq = 2'); let wq = 1;\")", "wq");
}

// ── 抛错形态：间接 eval 帧 TDZ 名经内层 eval 读取（哨兵物化，node 惰性读取口径） ──
#[test]
fn eval_script_frame_tdz_read_via_inner_eval() {
    let source = "(0,eval)(\"eval('zz'); let zz = 1\")";
    let err = match run_outcome(source) {
        Ok(v) => panic!("expected ReferenceError, got ok: {v:?}\nsource: {source}"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("ReferenceError")
            && err.to_string().contains("Cannot access 'zz' before initialization"),
        "expected ReferenceError Cannot access 'zz' before initialization, got {err:?}\nsource: {source}"
    );
}

// ── with 交叉：间接 eval 帧包在 with 内，顶层 let 仍对内层可见 ──
#[test]
fn eval_script_frame_scope0_let_under_with() {
    let source = "(function(){ var o = {}; with(o){ return (0,eval)(\"let a = 5; eval('a')\"); } })()";
    assert_str(&run_str(source), "5", source);
}

// ── with 交叉：间接 eval 帧包在 with 内，顶层 let 撞内层 var 声明 ──
#[test]
fn eval_script_frame_collision_under_with() {
    assert_collision(
        "(function(){ var o = {}; with(o){ (0,eval)(\"let wq = 1; eval(\\\"var wq = 2\\\")\"); } return 1; })()",
        "wq",
    );
}

// ── with 链 eval 两症状修复 ──
//
// 症状一：带链无环境直接 eval 帧的顶层词法声明被判外部绑定，声明初始化走
// with 动态写路径，回退臂 TDZ 守卫在声明点无条件抛错。修复后链层深度记 0，
// eval 帧顶层声明判内部绑定走静态写。
// 症状二：链预置 cell 与捕获名 cell 索引相撞（捕获分析在链预置之后重置计数
// 器），入口占位与声明写原位覆掉链 cell；环境层无背书 cell，隐式 @@with_N
// 捕获绑到永不开初始化的占位。修复后合成 cell 占低段、捕获名错位其上，环境
// 层建背书 cell 持环境对象现值。

// ── 症状一验收：wv4 形态，with 包直接 eval 顶层 let 声明后内层 eval 可读 ──
#[test]
fn with_chain_eval_top_level_let_declares_and_reads() {
    let source = "var o = {q:1}; with(o){ eval(\"let d=5; eval('d')\") }";
    assert_str(&run_str(source), "5", source);
}

// ── 症状一验收：p_wv4 形态，eval 顶层 let 声明的完成值为 undefined ──
#[test]
fn with_chain_eval_let_declaration_completes_undefined() {
    let source = "var o = {q:1}; var r; with(o){ r = eval(\"let d=5\"); } typeof r";
    assert_str(&run_str(source), "undefined", source);
}

// ── 症状一验收：声明后赋值与读取走静态路径 ──
#[test]
fn with_chain_eval_let_assign_and_read() {
    let source = "var o = {q:1}; with(o){ eval(\"let d=5; d=7; d\") }";
    assert_str(&run_str(source), "7", source);
}

// ── 症状一验收：const 形态同判 ──
#[test]
fn with_chain_eval_const_declaration_completes_undefined() {
    let source = "var o = {q:1}; var r; with(o){ r = eval(\"const c=5\"); } typeof r";
    assert_str(&run_str(source), "undefined", source);
}

// ── 症状二验收：p_nest 形态，带链 eval 帧内嵌套函数捕获词法名 ──
#[test]
fn with_chain_eval_closure_captures_top_level_let() {
    let source = "var o = {q:1}; with(o){ eval(\"let d=5; (function(){ return d; })()\") }";
    assert_str(&run_str(source), "5", source);
}

// ── 症状二验收：q_noinitcap 形态，无初始化器 + 捕获闭包 typeof 读 ──
#[test]
fn with_chain_eval_uninitialized_captured_let_typeof() {
    let source = "var o = {q:1}; with(o){ eval(\"let g; (function(){ return typeof g; })()\") }";
    assert_str(&run_str(source), "undefined", source);
}

// ── 症状二验收：x_tdznest 形态，声明前捕获读抛词法名 TDZ 不泄漏内部名 ──
#[test]
fn with_chain_eval_captured_tdz_message_uses_lexical_name() {
    let source = "with({q:1}){ eval(\"(function(){ return g; })(); let g=1\") }";
    let err = match run_outcome(source) {
        Ok(v) => panic!("expected ReferenceError, got ok: {v:?}\nsource: {source}"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("ReferenceError")
            && err.to_string().contains("Cannot access 'g' before initialization"),
        "expected ReferenceError Cannot access 'g' before initialization, got {err:?}\nsource: {source}"
    );
    assert!(
        !err.to_string().contains("@@with"),
        "internal with name leaked into TDZ message: {err:?}\nsource: {source}"
    );
}

// ── 症状二验收：双层嵌套捕获同一词法名 ──
#[test]
fn with_chain_eval_deep_nested_closure_captures() {
    let source = "with({q:1}){ eval(\"let d=5; (function(){ (function(){ return d; })(); })()\") }";
    assert_str(&run_str(source), "undefined", source);
}

// ── 症状二验收：v4-after 形态，裸脚本帧闭包捕获已初始化顶层 let 立即调用 ──
#[test]
fn bare_frame_eval_closure_captures_initialized_let() {
    let source = "let tdz3 = 9; eval(\"(function(){ return tdz3 })()\")";
    assert_str(&run_str(source), "9", source);
}

// ── 症状二验收：v4 形态，闭包先于声明创建、声明后经第二次 eval 调用 ──
#[test]
fn bare_frame_eval_closure_created_before_declaration() {
    let source = "var fc = eval(\"(function(){ return tzc })\"); let tzc = 7; eval(\"(function(){ return tzc })()\")";
    assert_str(&run_str(source), "7", source);
}

// ── 免疫对照：块级 let 不受链层深度影响 ──
#[test]
fn with_chain_eval_block_let_unaffected() {
    let source = "var o = {q:1}; with(o){ eval(\"{ let b=5; b }\") }";
    assert_str(&run_str(source), "5", source);
}

// ── 免疫对照：带环境帧（调用方为函数帧）+ 链，嵌套 eval 读链名 ──
#[test]
fn with_env_chain_eval_frame_unaffected() {
    let source = "var o = {q:1}; with(o){ (function(){ return eval(\"let f=5; f\"); })() }";
    assert_str(&run_str(source), "5", source);
}

// ── 免疫对照：间接 eval 不携带链 ──
#[test]
fn with_indirect_eval_unaffected() {
    let source = "var o = {q:1}; with(o){ (0,eval)(\"let d=5; d\") }";
    assert_str(&run_str(source), "5", source);
}

// ── 免疫对照：var 捕获走 tier 名集全局解析 ──
#[test]
fn with_chain_eval_var_capture_unaffected() {
    let source = "var o = {q:1}; with(o){ eval(\"var v=5; (function(){ return v; })()\") }";
    assert_str(&run_str(source), "5", source);
}

// ── 免疫对照：无链捕获（裸脚本帧）──
#[test]
fn bare_eval_closure_capture_unaffected() {
    let source = "eval(\"let d=5; (function(){ return d; })()\")";
    assert_str(&run_str(source), "5", source);
}

// ── 免疫对照：有闭包不捕获声明名，探测正常 ──
#[test]
fn with_chain_eval_closure_without_capture_unaffected() {
    let source = "var o = {q:1}; with(o){ eval(\"let d=5; (function(){ return 1; })()\") }";
    assert_str(&run_str(source), "1", source);
}

// ── 相邻形态：宿主帧在 eval 返回后读 eval 声明的 let，typeof 得 undefined ──
#[test]
fn host_frame_reads_eval_declared_let_after_return() {
    let source = "var o = {q:1}; with(o){ eval(\"let d=5\"); typeof d }";
    assert_str(&run_str(source), "undefined", source);
}

// ── delete 与调用方物化条目：调用方帧绑定是上下文槽，delete 空操作返回 false 且值保留 ──

#[test]
fn delete_caller_var_is_noop_false() {
    // node：调用方 var 的 delete 是空操作（false），值保留；写回读现值无副作用。
    let source = "(function(){ var x = 1; var r = eval('delete x'); return r + '/' + x; })()";
    assert_str(&run_str(source), "false/1", source);
}

#[test]
fn delete_caller_let_is_noop_false() {
    // node：调用方帧级 let 的 delete 是空操作（false），值保留。
    let source = "(function(){ let y = 1; var r = eval('delete y'); return r + '/' + y; })()";
    assert_str(&run_str(source), "false/1", source);
}

#[test]
fn delete_caller_tdz_let_is_noop_false() {
    // node：调用方 TDZ let 的 delete 是空操作（false），声明后绑定正常初始化。
    let source = "(function(){ var r = eval('delete y'); let y = 1; return r + '/' + typeof y; })()";
    assert_str(&run_str(source), "false/number", source);
}

#[test]
fn delete_block_let_is_noop_false() {
    // node：宿主块级 let 的 delete 是空操作（false），值保留。
    let source = "(function(){ var r; { let y = 1; r = eval('delete y'); return r + '/' + y; } })()";
    assert_str(&run_str(source), "false/1", source);
}

#[test]
fn delete_inherited_var_is_noop_false() {
    // node：继承条目（外层函数 var 被内层闭包捕获，经 upvalue 持真源）的 delete
    // 是空操作（false），值保留。
    let source = "(function(){ function outer(){ var P = 9; function inner(){ eval('delete P'); return typeof P + '/' + P; } return inner(); } return outer(); })()";
    assert_str(&run_str(source), "number/9", source);
}

#[test]
fn delete_chain_block_let_is_noop_false() {
    // node：链内形态（调用方帧自有 with）的块级 let 物化进块对象，块对象携保护
    // 名集，delete 空操作（false），值保留。
    let source = "(function(){ with ({k: 1}) { let B = 2; return eval('delete B') + '/' + B; } })()";
    assert_str(&run_str(source), "false/2", source);
}

#[test]
fn delete_with_property_still_true() {
    // node：with 对象属性可配置，delete 真删返回 true；调用方同名 var 不受影响。
    let source = "(function(){ var x = 1; with ({x: 5}) { return eval('delete x') + '/' + x; } })()";
    assert_str(&run_str(source), "true/1", source);
}

// ── 协议属性 @@ 前缀改名回归：裸名绑定不再被协议属性遮蔽 ──

#[test]
fn eval_reads_caller_nodel_binding_returns_value() {
    // node：调用方 var nodel 是普通绑定，eval 读取返回原值，不再是删除保护名集
    // 数组（协议属性改 @@nodel 后裸名 nodel 不再被物化覆写）。
    let source = "(function(){ var nodel = 7; return eval('nodel'); })()";
    assert_str(&run_str(source), "7", source);
}

#[test]
fn eval_reads_caller_nodel_binding_after_with() {
    // with 链形态同判：调用方 var nodel 读取返回原值。
    let source = "(function(){ var nodel = 7; with ({k: 1}) { return eval('nodel'); } })()";
    assert_str(&run_str(source), "7", source);
}

#[test]
fn with_forged_nodel_array_cannot_block_delete() {
    // node：用户 with 对象伪造 @@nodel 数组与 eval 帧 nodel 容器不同一，探针不
    // 扫描，delete 真删对象属性返回 true。
    let source = "(function(){ var pad = 1; with ({'@@nodel': ['x'], x: 5}) { return eval('delete x'); } })()";
    assert_str(&run_str(source), "true", source);
}

#[test]
fn chain_block_let_shares_e1_nodel_container() {
    // node：链内形态块级 let 并入 E1 名称集合容器（共用 @@nodel），delete 空操作
    // false 且值保留；块对象与 E1 容器同一性成立。
    let source = "(function(){ var pad = 1; with ({k: 1}) { let B = 2; return eval('delete B') + '/' + B; } })()";
    assert_str(&run_str(source), "false/2", source);
}

// ── delete 与 eval 自有声明：var/函数可删（varEnv 移除），let 不可删 ──

#[test]
fn delete_eval_own_var_is_true() {
    // node：eval 自声明 var（顶层直接 eval，varEnv 全局属性 c:true）delete 真删，
    // 删后 typeof 见 undefined。
    let source = "eval('var y = 1; delete y; typeof y')";
    assert_str(&run_str(source), "undefined", source);
}

#[test]
fn delete_eval_own_let_is_false() {
    // node：eval 自声明 let（eval 自身词法环境）delete 空操作（false），值保留。
    let source = "eval('let y = 1; delete y; typeof y')";
    assert_str(&run_str(source), "number", source);
}

#[test]
fn delete_eval_own_func_in_function_is_true() {
    // node：函数调用方内 eval 自声明函数的 delete 真删（全局声明实例化/声明点
    // 物化 c:true 全局属性），删后 typeof 见 undefined。
    let source = "(function(){ return eval('function g(){}; delete g; typeof g'); })()";
    assert_str(&run_str(source), "undefined", source);
}

#[test]
fn delete_eval_own_var_in_function_clears_local() {
    // node：函数调用方内 eval 自声明 var 的 delete 真删且 varEnv 移除，删后读取
    // 见 undefined（带环境 eval 帧 tier 名集为空，局部寄存器经探针臂清 undefined）。
    let source = "(function(){ return eval('var h = 1; delete h; typeof h'); })()";
    assert_str(&run_str(source), "undefined", source);
}

// ── delete 与嵌套 eval：调用方 var 经 E0 保护，eval 帧 var 照常探针 ──

#[test]
fn nested_delete_caller_var_is_noop_false() {
    // node：嵌套 eval 删调用方 var：E0 保护名集命中，空操作（false），调用方值保留。
    let source = "(function(){ var v = 1; eval('eval(\"delete v\")'); return typeof v + '/' + v; })()";
    assert_str(&run_str(source), "number/1", source);
}

#[test]
fn nested_delete_eval_frame_var_is_true() {
    // node：嵌套 eval 删外层 eval 帧自有 var（varEnv 全局属性形态）：不在保护
    // 名集，真删，删后 typeof 见 undefined。
    let source = "eval('var w = 1; eval(\"delete w\"); typeof w')";
    assert_str(&run_str(source), "undefined", source);
}

#[test]
fn nested_delete_eval_block_let_is_noop_false() {
    // node：嵌套 eval 删外层 eval 帧块级 let（块上下文槽）：保护名集并入命中，
    // 空操作，值保留。
    let source = "eval('{ let U = 1; eval(\"delete U\"); U }')";
    assert_str(&run_str(source), "1", source);
}

#[test]
fn nested_delete_caller_frame_let_in_function_is_noop_false() {
    // node：函数调用方（带环境 eval 帧走嵌套路径）内层 eval 删外层 eval 帧块级
    // let：保护名集并入命中，空操作，值保留。
    let source = "(function(){ var pad = 1; return eval('{ let U = 1; eval(\"delete U\"); U }'); })()";
    assert_str(&run_str(source), "1", source);
}

// ── 嵌套写回 cell 条目：eval 帧块级 let 被 eval 代码内闭包捕获，内层 eval 写回流 cell ──

#[test]
fn nested_block_let_cell_writeback() {
    // node：eval 帧块级 let 被内层闭包捕获（cell 承载），内层 eval 写入经嵌套
    // 写回（cell 条目读回进 cell）回流，外层读取见新值。
    let source =
        "(function(){ var out; eval('{ let Y = 1; var g = () => Y; eval(\"Y = 5\"); out = Y; }'); return out; })()";
    assert_str(&run_str(source), "5", source);
}

// ── 缺口一锁定：捕获 var 写回（探针钉死）──

#[test]
fn captured_var_writeback_via_cell() {
    // 捕获 var 的 eval 写回流 cell，闭包读见新值（node 42）。
    let source = "var get; function outer(){ var x = 1; get = () => x; eval('x = 42'); } outer(); get()";
    assert_str(&run_str(source), "42", source);
}

#[test]
fn nested_captured_var_writeback_via_cell() {
    // 嵌套形态同判（node 9）：内层 eval 写调用方捕获 var 经 E0 与外层写回回流。
    let source = "var get; function outer(){ var x = 1; get = () => x; eval('eval(\"x = 9\")'); } outer(); get()";
    assert_str(&run_str(source), "9", source);
}

// ── 裸赋值写回条件收窄（P1 回归修复）：eval 自身词法绑定不写回调用方 ──

#[test]
fn eval_block_let_bare_assign_invisible_to_caller() {
    // node：eval 局部块级 let 的裸赋值属 eval 自身声明式环境，调用方不可见：
    // 写回不触发，eval 后调用方 typeof 见 undefined。
    let source = "(function(){ eval('{ let x = 1; x = 2; }'); return typeof x; })()";
    assert_str(&run_str(source), "undefined", source);
}

#[test]
fn eval_top_let_bare_assign_invisible_to_caller() {
    // eval 顶层 let 同判：裸赋值只落 eval 本地槽，调用方 typeof 见 undefined。
    let source = "(function(){ eval('let y = 1; y = 2;'); return typeof y; })()";
    assert_str(&run_str(source), "undefined", source);
}

#[test]
fn eval_block_const_bare_assign_invisible_to_caller() {
    // eval 局部 const 同判（const 再赋值先经编译期 TypeError，此处用 let 遮蔽
    // 形态钉住词法绑定面）：块级 class 名裸赋值亦不写回。
    let source = "(function(){ eval('{ class C2 {}; C2 = 5; }'); return typeof C2; })()";
    assert_str(&run_str(source), "undefined", source);
}

// ── CELL_SET/STORE_VAR 写回补全（P2）：捕获名与泄漏名的解构/裸赋值写回 ──

#[test]
fn eval_captured_var_bare_assign_writes_back_caller_env() {
    // 被闭包捕获的 varEnv 驻留 var：裸赋值走 CELL_SET，同步写回调用方环境对象
    // 与 overlay，eval 后调用方裸读见新值（node 对照），不是声明旧值。
    let source = "(function(){ eval('var z = 1; (function(){ return z; }); z = 7;'); return z; })()";
    assert_str(&run_str(source), "7", source);
}

#[test]
fn eval_captured_var_destructured_assign_writes_back_caller_env() {
    // 捕获 var 的数组解构赋值同走 CELL_SET 写回：调用方裸读见解构值（node 对照）。
    let source = "(function(){ eval('var z = 1; (function(){ return z; }); [z] = [7];'); return z; })()";
    assert_str(&run_str(source), "7", source);
}

#[test]
fn eval_leaked_func_destructured_assign_writes_back_caller_env() {
    // 泄漏块函数名属 tier 名集不建 cell，解构赋值落 STORE_VAR 路径，同样写回
    // 调用方变量环境：eval 后调用方裸读见赋值值（node 对照）。
    let source =
        "(function(){ eval('if (true) function f(){}; (function(){ return f; }); [f] = [99];'); return f; })()";
    assert_str(&run_str(source), "99", source);
}

#[test]
fn eval_captured_leaked_func_bare_assign_writes_back_caller_env() {
    // 捕获泄漏名裸赋值（node 见 99 形态）：eval 后调用方裸读见 99。
    let source = "(function(){ eval('if (true) function f(){}; (function(){ return f; }); f = 99;'); return f; })()";
    assert_str(&run_str(source), "99", source);
}

#[test]
fn eval_uncaptured_var_destructured_assign_writes_back_caller_env() {
    // 无闭包捕获的 varEnv 驻留 var：解构赋值无 cell 落 STORE_VAR 路径，写回
    // 调用方变量环境：eval 后调用方裸读见解构值（node 对照）。
    let source = "(function(){ eval('var y = 1; [y] = [3];'); return y; })()";
    assert_str(&run_str(source), "3", source);
}

// ── eval 帧内嵌套闭包写回：环境标志继承激活写回守卫，@@env 经 upvalue
// 注入嵌套帧（node v20.19.2 对照）。嵌套帧继承名判内部走静态路径：cell 写与
// 环境对象/overlay 写回同步，eval 帧静态读见新值。 ──

#[test]
fn direct_eval_nested_closure_writes_leaked_var() {
    // 嵌套闭包写泄漏 var 后 eval 帧内读：环境对象与帧内绑定同步更值，得 6。
    let source = "(function(){ var out; eval(\"var z=1; (function(){ z=6; })(); out=z;\"); return out; })()";
    assert_str(&run_str(source), "6", source);
}

#[test]
fn direct_eval_nested_closure_assign_and_update() {
    // 嵌套闭包裸赋值与自增：eval 帧内读分别见 9 与 1（node 对照）。
    let source_assign = "(function(){ var out; eval(\"var v=0; (function(){ v=9; })(); out=v;\"); return out; })()";
    assert_str(&run_str(source_assign), "9", source_assign);
    let source_update = "(function(){ var out; eval(\"var v=0; (function(){ v++; })(); out=v;\"); return out; })()";
    assert_str(&run_str(source_update), "1", source_update);
}

#[test]
fn direct_eval_nested_closure_update_then_frame_update() {
    // 嵌套闭包自增后 eval 帧再自增：两个落点同步，最终得 2（node 对照）。
    let source = "(function(){ var out; eval(\"var v=0; (function(){ v++; })(); v++; out=v;\"); return out; })()";
    assert_str(&run_str(source), "2", source);
}

#[test]
fn direct_eval_nested_closure_compound_assign() {
    // 嵌套闭包复合赋值 v+=2：eval 帧内读见 2（node 对照）。
    let source = "(function(){ var out; eval(\"var v=0; (function(){ v+=2; })(); out=v;\"); return out; })()";
    assert_str(&run_str(source), "2", source);
}

#[test]
fn direct_eval_nested_closure_writes_leaked_block_func() {
    // 嵌套闭包写泄漏块函数名（带环境 eval）：泄漏名建 cell 落调用方变量环境，
    // 嵌套写同步 cell 与环境对象，eval 帧内 typeof 见 "number"（node 对照；
    // 此前泄漏名被 tier 名集剔除不建 cell，eval 帧静态读见声明旧函数）。
    let source = "(function(){ var out; eval(\"function bf(){ return 1; } { function bf(){ return 2; } (function(){ bf = 5; })(); out=typeof bf; }\"); return out; })()";
    assert_str(&run_str(source), "number", source);
    // 纯泄漏形态（无顶层同名声明）：泄漏名经环境绑定初始化通道建 cell，同转绿。
    let source_pure = "(function(){ var out; eval(\"{ function bf(){ return 2; } (function(){ bf = 5; })(); out=typeof bf; }\"); return out; })()";
    assert_str(&run_str(source_pure), "number", source_pure);
}

#[test]
fn direct_eval_strict_nested_closure_writes_leaked_var() {
    // 严格嵌套闭包写泄漏 var：环境通道所属 eval 帧是 sloppy，写回照常生效，
    // eval 帧内读见 6（node 对照；嵌套帧自身严格性不改变环境通道落点）。
    let source =
        "(function(){ var out; eval(\"var z=1; (function(){ \\\"use strict\\\"; z=6; })(); out=z;\"); return out; })()";
    assert_str(&run_str(source), "6", source);
}

#[test]
fn direct_eval_nested_closure_write_visible_to_caller() {
    // 嵌套闭包写泄漏 var 后 eval 返回，调用方裸读见新值：环境对象写回通道
    // 对调用方可见（node 对照）。
    let source = "(function(){ eval(\"var z=1; (function(){ z=6; })()\"); return z; })()";
    assert_str(&run_str(source), "6", source);
}

#[test]
fn direct_eval_deep_nested_closure_writes_leaked_var() {
    // 双层嵌套闭包写泄漏 var：@@env 按父帧捕获位置逐层透传，eval 帧内读
    // 见 6（node 对照）。
    let source =
        "(function(){ var out; eval(\"var z=1; (function(){ (function(){ z=6; })(); })(); out=z;\"); return out; })()";
    assert_str(&run_str(source), "6", source);
}

// ── Annex B 泄漏名撞调用方词法：直接调用形态免撞词法检查（node 20.19.2 对照） ──
#[test]
fn direct_eval_leaked_block_fn_name_collides_caller_let() {
    // pI 形态：泄漏名撞调用方函数帧 let。直接 eval 免抛错，读取命中调用方
    // 词法绑定（泄漏名与调用方词法共享绑定，eval var 槽不遮蔽调用方帧）。
    let source = "(function(){ let g=123; eval(\"{function g(){}}\"); return g; })()";
    assert_str(&run_str(source), "123", source);
}

#[test]
fn direct_eval_leaked_block_fn_name_collides_caller_const() {
    // pF 形态：泄漏名撞调用方函数帧 const。赋值命中调用方 const 寄存器，
    // 运行期抛 TypeError（共享绑定语义：const 绑定不可写）。
    let source =
        "(function(){ const g=123; eval(\"{function g(){}}\"); try { g=456; } catch(e) { return e.constructor.name; } })()";
    assert_str(&run_str(source), "TypeError", source);
}

#[test]
fn direct_eval_leaked_block_fn_name_top_level() {
    // 顶层直接 eval（无调用方帧，不带环境）：泄漏名免撞全局词法 let。读取命中
    // 全局词法镜像的 let（全局声明实例化序言建的全局对象属性 g 被词法镜像遮蔽）。
    let source = "let g=1; eval(\"{function g(){}}\"); g";
    assert_str(&run_str(source), "1", source);
}

#[test]
fn nested_direct_eval_leaked_block_fn_name_exempts_collision() {
    // 嵌套直接 eval：内层 eval 帧同为直接形态，泄漏名免撞调用方词法；外层 eval
    // 帧内读 g 经环境链命中调用方函数帧的 let。内层 eval 的完成值为空（块语句），
    // 验收值由 `; g` 读取承载（node 对照返回 1）。
    let source = "(function(){ let g=1; return eval(\"eval('{function g(){}}'); g\"); })()";
    assert_str(&run_str(source), "1", source);
}

// ── 指令序言扫描器：ASI 指令链连续消费，标记插在最后一个指令终结符之后 ──

#[test]
fn direct_eval_asi_directive_chain_keeps_strict() {
    // ASI 指令（换行结束的串）后跟严格指令：序言跨换行连续消费，严格指令留在
    // 序言内，严格编译生效，未声明名赋值抛 ReferenceError（node 对照同抛）。
    let source = "(function(){ var r; try { eval('\"a\"\\n\"use strict\"; undeclared_chain_probe = 1'); r = 'no-throw'; } catch (e) { r = e instanceof ReferenceError ? 'ref' : 'other'; } return r; })()";
    assert_str(&run_str(source), "ref", source);
    // 分号形多指令链同样整体留在序言内。
    let source2 = "(function(){ var r; try { eval('\"a\";\"use strict\"; undeclared_chain_probe2 = 1'); r = 'no-throw'; } catch (e) { r = e instanceof ReferenceError ? 'ref' : 'other'; } return r; })()";
    assert_str(&run_str(source2), "ref", source2);
}

#[test]
fn direct_eval_asi_directive_then_code_runs() {
    // ASI 指令后次行代码：标记插在指令终结符之后不切断序言也不吞代码，
    // 对调用方 var 的写正常生效。
    let source = "(function(){ var g = 1; eval('\"a\"\\ng = 9'); return g; })()";
    assert_str(&run_str(source), "9", source);
    // 指令之间夹行注释不终结序言，严格指令仍生效。
    let source2 = "(function(){ var r; try { eval('\"a\"\\n// c\\n\"use strict\"; undeclared_comment_probe = 1'); r = 'no-throw'; } catch (e) { r = e instanceof ReferenceError ? 'ref' : 'other'; } return r; })()";
    assert_str(&run_str(source2), "ref", source2);
    // 指令串内转义引号成对跳过，ASI 指令链消费正确。
    let source3 = "(function(){ var h = 1; eval('\"a\\\\\"b\"\\nh = 2'); return h; })()";
    assert_str(&run_str(source3), "2", source3);
}

#[test]
fn direct_eval_pure_directive_source_keeps_completion() {
    // 纯指令源：无声明可免撞检查，不插标记，完成值保持最后一条指令的串
    // （node 对照：`eval('"a"')` 返回 "a"，`eval('"a"\\n"use strict"')` 返回 "use strict"）。
    assert_str(&run_str("eval('\"a\"')"), "a", "eval('\"a\"')");
    assert_str(&run_str("eval('\"a\";')"), "a", "eval('\"a\";')");
    assert_str(&run_str("eval('\"a\"\\n\"use strict\"')"), "use strict", "eval('\"a\"\\n\"use strict\"')");
}

// ── ASI 跨换行延续：串后换行接延续记号不再被标记切断 ──
// node v20.19.2 对照：换行只在下一记号无法延续前一表达式时才补分号，串与延续
// 记号连成同一表达式；修复前标记把串切成指令，延续记号成为独立语句。

#[test]
fn direct_eval_asi_continuation_across_newline_matches_node() {
    // 左括号延续：`"a"` 换行 `("b")` 解析成调用 `"a"("b")` 抛 TypeError。
    let source = "(function(){ var r; try { eval('\"a\"\\n(\"b\")'); r = 'no-throw'; } catch (e) { r = e instanceof TypeError ? 'type' : 'other'; } return r; })()";
    assert_str(&run_str(source), "type", source);
    // 点号延续：`"a".x` 属性读取，完成值 undefined。
    assert_str(&run_str("eval('\"a\"\\n.x')"), "undefined", "eval('\"a\"\\n.x')");
    // 加法延续：`"a" + "b"` 字符串拼接，完成值 "ab"。
    assert_str(&run_str("eval('\"a\"\\n+\"b\"')"), "ab", "eval('\"a\"\\n+\"b\"')");
    // 左方括号延续：`"a"[1]` 字符串索引，完成值 undefined。
    assert_str(&run_str("eval('\"a\"\\n[1]')"), "undefined", "eval('\"a\"\\n[1]')");
    // instanceof 延续：`"a" instanceof String` 完成值 false。
    assert_str(
        &run_str("eval('\"a\"\\ninstanceof String')"),
        "false",
        "eval('\"a\"\\ninstanceof String')",
    );
    // 逗号延续：`"a", "b"` 逗号表达式，完成值 "b"。
    assert_str(&run_str("eval('\"a\"\\n,\"b\"')"), "b", "eval('\"a\"\\n,\"b\"')");
    // 反引号延续：标记模板调用字符串抛 TypeError。
    let source2 = "(function(){ var r; try { eval('\"a\"\\n`b`'); r = 'no-throw'; } catch (e) { r = e instanceof TypeError ? 'type' : 'other'; } return r; })()";
    assert_str(&run_str(source2), "type", source2);
    // 严格指令后同样延续：`"use strict"` 换行 `("b")` 调用字符串抛 TypeError。
    let source3 = "(function(){ var r; try { eval('\"use strict\"\\n(\"b\")'); r = 'no-throw'; } catch (e) { r = e instanceof TypeError ? 'type' : 'other'; } return r; })()";
    assert_str(&run_str(source3), "type", source3);
}

#[test]
fn direct_eval_asi_non_continuation_forms_unchanged() {
    // 标识符不延续：补分号后 `b` 未声明，抛 ReferenceError（node 对照同抛）。
    let source = "(function(){ var r; try { eval('\"a\"\\nb'); r = 'no-throw'; } catch (e) { r = e instanceof ReferenceError ? 'ref' : 'other'; } return r; })()";
    assert_str(&run_str(source), "ref", source);
    // 显式分号形态：标记切断指令与表达式，完成值 "b" 不变。
    assert_str(&run_str("eval('\"a\"\\n;(\"b\")')"), "b", "eval('\"a\"\\n;(\"b\")')");
}

#[test]
fn direct_eval_head_comment_prefix_preserved() {
    // 头部无指令且带多行行注释：注释随换行原样保留，其后代码正常执行并写调用方
    // var（node 对照：代码在注释次行，行号不偏移；行号对齐由 dynamic.rs 单测钉住）。
    let source = "(function(){ var g = 1; eval('// c\\n// d\\ng = 9'); return g; })()";
    assert_str(&run_str(source), "9", source);
    // 前导空白形态：标记插在空白之后，代码正常执行。
    let source2 = "(function(){ var h = 1; eval('  h = 8'); return h; })()";
    assert_str(&run_str(source2), "8", source2);
    // 多行前导注释 + 语法错误形态：抛 SyntaxError。
    let source3 = "(function(){ var r; try { eval('// c\\n// d\\nx='); r = 'no-throw'; } catch (e) { r = e instanceof SyntaxError ? 'syntax' : 'other'; } return r; })()";
    assert_str(&run_str(source3), "syntax", source3);
}

// ── const 撞名形态写解析：eval 内裸赋值撞调用方 const 门 ──
// 九形态矩阵对照 node v20.19.2：pF/pG/pT 三分歧形赋值点抛 TypeError，
// pI/pN/pP/pT2/pT3/pR 六一致形不回归。探针源逐字对应判别脚本，
// 仅把 console.log 换成 result 捕获以接 run_str 完成值。

#[test]
fn eval_const_collision_function_frame_bare_assign_throws() {
    // pF：函数帧 const f，eval 内 switch-case 泄漏块函数 f 后裸赋值 f=123。
    // 裸写命中调用方 const（@@const 门），赋值点抛 TypeError，调用方 f 保留 1。
    let source = "var result; try { (function(){ const f = 1; eval('switch(2){case 1: function f(){} } f = 123;'); result = 'no-throw:' + f; })(); } catch (e) { result = 'threw:' + e.constructor.name; } result";
    assert_str(&run_str(source), "threw:TypeError", source);
}

#[test]
fn eval_const_collision_nested_closure_write_throws() {
    // pG：函数帧 const f，eval 内嵌套闭包写 f=456。upvalue 写经驻留名 const 门
    // （门先于 STORE_UPVALUE，避开 switch-case 支臂不匹配时承载 cell 的 TDZ），
    // 赋值点抛 TypeError。
    let source = "var result; try { (function(){ const f = 1; eval('switch(2){case 1: function f(){} } (function(){ f = 456; })();'); result = 'no-throw:' + f; })(); } catch (e) { result = 'threw:' + e.constructor.name; } result";
    assert_str(&run_str(source), "threw:TypeError", source);
}

#[test]
fn eval_const_collision_top_level_assign_throws() {
    // pT：顶层 const f，直接 eval（无调用方环境对象）内裸赋值 f=123。泄漏名落
    // 顶层 var 名集，裸写经 DEFINE_GLOBAL_PROP_C 落全局词法镜像；镜像 const 集
    // （@@global_lex_const）命中顶层 const，赋值点抛 TypeError。
    let source = "const f = 1; var result; try { eval('switch(2){case 1: function f(){} } f = 123;'); result = 'no-throw:' + f; } catch (e) { result = 'threw:' + e.constructor.name; } result";
    assert_str(&run_str(source), "threw:TypeError", source);
}

#[test]
fn eval_const_collision_let_form_stays_assignable() {
    // pI：函数帧 let f，eval 内裸赋值 f=123。let 可写（@@const 不含 f），
    // 门跳过，赋值成功，调用方 f 见 123。
    let source = "var result; try { (function(){ let f = 1; eval('switch(2){case 1: function f(){} } f = 123;'); result = 'no-throw:' + f; })(); } catch (e) { result = 'threw:' + e.constructor.name; } result";
    assert_str(&run_str(source), "no-throw:123", source);
}

#[test]
fn eval_const_collision_no_binding_form_stays_assignable() {
    // pN：调用方无 f 绑定，eval 内泄漏块函数 f 后裸赋值 f=123。@@const 空集，
    // 门跳过，赋值落泄漏 var，调用返回后读见 123。
    let source = "var after; var result; try { (function(){ eval('switch(2){case 1: function f(){} } f = 123;'); after = f; result = 'no-throw:' + after; })(); } catch (e) { result = 'threw:' + e.constructor.name; } result";
    assert_str(&run_str(source), "no-throw:123", source);
}

#[test]
fn eval_const_collision_param_form_stays_assignable() {
    // pP：形参 f='param'，eval 内裸赋值 f=123。形参非词法（@@const 不含），
    // 门跳过，赋值落泄漏 var，调用返回后读见 123。
    let source = "var after; var result; try { (function(f){ eval('switch(2){case 1: function f(){} } f = 123;'); after = f; result = 'no-throw:' + after; })('param'); } catch (e) { result = 'threw:' + e.constructor.name; } result";
    assert_str(&run_str(source), "no-throw:123", source);
}

#[test]
fn eval_const_collision_top_level_let_stays_assignable() {
    // pT2：顶层 let f，直接 eval 内裸赋值 f=123。let 不入镜像 const 集，
    // DEFINE_GLOBAL_PROP_C 镜像落点放行，赋值成功，顶层 f 见 123。
    let source = "let f = 1; var result; try { eval('switch(2){case 1: function f(){} } f = 123;'); result = 'no-throw:' + f; } catch (e) { result = 'threw:' + e.constructor.name; } result";
    assert_str(&run_str(source), "no-throw:123", source);
}

#[test]
fn eval_const_collision_top_level_var_stays_assignable() {
    // pT3：顶层 var f，直接 eval 内裸赋值 f=123。var 非词法（不入镜像 const 集），
    // 赋值成功，顶层 f 见 123。
    let source = "var f = 1; var result; try { eval('switch(2){case 1: function f(){} } f = 123;'); result = 'no-throw:' + f; } catch (e) { result = 'threw:' + e.constructor.name; } result";
    assert_str(&run_str(source), "no-throw:123", source);
}

#[test]
fn eval_const_collision_read_form_sees_caller_const() {
    // pR：函数帧 const f=1，eval 内读 f。读经环境层（E1 物化属性）共享命中调用方
    // const（Annex B.3.3.3 bindingExists），见 1，函数对象不可达。
    let source = "var result; (function(){ const f = 1; eval('switch(2){case 1: function f(){} } result = \"read:\" + f;'); })(); result";
    assert_str(&run_str(source), "read:1", source);
}

// ── with 对象遮蔽调用方 const：eval 裸写落 with 对象属性，调用方 const 不变 ──
#[test]
fn direct_eval_with_object_shadows_caller_const() {
    // with 域对象 c 属性遮蔽调用方 const c：写命中 with 对象，调用方 const 保持 1，
    // with 对象 c 变 9（node 的 with 遮蔽 const 口径，const 写门只查 E1）。
    let source = "(function(){ const c=1; const w={c:2}; with(w){ eval('c = 9'); } return c+','+w.c; })()";
    assert_str(&run_str(source), "1,9", source);
}

// ── 调用方 const 裸写（无 with）：eval 写命中调用方 const，运行期抛 TypeError ──
#[test]
fn direct_eval_caller_const_bare_write_throws() {
    let source =
        "(function(){ const c=1; try { eval('c = 9'); return 'no-throw'; } catch(e){ return e.constructor.name; } })()";
    assert_str(&run_str(source), "TypeError", source);
}

// ── with 链在但无同名属性：写落调用方环境层 E1，const 抛 TypeError ──
#[test]
fn direct_eval_const_e1_hit_throws() {
    // with 对象无 c，写穿到 E1（调用方环境层），c 是 const → TypeError（E1 命中锁门）。
    let source = "(function(){ const c=1; with({other:1}){ try { eval('c = 9'); return 'no-throw'; } catch(e){ return e.constructor.name; } } })()";
    assert_str(&run_str(source), "TypeError", source);
}

// ── 同名 let 遮蔽调用方 let：eval 裸写落 with 对象属性，调用方 let 不变 ──
#[test]
fn direct_eval_with_object_shadows_caller_let() {
    // let 不入 const 集，写命中 with 对象，调用方 let 保持 1，with 对象 c 变 9。
    let source = "(function(){ let c=1; const w={c:2}; with(w){ eval('c = 9'); } return c+','+w.c; })()";
    assert_str(&run_str(source), "1,9", source);
}

// ── 直接 eval 调用方词法共享：泄漏块函数名实例化后读取命中调用方词法值 ──
// D1-D4 四形态（node v20.19.2 对照）：调用方带同名词法绑定时，eval 内裸支臂/
// switch/块级泄漏块函数声明实例化，泄漏名与调用方词法绑定共享，读取见调用方值，
// 函数对象不可达。覆盖裸 if 支臂（无显式块、eval 帧作用域深度 1）、switch 支臂、
// 显式块、顶层块调用方四种形态。
#[test]
fn direct_eval_leaked_block_fn_shares_caller_let_plain_if_arm() {
    // D1：函数帧 let f，eval 内裸 if 支臂块函数。typeof 见 string（调用方值），
    // 裸读见 caller。裸支臂无显式块，写回臂经 eval 块函数门放行。
    let source = "(function(){ let f=\"caller\"; return eval(\"if(true) function f(){} typeof f\"); })()";
    assert_str(&run_str(source), "string", source);
    let source_val = "(function(){ let f=\"caller\"; return eval(\"if(true) function f(){} f\"); })()";
    assert_str(&run_str(source_val), "caller", source_val);
}

#[test]
fn direct_eval_leaked_block_fn_shares_caller_let_top_block() {
    // D2：箭头函数帧 let g，eval 内裸 if 支臂块函数。typeof 见 string，裸读见 gl。
    let source = "(() => { let g=\"gl\"; return eval(\"if(true) function g(){} typeof g\"); })()";
    assert_str(&run_str(source), "string", source);
    let source_val = "(() => { let g=\"gl\"; return eval(\"if(true) function g(){} g\"); })()";
    assert_str(&run_str(source_val), "gl", source_val);
}

#[test]
fn direct_eval_leaked_block_fn_shares_caller_let_switch_arm() {
    // D3：函数帧 let f，eval 内 switch 支臂块函数（case 1 落入 case 2 实例化）。
    // typeof 见 string，裸读见 caller。
    let source = "(function(){ let f=\"caller\"; return eval(\"switch(1){case 1: let z; case 2: if(true) function f(){} } typeof f\"); })()";
    assert_str(&run_str(source), "string", source);
    let source_val = "(function(){ let f=\"caller\"; return eval(\"switch(1){case 1: let z; case 2: if(true) function f(){} } f\"); })()";
    assert_str(&run_str(source_val), "caller", source_val);
}

#[test]
fn direct_eval_leaked_block_fn_shares_caller_let_block_arm() {
    // D4：函数帧 let f，eval 内显式块包裸 if 支臂块函数。typeof 见 string，裸读见 caller。
    let source = "(function(){ let f=\"caller\"; return eval(\"{ if(true) function f(){} } typeof f\"); })()";
    assert_str(&run_str(source), "string", source);
    let source_val = "(function(){ let f=\"caller\"; return eval(\"{ if(true) function f(){} } f\"); })()";
    assert_str(&run_str(source_val), "caller", source_val);
}

#[test]
fn direct_eval_leaked_block_fn_shared_value_reaches_nested_closure() {
    // 共享值写穿承载 cell：调用方 let f，eval 内裸 if 支臂块函数 + 嵌套闭包读 f。
    // 闭包经捕获 cell 见调用方值 caller（探测命中以环境对象现值初始化承载 cell），
    // 函数对象不可达。
    let source =
        "(function(){ let f=\"caller\"; return eval(\"if(true) function f(){} (function(){ return f; })()\"); })()";
    assert_str(&run_str(source), "caller", source);
}

// ── 可选链上的直接 eval：链形态与裸调同走三隐藏寄存器协议 ──
// 覆盖：链上属性读、括号 callee、结果方法调用、嵌套链、函数内 var 声明、
// 可选调用 eval?.() 间接求值。node v20 对照逐项一致。
#[test]
fn chain_direct_eval_property_read() {
    // eval 结果对象在链上做可选属性读：实参字符串不被隐藏寄存器吞掉。
    let source = "eval(\"({v:42})\")?.v";
    assert_str(&run_str(source), "42", source);
}

#[test]
fn chain_direct_eval_parenthesized_callee() {
    // 括号壳 callee (eval)(...)：剥壳后同判直接调用，链上属性读命中。
    let source = "(eval)(\"({v:42})\")?.v";
    assert_str(&run_str(source), "42", source);
}

#[test]
fn chain_direct_eval_method_call_on_result() {
    // eval 结果对象上的可选方法调用：this 随 receiver，方法体读自身字段。
    let source = "eval(\"({f(){return 7}})\")?.f()";
    assert_str(&run_str(source), "7", source);
}

#[test]
fn chain_direct_eval_nested_chain() {
    // 嵌套可选链：eval 结果对象的二级属性经两段链读命中。
    let source = "eval(\"({v:{w:42}})\")?.v?.w";
    assert_str(&run_str(source), "42", source);
}

#[test]
fn chain_direct_eval_function_var_decl() {
    // 函数内链上直接 eval var 声明：表达式完成值 undefined，声明落调用方变量环境。
    let source = "(function(){ eval(\"var qq=7\")?.y; return qq; })()";
    assert_str(&run_str(source), "7", source);
    let source_val = "(function(){ return String(eval(\"var qq=7\")?.y); })()";
    assert_str(&run_str(source_val), "undefined", source_val);
}

#[test]
fn chain_optional_eval_call_is_indirect() {
    // eval?.() 可选调用是间接求值：调用方词法不可见，实参正常送达。
    let source = "(function(){ var v='str1'; return eval?.('1+2') + '|' + eval?.('typeof v'); })()";
    assert_str(&run_str(source), "3|undefined", source);
}
