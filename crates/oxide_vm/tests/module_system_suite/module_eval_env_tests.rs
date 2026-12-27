//! 模块帧绑定在直接 eval 子帧的继承：模块顶层绑定建 cell，嵌套函数帧经
//! upvalue 持有，eval 物化点对继承条目读 upvalue 而非死寄存器。覆盖模块
//! var/let/const/函数声明读取、内层遮蔽、两级嵌套 upvalue 链、TDZ、顶层
//! 哨兵与写侧快照。

use std::sync::Arc;

use oxide_compiler::compiler::Compiler;
use oxide_emit::module::{ModuleSourceLoader, ResolvedModule};
use oxide_vm::vm::Vm;

use crate::support;
use oxide_diag::CompileError;

/// 无依赖加载器：探针模块不带 import，resolve 不应被调用。
struct InlineLoader;

impl ModuleSourceLoader for InlineLoader {
    fn resolve(
        &mut self, _base_dir: &str, specifier: &str, _attributes: &[(&str, &str)],
    ) -> Result<ResolvedModule, CompileError> {
        Err(CompileError::Unsupported {
            detail: format!("探针模块不应有依赖: {specifier}"),
        })
    }
}

/// 编译并运行模块，返回同一 VM 供后续脚本探针读取 globalThis。
fn run_module(source: &str) -> Vm {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse_module(&allocator, source).expect("parse module");
    let module = Compiler::new()
        .compile_module(&program, "main.mjs", &mut InlineLoader)
        .expect("compile module");
    let mut vm = support::new_vm_with_default_service();
    vm.run(&Arc::new(module))
        .map_err(|e| e.to_string())
        .unwrap_or_else(|e| panic!("module run failed: {e}\nsource: {source}"));
    vm
}

/// 同一 VM 续跑脚本探针并返回字符串完成值。
fn probe_str(vm: &mut Vm, source: &str) -> String {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).expect("parse");
    let module = Compiler::new().compile(&program).expect("compile");
    let value = vm.run(&Arc::new(module)).expect("probe run");
    if value.is_string() {
        // SAFETY: value 是字符串值，其 JsString 指针在 VM 存活期内有效。
        return unsafe { (*value.as_string_ptr()).to_owned_string() };
    }
    format!("{value}")
}

fn assert_probe(source: &str, expected: &str) {
    let mut vm = run_module(source);
    let got = probe_str(&mut vm, "globalThis.__r");
    assert!(got == expected, "expected {expected:?}, got {got:?}\nsource: {source}");
}

// ── 探针 1：模块 var 经嵌套函数直接 eval 读取 ──
#[test]
fn module_var_read_via_nested_eval() {
    let source = "var m = 42; function f(){ return eval('m'); } globalThis.__r = String(f());";
    assert_probe(source, "42");
}

// ── 探针 2a：模块 let 经嵌套函数直接 eval 读取 ──
#[test]
fn module_let_read_via_nested_eval() {
    let source = "let m = 42; function f(){ return eval('m'); } globalThis.__r = String(f());";
    assert_probe(source, "42");
}

// ── 探针 2b：模块 const 经嵌套函数直接 eval 读取 ──
#[test]
fn module_const_read_via_nested_eval() {
    let source = "const m = 42; function f(){ return eval('m'); } globalThis.__r = String(f());";
    assert_probe(source, "42");
}

// ── 探针 2c：模块函数声明经嵌套函数直接 eval 读取 ──
#[test]
fn module_function_decl_read_via_nested_eval() {
    let source = "function g(){ return 3; } function f(){ return eval('g'); } globalThis.__r = String(f()());";
    assert_probe(source, "3");
}

// ── 探针 3：内层同名 var 遮蔽模块绑定，eval 读内层值 ──
#[test]
fn module_binding_shadowed_by_inner_var() {
    let source = "var m = 'outer'; function f(){ var m = 'inner'; return eval('m'); } \
        globalThis.__r = String(f());";
    assert_probe(source, "inner");
}

// ── 探针 4：两级嵌套，upvalue 经 parent_uv_idx 链传递到最内层 eval ──
#[test]
fn module_binding_two_level_upvalue_chain() {
    let source = "var m = 'deep'; function g(){ function h(){ return eval('m'); } return h(); } \
        globalThis.__r = String(g());";
    assert_probe(source, "deep");
}

// ── 探针 5：模块 let 处于 TDZ 时 eval 读取抛 ReferenceError ──
#[test]
fn module_let_tdz_eval_throws_reference_error() {
    let source = "function f(){ return eval('m'); } \
        globalThis.__r = (() => { try { f(); return 'no-throw'; } \
        catch (e) { return e instanceof ReferenceError ? 'ref' : 'other'; } })(); \
        let m = 7;";
    assert_probe(source, "ref");
}

// ── 探针 6a：模块顶层直接 eval 读模块绑定（哨兵，现状已通过）──
#[test]
fn module_top_level_direct_eval_reads_binding() {
    let source = "var m = 'top'; globalThis.__r = String(eval('m'));";
    assert_probe(source, "top");
}

// ── 探针 6b：间接 eval 不继承模块环境（哨兵，现状已通过）──
#[test]
fn module_indirect_eval_isolated() {
    let source = "var m = 'iso'; function f(){ var e = eval; return e('typeof m'); } \
        globalThis.__r = String(f());";
    assert_probe(source, "undefined");
}

// ── 探针 8：import 绑定经嵌套函数直接 eval 读取（风险 ③ 实测）──
#[test]
fn module_import_read_via_nested_eval() {
    let cwd = std::env::current_dir().expect("cwd");
    let dir = cwd.join("__module_eval_import__");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("dep.mjs"), "export let d = 1;\nexport function bump(){ d = 2; }\n").expect("write dep");
    std::fs::write(
        dir.join("main.mjs"),
        "import { d, bump } from './dep.mjs';\n\
         function g(){ return eval('d'); }\n\
         function s(){ return d; }\n\
         globalThis.__r = String(g()) + ':' + String(s());\n\
         bump();\n\
         globalThis.__r2 = String(g()) + ':' + String(s()) + ':' + String(d);\n",
    )
    .expect("write main");
    let allocator = oxide_parser::Allocator::default();
    let source = std::fs::read_to_string(dir.join("main.mjs")).expect("read main");
    let program = oxide_parser::parse_module(&allocator, &source).expect("parse module");
    let module = Compiler::new()
        .compile_module(&program, dir.join("main.mjs").to_string_lossy().as_ref(), &mut FileLoader)
        .expect("compile module");
    let mut vm = support::new_vm_with_default_service();
    vm.run(&Arc::new(module)).expect("module run");
    let r1 = probe_str(&mut vm, "globalThis.__r");
    let r2 = probe_str(&mut vm, "globalThis.__r2");
    let _ = std::fs::remove_dir_all(&dir);
    // 快照语义：嵌套闭包读 import 是实例化期快照（bump 前 1）；顶层读活读（bump 后 2）。
    assert!(r1 == "1:1", "expected 1:1, got {r1:?}");
    assert!(r2 == "1:1:2", "expected 1:1:2, got {r2:?}");
}

/// 文件加载器：探针模块带依赖时用真实文件解析。
struct FileLoader;

impl ModuleSourceLoader for FileLoader {
    fn resolve(
        &mut self, base_dir: &str, specifier: &str, _attributes: &[(&str, &str)],
    ) -> Result<ResolvedModule, CompileError> {
        let joined = std::path::Path::new(base_dir).join(specifier);
        let full = std::fs::canonicalize(&joined).map_err(|e| CompileError::Unsupported {
            detail: format!("cannot read {specifier}: {e}"),
        })?;
        let src = std::fs::read_to_string(&full).map_err(|e| CompileError::Unsupported {
            detail: format!("cannot read {specifier}: {e}"),
        })?;
        Ok(ResolvedModule {
            source: src,
            path: full.to_string_lossy().into_owned(),
            kind: oxide_emit::module::ModuleKind::Js,
        })
    }
}

// ── 探针 7：写侧穿透——eval 裸写经写回落模块绑定（V8/node 同口径 7:7）──
// 模块 var 名进环境对象快照，eval 写环境属性后调用点读回：var 名经全局写臂/
// 寄存器路径写回模块绑定，f() 与模块 m 同见 7。
#[test]
fn module_eval_write_lands_env_snapshot() {
    let source = "var m = 42; function f(){ eval('m = 7'); return m; } \
        globalThis.__r = String(f()) + ':' + String(m);";
    assert_probe(source, "7:7");
}

// ── 探针 9：读侧 TDZ——顶层直接 eval 读 TDZ 模块 let，消息与 node 逐字一致 ──
#[test]
fn module_tdz_top_eval_read_throws_verbatim() {
    let source = "globalThis.__r = (() => { try { eval('tdzv'); return 'no-throw'; } \
        catch (e) { return e.message; } })(); let tdzv = 1;";
    assert_probe(source, "Cannot access 'tdzv' before initialization");
}

// ── 探针 10：初始化后顶层直接 eval 读模块 let 得值 ──
#[test]
fn module_tdz_top_eval_read_after_init() {
    let source = "let tdzv = 5; globalThis.__r = String(eval('tdzv'));";
    assert_probe(source, "5");
}

// ── 探针 11：cell 承载的模块顶层 let（被嵌套闭包捕获）初始化后顶层 eval 读 cell 现值 ──
#[test]
fn module_tdz_cell_backed_top_eval_read_after_init() {
    let source = "function f(){ try { return eval('tdzv'); } catch (e) { return 'tdz'; } } \
        globalThis.__pre = f(); let tdzv = 9; \
        globalThis.__r = __pre + ':' + String(eval('tdzv'));";
    assert_probe(source, "tdz:9");
}

// ── 探针 12：嵌套 eval 读模块顶层 TDZ let——初始化前抛、初始化后得值 ──
#[test]
fn module_tdz_nested_eval_read() {
    let source = "globalThis.__a = (() => { try { return eval('eval(\"tdzv\")'); } \
        catch (e) { return e.message; } })(); \
        let tdzv = 3; \
        globalThis.__b = eval('eval(\"tdzv\")'); \
        globalThis.__r = __a + ':' + String(__b);";
    assert_probe(source, "Cannot access 'tdzv' before initialization:3");
}

// ── 脚本帧镜像 TDZ 读侧：顶层 let 处于 TDZ 时，直接 eval、函数帧 eval 与嵌套
// eval 的读取都经全局词法镜像回退臂，未初始化名按 TDZ 语义抛错而非读成
// undefined 占位值。模块帧 with 包裹形态不可达（模块恒严格，with 是 SyntaxError）。

/// 编译并运行脚本，返回完成值字符串供断言。
fn run_script_result(source: &str) -> Result<String, String> {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).map_err(|e| format!("parse: {e:?}"))?;
    let module = Compiler::new().compile(&program).map_err(|e| format!("compile: {e}"))?;
    let mut vm = support::new_vm_with_default_service();
    let value = vm.run(&Arc::new(module)).map_err(|e| format!("run: {e}"))?;
    if value.is_string() {
        // SAFETY: value 是字符串值，其 JsString 指针在 VM 存活期内有效。
        return Ok(unsafe { (*value.as_string_ptr()).to_owned_string() });
    }
    Ok(format!("{value}"))
}

#[test]
fn script_tdz_top_eval_read_throws() {
    let s = "globalThis.__r = (() => { try { eval('tdzs'); return 'no-throw'; } \
        catch (e) { return e.message; } })(); let tdzs = 1; String(globalThis.__r)";
    let got = run_script_result(s).expect("run");
    assert_eq!(got, "Cannot access 'tdzs' before initialization", "source: {s}");
}

#[test]
fn script_tdz_function_eval_read_throws_and_after_init_value() {
    let s = "function f(){ return eval('tdzs'); } \
        globalThis.__a = (() => { try { return f(); } catch (e) { return e.message; } })(); \
        let tdzs = 4; \
        globalThis.__r = __a + ':' + String(f()) + ':' + String(eval('tdzs'));";
    let got = run_script_result(s).expect("run");
    assert_eq!(got, "Cannot access 'tdzs' before initialization:4:4", "source: {s}");
}

#[test]
fn script_tdz_nested_eval_read() {
    let s = "globalThis.__a = (() => { try { return eval('eval(\"tdzs\")'); } \
        catch (e) { return e.message; } })(); \
        let tdzs = 6; \
        globalThis.__b = eval('eval(\"tdzs\")'); \
        globalThis.__r = __a + ':' + String(__b);";
    let got = run_script_result(s).expect("run");
    assert_eq!(got, "Cannot access 'tdzs' before initialization:6", "source: {s}");
}

#[test]
fn script_nested_eval_tdz_in_eval_code_throws() {
    // 外层 eval 由函数帧调用（调用方环境对象为真实对象，内层 eval 走 E1 刷新路径）：
    // 外层 eval 代码自身处于 TDZ 的 let 物化为哨兵串，内层读取按 TDZ 语义抛错。
    let s = "function f(){ var fv = 1; return eval(\"try { eval('a'); 'no-throw' } catch (e) { e.message }; let a = 1;\"); } \
        globalThis.__r = f();";
    let got = run_script_result(s).expect("run");
    assert_eq!(got, "Cannot access 'a' before initialization", "source: {s}");
}

// ── switch 跳 case 的惰性物化：声明在 case 0（运行期被跳过），eval 调用点在 case 1
// （发射在声明点之后、运行在初始化之前）。cell 承载绑定（case 0 内闭包捕获）以哨兵
// 物化进环境对象：未引用该名时调用点静默（node 的惰性读取口径），引用时按 TDZ 语义抛错。

#[test]
fn script_switch_tdz_unread_name_stays_silent() {
    let s = "function f(){ switch (1) { \
        case 0: let x = 10; globalThis.__g = function(){ return x; }; eval('1+1'); \
        case 1: eval('2+2'); return 'silent'; } } \
        globalThis.__r = f();";
    let got = run_script_result(s).expect("run");
    assert_eq!(got, "silent", "source: {s}");
}

#[test]
fn script_switch_tdz_read_throws_verbatim() {
    let s = "function f(){ switch (1) { \
        case 0: let x = 10; globalThis.__g = function(){ return x; }; eval('1+1'); \
        case 1: try { return 'no-throw:' + eval('x'); } catch (e) { return e.message; } } } \
        globalThis.__r = f();";
    let got = run_script_result(s).expect("run");
    assert_eq!(got, "Cannot access 'x' before initialization", "source: {s}");
}

#[test]
fn script_switch_tdz_typeof_read_throws() {
    let s = "function f(){ switch (1) { \
        case 0: let x = 10; globalThis.__g = function(){ return x; }; eval('1+1'); \
        case 1: try { return 'no-throw:' + eval('typeof x'); } catch (e) { return e.message; } } } \
        globalThis.__r = f();";
    let got = run_script_result(s).expect("run");
    assert_eq!(got, "Cannot access 'x' before initialization", "source: {s}");
}

#[test]
fn script_switch_initialized_case_reads_cell_value() {
    // case 0 命中：声明点执行，case 1 的 eval 读 cell 现值得 10（宽容臂的已初始化档）。
    let s = "function f(){ switch (0) { \
        case 0: let x = 10; globalThis.__g = function(){ return x; }; eval('1+1'); \
        case 1: return String(eval('x')); } } \
        globalThis.__r = f();";
    let got = run_script_result(s).expect("run");
    assert_eq!(got, "10", "source: {s}");
}
