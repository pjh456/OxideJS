//! 模块帧绑定在直接 eval 子帧的继承：模块顶层绑定建 cell，嵌套函数帧经
//! upvalue 持有，eval 物化点对继承条目读 upvalue 而非死寄存器。覆盖模块
//! var/let/const/函数声明读取、内层遮蔽、两级嵌套 upvalue 链、TDZ、顶层
//! 哨兵与写侧快照。

use std::sync::Arc;

use oxide_compiler::compiler::Compiler;
use oxide_emit::module::{ModuleSourceLoader, ResolvedModule};
use oxide_vm::vm::Vm;

/// 无依赖加载器：探针模块不带 import，resolve 不应被调用。
struct InlineLoader;

impl ModuleSourceLoader for InlineLoader {
    fn resolve(
        &mut self, _base_dir: &str, specifier: &str, _attributes: &[(&str, &str)],
    ) -> Result<ResolvedModule, String> {
        Err(format!("探针模块不应有依赖: {specifier}"))
    }
}

/// 编译并运行模块，返回同一 VM 供后续脚本探针读取 globalThis。
fn run_module(source: &str) -> Vm {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse_module(&allocator, source).expect("parse module");
    let module = Compiler::new()
        .compile_module(&program, "main.mjs", &mut InlineLoader)
        .expect("compile module");
    let mut vm = Vm::new();
    vm.set_compiler_service(Arc::new(oxide_compiler::DefaultCompilerService));
    vm.run(&Arc::new(module))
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
    let mut vm = Vm::new();
    vm.set_compiler_service(Arc::new(oxide_compiler::DefaultCompilerService));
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
    ) -> Result<ResolvedModule, String> {
        let joined = std::path::Path::new(base_dir).join(specifier);
        let full = std::fs::canonicalize(&joined).map_err(|e| format!("cannot read {specifier}: {e}"))?;
        let src = std::fs::read_to_string(&full).map_err(|e| format!("cannot read {specifier}: {e}"))?;
        Ok(ResolvedModule {
            source: src,
            path: full.to_string_lossy().into_owned(),
            kind: oxide_emit::module::ModuleKind::Js,
        })
    }
}

// ── 探针 7：写侧快照——eval 裸写落环境对象属性，模块绑定不变 ──
// V8 实测为 7:7（eval 变量环境链可达模块环境，写穿透到模块绑定）；oxide 的
// 环境对象快照语义（写落属性不传播）是既定中间态，写回传播归后续刀。
#[test]
fn module_eval_write_lands_env_snapshot() {
    let source = "var m = 42; function f(){ eval('m = 7'); return m; } \
        globalThis.__r = String(f()) + ':' + String(m);";
    assert_probe(source, "42:42");
}
