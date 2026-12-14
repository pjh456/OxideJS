//! 全局词法镜像写臂收口测试。
//!
//! 全局写臂（DEFINE_GLOBAL_PROP_C 与严格变体）头部镜像查询：顶层词法绑定
//! （镜像自有属性）在场时写落镜像槽位不落全局对象；严格写绑定存在检查双源
//! （全局对象自有或镜像自有）。间接 eval 裸写/严格写、直接 eval 回退路径写、
//! 自增、typeof 读全部经镜像对齐 V8；var 写臂与原型链名字判定不回归。
//! 已初始化标志区分时间死区：预声明占位登记未初始化，严格隐式全局写对
//! 未初始化绑定抛 ReferenceError；声明点与赋值的普通镜像写完成初始化。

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

// ── 已初始化标志：严格写按 TDZ 状态分流 ──
// 预声明占位登记未初始化；声明点（带初始化器、无初始化器、赋值）的普通
// 镜像写移除登记。严格隐式全局写对未初始化绑定抛 ReferenceError。

#[test]
fn strict_tdz_write_before_declaration_throws() {
    eval_err("(0,eval)(\"'use strict'; tz_x=9\"); let tz_x;");
}

#[test]
fn strict_tdz_error_message_matches_v8() {
    eval_truthy(
        "(function(){try{(0,eval)(\"'use strict'; tz_msg=1\")}catch(e){return e.message === \"Cannot access 'tz_msg' before initialization\"}})(); let tz_msg;",
    );
}

#[test]
fn strict_write_after_initialized_declaration_succeeds() {
    eval_truthy("let zi=9; (0,eval)(\"'use strict'; zi=10\"); zi === 10");
}

#[test]
fn bare_let_declaration_point_initializes_mirror() {
    // 无初始化器声明的声明点补普通镜像写：此后严格写不再按 TDZ 抛错。
    eval_truthy("let bu; (0,eval)(\"'use strict'; bu=7\"); bu === 7");
}

#[test]
fn assignment_before_declaration_point_initializes_mirror() {
    // 占位期的赋值镜像写同样完成初始化。
    eval_truthy("let ab; ab=3; (0,eval)(\"'use strict'; ab=4\"); ab === 4");
}

#[test]
fn sloppy_tdz_write_silent_and_clobbered_by_declaration() {
    // 记录的偏差：sloppy 占位期写不抛（V8 抛），静默写 9 后被声明点的
    // undefined 镜像写覆盖，终值 undefined（与 V8 的 InitializeBoundName 同机制）。
    eval_truthy("(0,eval)(\"tz_y=9\"); let tz_y; tz_y === undefined");
}
