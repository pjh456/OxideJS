//! DCE 与 RegAlloc 开关的端到端差分：同一份源码经 4 种开关组合编译执行，
//! 输出必须一致。regalloc 关闭时虚拟寄存器直接当物理号，上限 253，脚本保持小。

use proptest::prelude::*;

use crate::support;

const COMBOS: [(bool, bool); 4] = [(true, true), (true, false), (false, true), (false, false)];

fn eval_switches(source: &str, dce: bool, regalloc: bool) -> String {
    let mut vm = support::new_vm();
    match support::run_with_switches(&mut vm, source, dce, regalloc) {
        Ok(result) => support::to_str(&vm, result),
        Err(e) => format!("error: {}", e.message),
    }
}

fn assert_switches_agree(source: &str) {
    let baseline = eval_switches(source, true, true);
    for (dce, regalloc) in COMBOS {
        let got = eval_switches(source, dce, regalloc);
        assert_eq!(got, baseline, "dce={dce} regalloc={regalloc} diverges on {source}: {got} vs {baseline}");
    }
}

// 死存储消除差分：DCE 删除被覆盖的赋值，结果不受影响。

#[test]
fn diff_dce_dead_store_across_switches() {
    assert_switches_agree("var a = 1; a = 2; a = 3; a");
    assert_switches_agree("function f() { var b = 10; b = b + 5; return b; } f()");
    assert_switches_agree("var c = 0; if (false) { c = 99; } c");
}

// RegAlloc 开关差分：寄存器压力脚本在关闭 RegAlloc 时走直传物理号路径。

#[test]
fn diff_regalloc_register_pressure_across_switches() {
    let mut src = String::new();
    for i in 0..40 {
        src.push_str(&format!("var r{i} = {i}; "));
    }
    src.push_str("r0 + r13 + r27 + r39");
    assert_switches_agree(&src);
}

// 四组合矩阵：算术、字符串、控制流与函数调用共用同一组断言。

#[test]
fn diff_switch_matrix_small_scripts() {
    let scripts = [
        "(2 + 3) * 4 - 1",
        "'ab' + 'cd'",
        "var s = 0; for (var i = 0; i < 5; i++) { s += i; } s",
        "function g(x) { return x * 2; } g(21)",
        "var o = {}; o.k = 7; o.k + 1",
    ];
    for src in scripts {
        assert_switches_agree(src);
    }
}

proptest! {
    // 算术性质：整数算式在 4 种开关组合下输出一致，且与期望值相等。
    #[test]
    fn prop_arithmetic_switches_agree(
        a in -1000i32..1000,
        b in -1000i32..1000,
        c in -1000i32..1000,
        d in -1000i32..1000,
    ) {
        let src = format!("({a}) * ({b}) + ({c}) - ({d})");
        let expected = (a as i64) * (b as i64) + (c as i64) - (d as i64);
        let baseline = eval_switches(&src, true, true);
        prop_assert_eq!(&baseline, &expected.to_string(), "{}", src);
        for (dce, regalloc) in COMBOS {
            prop_assert_eq!(
                &eval_switches(&src, dce, regalloc),
                &baseline,
                "dce={} regalloc={}",
                dce,
                regalloc
            );
        }
    }

    // 字符串拼接性质：拼接结果在 4 种开关组合下输出一致。
    #[test]
    fn prop_string_concat_switches_agree(
        x in "[a-zA-Z0-9 ]{1,8}",
        y in "[a-zA-Z0-9 ]{1,8}",
    ) {
        let src = format!("'{x}' + '{y}'");
        let expected = format!("{x}{y}");
        let baseline = eval_switches(&src, true, true);
        prop_assert_eq!(&baseline, &expected, "{}", src);
        for (dce, regalloc) in COMBOS {
            prop_assert_eq!(
                &eval_switches(&src, dce, regalloc),
                &baseline,
                "dce={} regalloc={}",
                dce,
                regalloc
            );
        }
    }

    // 死存储链性质：连续覆盖赋值后最终值与期望一致，且不受开关影响。
    #[test]
    fn prop_dead_store_chain_switches_agree(values in prop::collection::vec(-1000i32..1000, 1..20)) {
        let mut src = String::from("var v = 0;");
        for v in &values {
            src.push_str(&format!(" v = {v};"));
        }
        src.push_str(" v");
        let expected = values[values.len() - 1];
        let baseline = eval_switches(&src, true, true);
        prop_assert_eq!(&baseline, &expected.to_string(), "{}", src);
        for (dce, regalloc) in COMBOS {
            prop_assert_eq!(
                &eval_switches(&src, dce, regalloc),
                &baseline,
                "dce={} regalloc={}",
                dce,
                regalloc
            );
        }
    }
}
