//! 全局词法镜像写臂收口测试。
//!
//! 全局写臂（DEFINE_GLOBAL_PROP_C 与严格变体）头部镜像查询：顶层词法绑定
//! （镜像自有属性）在场时写落镜像槽位不落全局对象；严格写绑定存在检查双源
//! （全局对象自有或镜像自有）。间接 eval 裸写/严格写、直接 eval 回退路径写、
//! 自增、typeof 读全部经镜像对齐 V8；var 写臂与原型链名字判定不回归。

use std::sync::Arc;

use oxide_compiler::compiler::Compiler;
use oxide_compiler::DefaultCompilerService;
use oxide_parser::Allocator;
use oxide_types::value::JsValue;
use oxide_vm::vm::Vm;

fn eval(source: &str) -> Result<JsValue, String> {
    let allocator = Allocator::default();
    let program = oxide_parser::parse(&allocator, source).map_err(|e| format!("Parse error: {:?}", e))?;
    let module = Compiler::new().compile(&program).map_err(|e| format!("Compile error: {}", e))?;
    let mut vm = Vm::new();
    vm.set_compiler_service(Arc::new(DefaultCompilerService));
    vm.run(&Arc::new(module))
}

fn eval_truthy(source: &str) {
    let r = eval(source).expect("run");
    assert!(r.is_bool() && r.as_bool(), "expected true, got: {r:?}\nsource: {source}");
}

fn eval_err(source: &str) {
    let r = eval(source);
    assert!(r.is_err(), "expected error, got: {r:?}\nsource: {source}");
}

// ── 间接 eval 写：镜像命中臂 ──
#[test]
fn indirect_eval_write_updates_mirror() {
    eval_truthy("let z=9; (0,eval)(\"z=10\"); z === 10");
}

#[test]
fn indirect_eval_write_not_on_global_object() {
    eval_truthy("let z=9; (0,eval)(\"z=10\"); globalThis.z === undefined");
}

#[test]
fn strict_indirect_eval_write_updates_mirror() {
    eval_truthy("let t=3; (0,eval)(\"'use strict'; t=4\"); t === 4");
}

#[test]
fn indirect_eval_write_undefined_valued_lexical() {
    eval_truthy("let u=undefined; (0,eval)(\"u=5\"); u === 5");
}

#[test]
fn increment_via_indirect_eval() {
    eval_truthy("let c=1; (0,eval)(\"c++\"); c === 2");
}

#[test]
fn typeof_sees_mirror_lexical() {
    eval_truthy("let c=1; (0,eval)(\"typeof c\") === \"number\"");
}

// ── 直接 eval 回退路径写：镜像命中臂 ──
#[test]
fn direct_eval_write_updates_mirror() {
    eval_truthy("let z=9; eval(\"z=10\"); z === 10");
}

#[test]
fn direct_eval_strict_write_updates_mirror() {
    eval_truthy("let z=9; eval(\"'use strict'; z=10\"); z === 10");
}

#[test]
fn inherited_lexical_direct_eval_write() {
    eval_truthy("let z=9; (function(){ eval(\"z=10\"); })(); z === 10");
}

// ── 遮蔽与严格判定 ──
#[test]
fn lexical_shadows_global_property() {
    eval_truthy("let z=9; globalThis.z=11; z === 9");
}

#[test]
fn strict_write_missing_name_throws() {
    eval_err("(function(){ 'use strict'; zz_missing_write_name=1; })()");
}

#[test]
fn strict_prototype_name_still_throws() {
    eval_err("(function(){ 'use strict'; toString=1; })()");
}

// ── 镜像未命中臂：var 写仍落全局对象 ──
#[test]
fn var_write_still_lands_on_global_object() {
    eval_truthy("var v=1; (0,eval)(\"v=2\"); v === 2 && globalThis.v === 2");
}
