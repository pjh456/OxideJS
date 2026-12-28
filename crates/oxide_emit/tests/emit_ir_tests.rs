//! 脚本顶层形态的 IR 级结构断言：parse → `emit_program` 为止，钉死现状 emit 行为。
//!
//! 结构断言顺序无关：只表达 存在 / 计数 / 名字集 / 键名集。GDI 序言对组与 var 入口
//! MAKE_CELL 组的发射序已按名排序固定，但断言仍只取键名集，不依赖寄存器号
//! 与 `n_registers` 绝对值；发射序确定性由 `emission_order_stable_across_compiles`
//! 单独锁定。

use std::collections::HashMap;
use std::collections::HashSet;

use oxide_bytecode::opcode::OpCode;
use oxide_emit::{Constant, Emitter};
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_ir::IRFunction;

/// 夹具：parse + 脚本口径 emit，失败 panic 带源串。
fn emit_ir(src: &str) -> IRFunction {
    let alloc = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&alloc, src).unwrap_or_else(|errs| panic!("parse 失败 {src:?}: {errs:?}"));
    Emitter::new()
        .emit_program(&program, false, false, false)
        .unwrap_or_else(|e| panic!("emit 失败 {src:?}: {e}"))
}

/// 字节码指纹：`CompiledModule` 未派生 `Debug`，逐字段展开为确定串（子模块递归）。
///
/// 覆盖字节码位模式、常量池、寄存器布局、内置槽映射与闭包捕获描述。
fn bytecode_fingerprint(m: &oxide_bytecode::module::CompiledModule) -> String {
    let mut out = format!(
        "bc={:?};k={:?};nr={};na={};pb={};bim={:?};uv={:?};cn={};",
        m.bytecode,
        m.constants,
        m.n_registers,
        m.n_args,
        m.param_base,
        m.builtin_reg_map,
        m.upvalue_captures,
        m.cells_needed
    );
    for sub in &m.sub_modules {
        out.push_str(&bytecode_fingerprint(sub));
    }
    out
}

/// 同进程连续编译 src 八次，逐次比对 IR 与字节码指纹，断言全等。
fn assert_emission_stable(src: &str, is_eval_script: bool) {
    let mut fingerprints: Vec<(String, String)> = Vec::new();
    for _ in 0..8 {
        let alloc = oxide_parser::Allocator::default();
        let program = oxide_parser::parse(&alloc, src).unwrap_or_else(|e| panic!("parse 失败 {src:?}: {e:?}"));
        let ir = Emitter::new()
            .emit_program(&program, false, is_eval_script, false)
            .unwrap_or_else(|e| panic!("emit 失败 {src:?}: {e}"));
        let bytecode = oxide_ir::lower::lower(&ir).unwrap_or_else(|e| panic!("lower 失败 {src:?}: {e}"));
        fingerprints.push((format!("{ir:?}"), bytecode_fingerprint(&bytecode)));
    }
    let first = &fingerprints[0];
    for (i, fp) in fingerprints.iter().enumerate().skip(1) {
        assert_eq!(fp.0, first.0, "第 {i} 次编译 IR 指纹漂移：{src:?}");
        assert_eq!(fp.1, first.1, "第 {i} 次编译字节码指纹漂移：{src:?}");
    }
}

/// 发射序确定性：同进程多次编译，GDI 序言、函数入口 MAKE_CELL 的指令序及
/// 常量池/内置槽映射/字节码逐位不随 HashSet 随机迭代序漂移。
#[test]
fn emission_order_stable_across_compiles() {
    // 多个顶层 var 驱动 GDI 序言；函数内多个被捕获 var 驱动函数入口 MAKE_CELL。
    assert_emission_stable(
        "var b=1,a=2,d=3,c=4; function f(){ var z=1,y=2; return function(){ return z+y+a; }; } f();",
        false,
    );
    // eval 顶层函数声明撞多个不可写全局内置名时，抛错消息名选择按源序稳定。
    assert_emission_stable("function Infinity(){} function NaN(){}", true);
}

fn count_op(insts: &[Inst], op: OpCode) -> usize {
    insts.iter().filter(|i| i.op == op).count()
}

fn tree_count(ir: &IRFunction, op: OpCode) -> usize {
    let mut n = count_op(&ir.insts, op);
    for sub in &ir.nested {
        n += tree_count(sub, op);
    }
    n
}

fn pool_strings(ir: &IRFunction) -> HashSet<String> {
    ir.constants
        .iter()
        .filter_map(|c| if let Constant::String(s) = c { Some(s.clone()) } else { None })
        .collect()
}

/// 寄存器 → 其被 LOAD_CONST 装入的常量（vreg 号单调不复用，映射唯一）。
fn loaded_consts(ir: &IRFunction) -> HashMap<u32, &Constant> {
    let mut m: HashMap<u32, &Constant> = HashMap::new();
    for i in &ir.insts {
        if i.op == OpCode::LOAD_CONST {
            if let (Operand::Reg(r), Operand::Const(c)) = (&i.rd, &i.a) {
                m.insert(*r, &ir.constants[*c as usize]);
            }
        }
    }
    m
}

/// 指定 opcode 的 b 槽键寄存器回溯其 LOAD_CONST 装入的池字符串名集。
/// 用于 GDI 序言对组（`DEFINE_GLOBAL_PROP_IF_ABSENT`）与顶层 A 侧全局写
/// （`DEFINE_GLOBAL_PROP`）的键名集断言（对序逐进程轮换，只按名集断言）。
fn key_names_of(ir: &IRFunction, op: OpCode) -> HashSet<String> {
    let loads = loaded_consts(ir);
    let mut keys = HashSet::new();
    for i in &ir.insts {
        if i.op == op {
            if let Operand::Reg(r) = &i.b {
                if let Some(Constant::String(s)) = loads.get(r) {
                    keys.insert(s.clone());
                }
            }
        }
    }
    keys
}

fn gdi_key_names(ir: &IRFunction) -> HashSet<String> {
    key_names_of(ir, OpCode::DEFINE_GLOBAL_PROP_IF_ABSENT)
}

fn define_global_prop_keys(ir: &IRFunction) -> HashSet<String> {
    key_names_of(ir, OpCode::DEFINE_GLOBAL_PROP)
}

fn class_flags_scan(f: &IRFunction, base: &mut bool, derived: &mut bool, home: &mut bool) {
    if f.is_class_constructor && !f.is_derived_constructor {
        *base = true;
    }
    if f.is_class_constructor && f.is_derived_constructor {
        *derived = true;
    }
    if f.needs_home_object {
        *home = true;
    }
    for n in &f.nested {
        class_flags_scan(n, base, derived, home);
    }
}

/// 面 1：GDI 序言只覆盖顶层 var 名，lexical（let/const）不进序言。
#[test]
fn gdi_prologue_covers_var_not_lexical() {
    let ir = emit_ir("var a = 1; var b = 2; let c = 3;");
    assert_eq!(
        gdi_key_names(&ir),
        ["a", "b"].map(String::from).into_iter().collect(),
        "GDI 序言键名集应恰为顶层 var 名"
    );
}

/// 面 2：顶层函数声明的 GDI 检查、全局绑定与闭包物化形态。
#[test]
fn top_level_function_declaration() {
    let ir = emit_ir("function f(n) { return n + 1; }");
    assert_eq!(count_op(&ir.insts, OpCode::CAN_DECLARE_GLOBAL_FUNC), 1);
    assert_eq!(count_op(&ir.insts, OpCode::DEFINE_GLOBAL_FUNC_BIND), 1);
    assert_eq!(count_op(&ir.insts, OpCode::CREATE_CLOSURE), 1);
    assert_eq!(ir.nested.len(), 1);
    assert!(ir.is_top_level);
    let f = &ir.nested[0];
    assert_eq!(f.function_name.as_deref(), Some("f"));
    assert_eq!(f.function_length, 1);
    assert!(!f.is_top_level);
}

/// 面 3：块级函数入口物化——每块函数全流恰 1 个 CREATE_CLOSURE（声明点不重编），
/// 外层 var 写回存在；三常量名（NaN）被守卫：无 GDI 对、无 A 侧全局写。
#[test]
fn block_fn_entry_materialized_once() {
    let src = "{ function g() { return 2; } var y = g(); }\n\
               label: { function h() { return 3; } }\n\
               for (var i = 0; i < 1; i++) { function f() { return i; } }\n\
               label3: { function NaN() { return 0; } }";
    let ir = emit_ir(src);
    assert_eq!(tree_count(&ir, OpCode::CREATE_CLOSURE), 4, "块函数数 = 闭包物化数");
    assert_eq!(
        gdi_key_names(&ir),
        ["f", "g", "h", "i", "y"].map(String::from).into_iter().collect(),
        "GDI 键名集应含外层 var 与块函数泄漏名，不含三常量名 NaN"
    );
    assert_eq!(
        define_global_prop_keys(&ir),
        ["f", "g", "h", "i"].map(String::from).into_iter().collect(),
        "A 侧全局写键名集不含 NaN（不可写内置守卫）"
    );
    assert!(count_op(&ir.insts, OpCode::STORE_VAR) >= 1, "外层 var 写回 STORE_VAR 应存在");
}

/// 面 4：三级闭包链的 cell 分配与 upvalue 捕获（cell 下标按名排序分配）。
#[test]
fn closure_captures_cell_and_upvalue() {
    let src = "function f() { var x = 1; var s = 0; return function g() { x = x + 1; \
               return function h() { s = s + x; return x; }; }; }";
    let ir = emit_ir(src);
    let f = &ir.nested[0];
    assert!(f.cells_needed >= 1);
    assert!(count_op(&f.insts, OpCode::MAKE_CELL) >= 1);
    let g = &f.nested[0];
    let g_cells: HashMap<&str, u8> = g.upvalue_captures.iter().map(|c| (c.name.as_str(), c.cell_idx)).collect();
    let mut expected: HashMap<&str, u8> = HashMap::new();
    expected.insert("s", 0);
    expected.insert("x", 1);
    assert_eq!(g_cells, expected, "g 的捕获应按名排序分配 cell 下标");
    assert!(count_op(&g.insts, OpCode::LOAD_UPVALUE) >= 1);
    assert!(count_op(&g.insts, OpCode::STORE_UPVALUE) >= 1);
    let h = &g.nested[0];
    let h_names: HashSet<&str> = h.upvalue_captures.iter().map(|c| c.name.as_str()).collect();
    let mut expected_names: HashSet<&str> = HashSet::new();
    expected_names.insert("s");
    expected_names.insert("x");
    assert_eq!(h_names, expected_names);
    assert!(
        h.upvalue_captures.iter().all(|c| c.parent_uv_idx.is_some()),
        "链式捕获应经父闭包 upvalue 数组取 cell"
    );
}

/// 面 13：直接子函数（深度 0）形参默认值对父级绑定的直接引用须纳入父捕获集
/// （父建 cell、子建 upvalue），否则逃逸闭包缺参调用经 LOAD_VAR 读父帧死寄存器取陈旧值。
#[test]
fn nested_fn_default_ref_captures_parent_binding() {
    let src = "function f() { var x = 1; var g = function(a = x) { return a; }; return g; }";
    let ir = emit_ir(src);
    let f = &ir.nested[0];
    assert!(f.cells_needed >= 1, "父函数应为默认值引用的 x 建 cell");
    assert!(count_op(&f.insts, OpCode::MAKE_CELL) >= 1, "父函数入口应发 MAKE_CELL");
    let g = &f.nested[0];
    let g_names: HashSet<&str> = g.upvalue_captures.iter().map(|c| c.name.as_str()).collect();
    assert!(g_names.contains("x"), "子函数形参默认值引用的 x 应成为子 upvalue");
}

/// 面 5：对象 rest 展开与数组 holes 的现状形态：REST_OBJECT 的 ext 键是排除键
/// （显式绑定的键名）；解构赋值经 for-of 迭代面（FOR_OF_INIT）逐元素绑定，
/// 空洞元素被消费但不绑定；常量池含 Undefined。
#[test]
fn destructured_rest_and_holes() {
    let src = "var {a, ...r} = {a: 1, b: 2}; var [x, , z] = [1, 2, 3]; \
               var p = [[\"k\", 1]]; for (var [k, v] of p) {}";
    let ir = emit_ir(src);
    let rest = ir
        .insts
        .iter()
        .find(|i| i.op == OpCode::REST_OBJECT)
        .expect("REST_OBJECT 应存在");
    assert_eq!(rest.ext.len(), 1);
    assert_eq!(
        ir.constants[rest.ext[0] as usize],
        Constant::String("a".to_string()),
        "REST_OBJECT 排除键应为显式绑定的键名"
    );
    assert!(count_op(&ir.insts, OpCode::FOR_OF_INIT) >= 1);
    assert!(ir.constants.iter().any(|c| matches!(c, Constant::Undefined)), "常量池应含 Undefined");
}

/// B3：数组 rest 参数解构。`...[a, b]` 经 CREATE_REST_ARRAY 收集实参后用 for-of
/// 迭代面解构成叶绑定；rest 不计入固定形参（param_layout.count 为 0）。
#[test]
fn rest_param_array_destructuring() {
    let f = &emit_ir("function f(...[a, b]) { return a + b; }").nested[0];
    assert_eq!(count_op(&f.insts, OpCode::CREATE_REST_ARRAY), 1, "rest 参数应发一条 CREATE_REST_ARRAY");
    assert!(count_op(&f.insts, OpCode::FOR_OF_INIT) >= 1, "数组解构应走 for-of 迭代面");
    assert_eq!(count_op(&f.insts, OpCode::TO_OBJECT), 0, "数组解构不走 ToObject");
    assert_eq!(f.param_layout.count, 0, "rest 不计入固定形参");
}

/// B3：对象 rest 参数解构。`...{x, y}` 经 CREATE_REST_ARRAY 后 ToObject 读属性，
/// 不走 for-of 迭代面。
#[test]
fn rest_param_object_destructuring() {
    let f = &emit_ir("function f(...{x, y}) { return x + y; }").nested[0];
    assert_eq!(count_op(&f.insts, OpCode::CREATE_REST_ARRAY), 1, "rest 参数应发一条 CREATE_REST_ARRAY");
    assert!(count_op(&f.insts, OpCode::TO_OBJECT) >= 1, "对象解构应先 ToObject");
    assert_eq!(count_op(&f.insts, OpCode::FOR_OF_INIT), 0, "对象解构不走 for-of 迭代面");
}

/// B3：箭头函数与函数表达式的解构 rest 同形（入口统一走 push_rest_param）。
#[test]
fn rest_param_arrow_and_expression_destructuring() {
    let arrow = &emit_ir("((...[a, b]) => a + b)(1, 2, 3);").nested[0];
    assert!(arrow.is_arrow, "首层嵌套应为箭头函数");
    assert_eq!(count_op(&arrow.insts, OpCode::CREATE_REST_ARRAY), 1);
    assert!(count_op(&arrow.insts, OpCode::FOR_OF_INIT) >= 1);

    let fe = &emit_ir("var f = function(...{x}) { return x; };").nested[0];
    assert_eq!(count_op(&fe.insts, OpCode::CREATE_REST_ARRAY), 1);
    assert!(count_op(&fe.insts, OpCode::TO_OBJECT) >= 1);
}

/// B3：rest 叶名捕获扫描。解构 rest 的叶绑定进 own_bindings，嵌套闭包经 upvalue
/// 捕获，叶名在函数入口经 emit_bind_target 的 MAKE_CELL 路径建 cell。
#[test]
fn rest_param_leaf_captured_by_nested_closure() {
    let f = &emit_ir("function f(...[a]) { return function() { return a; }; }").nested[0];
    let g = &f.nested[0];
    assert!(g.upvalue_captures.iter().any(|c| c.name == "a"), "嵌套闭包应捕获数组 rest 叶名 a");
    assert!(count_op(&f.insts, OpCode::MAKE_CELL) >= 1, "被捕获的 rest 叶名应建 cell");

    let f2 = &emit_ir("function f(...{x}) { return function() { return x; }; }").nested[0];
    let g2 = &f2.nested[0];
    assert!(g2.upvalue_captures.iter().any(|c| c.name == "x"), "嵌套闭包应捕获对象 rest 叶名 x");
    assert!(count_op(&f2.insts, OpCode::MAKE_CELL) >= 1);
}

/// B3：rest 内嵌默认值与空 rest。`...[a = 5]` 的默认值右侧纳入捕获分析；`...[]`
/// 空模式编译成功，仅发 CREATE_REST_ARRAY 无叶绑定。
#[test]
fn rest_param_embedded_default_and_empty() {
    let f = &emit_ir("function f(...[a = 5]) { return a; }").nested[0];
    assert_eq!(count_op(&f.insts, OpCode::CREATE_REST_ARRAY), 1);
    assert!(count_op(&f.insts, OpCode::FOR_OF_INIT) >= 1);

    let e = &emit_ir("function f(...[]) { return 1; }").nested[0];
    assert_eq!(count_op(&e.insts, OpCode::CREATE_REST_ARRAY), 1, "空 rest 仍收集实参数组");
    assert_eq!(count_op(&e.insts, OpCode::FOR_OF_NEXT), 0, "空模式无元素可迭代");
}

/// B3：标识符 rest 保持原路径，零解构指令（无 for-of、无 ToObject）。
#[test]
fn rest_param_identifier_unchanged() {
    let f = &emit_ir("function f(...r) { return r; }").nested[0];
    assert_eq!(count_op(&f.insts, OpCode::CREATE_REST_ARRAY), 1);
    assert_eq!(count_op(&f.insts, OpCode::FOR_OF_INIT), 0, "标识符 rest 不解构");
    assert_eq!(count_op(&f.insts, OpCode::TO_OBJECT), 0, "标识符 rest 不 ToObject");
}

/// 面 6：模板字面量的 TEMPLATE_STR 面与 quasis 池键（键经 string_forge 编码，
/// 纯 ASCII 键按值还原即原形态）。全字面量模板已折单常量（见字符串域折叠
/// 测试），此处用非字面量内插表达式保持 TEMPLATE_STR 路径。
#[test]
fn template_literal_pool_keys() {
    let src = "\"use strict\";\nvar x = 1;\nconst t = `a${x}b`;\nconst tag = (s) => s[0];\ntag`x${2}y`";
    let ir = emit_ir(src);
    assert!(count_op(&ir.insts, OpCode::TEMPLATE_STR) >= 1);
    let pool = pool_strings(&ir);
    assert!(pool.contains("a") && pool.contains("b"), "quasis 池键按值应含 a/b: {pool:?}");
}

/// 面 7：类构造器/派生标志、home object 与私有名指令面。
#[test]
fn class_nested_flags() {
    let src = "class B { m() { return 1; } } class A extends B { #p = 2; static s = 3; \
               m() { return this.#p; } }";
    let ir = emit_ir(src);
    let (mut base, mut derived, mut home) = (false, false, false);
    class_flags_scan(&ir, &mut base, &mut derived, &mut home);
    assert!(base, "基类构造器应标 is_class_constructor");
    assert!(derived, "extends 构造器应标 is_derived_constructor");
    assert!(home, "原型方法应标 needs_home_object");
    assert!(tree_count(&ir, OpCode::INIT_PRIVATE) >= 1, "私有字段初始化面应存在");
    assert!(tree_count(&ir, OpCode::GET_PRIVATE) >= 1, "私有成员读面应存在");
}

/// 面 9：对象字面量方法挂 home object（模块标 needs_home_object 且树内存在
/// SET_HOME_OBJECT），计算型 super 成员发 SUPER_GET_PROP 且 this 装载先于键表达式。
#[test]
fn object_method_home_object_and_computed_super() {
    let src = "var o = { m() { return super.x; }, g() { return super[k]; } };";
    let ir = emit_ir(src);
    let (mut _base, mut _derived, mut home) = (false, false, false);
    class_flags_scan(&ir, &mut _base, &mut _derived, &mut home);
    assert!(home, "对象方法应标 needs_home_object");
    assert!(tree_count(&ir, OpCode::SET_HOME_OBJECT) >= 2, "对象方法应挂 SET_HOME_OBJECT");
    assert!(tree_count(&ir, OpCode::SUPER_GET_PROP) >= 2, "super 读应发 SUPER_GET_PROP");

    // 计算型 super 成员：this 装载（LOAD_VAR This）先于键表达式求值（规范序）。
    let m_body = ir
        .nested
        .iter()
        .find(|f| f.function_name.as_deref() == Some("g"))
        .expect("方法 g 应存在");
    let this_pos = m_body
        .insts
        .iter()
        .position(|i| i.op == OpCode::LOAD_VAR && matches!(i.a, Operand::This))
        .expect("应存在 LOAD_VAR This");
    let super_pos = m_body
        .insts
        .iter()
        .position(|i| i.op == OpCode::SUPER_GET_PROP)
        .expect("应存在 SUPER_GET_PROP");
    assert!(this_pos < super_pos, "this 装载应先于 SUPER_GET_PROP");
}

/// 面 8：严格模式标志在函数体内与脚本顶层的继承口径。
#[test]
fn strict_flag_inherited() {
    let ir = emit_ir("function f() { \"use strict\"; } function g() { return 1; }");
    let by_name = |n: &str| -> &IRFunction {
        ir.nested
            .iter()
            .find(|f| f.function_name.as_deref() == Some(n))
            .unwrap_or_else(|| panic!("nested 缺 {n}"))
    };
    assert!(by_name("f").is_strict, "函数体内 use strict 应置位");
    assert!(!by_name("g").is_strict, "无 directive 函数不应继承严格");
    let top = emit_ir("\"use strict\"; var x = 1;");
    assert!(top.is_strict, "脚本顶层 use strict 应置位");
}

/// 面 9：未捕获 `var` 名在函数入口补发 undefined 定义（预声明只登记槽位，
/// 声明点对已绑定名跳过 undefined 写，入口缺定义会使首次写入前读取取到残留）。
#[test]
fn var_entry_init_emits_undefined_store() {
    let ir = emit_ir("function f() { var x; return typeof x; }");
    let f = &ir.nested[0];
    assert_eq!(count_op(&f.insts, OpCode::STORE_VAR), 1, "未捕获 var 应在函数入口恰写一次 undefined");
}

/// 面 10：入口补写的过滤面——形参、`arguments`、捕获名不触发补写，
/// 多个未捕获 var 名各自补一条。
#[test]
fn var_entry_init_filters_params_arguments_captured() {
    let param = emit_ir("function f(a) { var x; return typeof a + typeof x; }");
    assert_eq!(count_op(&param.nested[0].insts, OpCode::STORE_VAR), 1, "形参名不补写，仅未捕获 var 补写");

    let arguments = emit_ir("function f() { var x; return arguments.length + typeof x; }");
    assert_eq!(
        count_op(&arguments.nested[0].insts, OpCode::STORE_VAR),
        1,
        "arguments 名不补写，未捕获 var 补写"
    );

    let captured = emit_ir("function f() { var x; return function g() { return typeof x; }; }");
    assert_eq!(
        count_op(&captured.nested[0].insts, OpCode::STORE_VAR),
        0,
        "捕获名由入口 MAKE_CELL(undefined) 实例化，不再补 STORE_VAR"
    );

    let multi = emit_ir("function f() { var a, b; return typeof a + typeof b; }");
    assert_eq!(count_op(&multi.nested[0].insts, OpCode::STORE_VAR), 2, "多 var 名各自补一条入口定义");
}

/// 面 11：source_encoded 口径下正则源池键为 marker 形态（与静态口径的明文键不同形）。
#[test]
fn source_encoded_regex_pool_key() {
    let src = "var r = /\\ud800/g;";
    let encode_ir = {
        let alloc = oxide_parser::Allocator::default();
        let program = oxide_parser::parse(&alloc, src).unwrap();
        Emitter::new()
            .with_source_encoded(true)
            .emit_program(&program, false, false, false)
            .unwrap()
    };
    let static_ir = emit_ir(src);
    let enc = pool_strings(&encode_ir);
    assert!(enc.contains("\u{FFFD}d800"), "编码源池键应为 FFFD+hex marker 形态: {enc:?}");
    assert!(!enc.contains("\\ud800"));
    assert!(pool_strings(&static_ir).contains("\\ud800"), "静态源池键为明文转义文本");
}

/// 面 12：块函数抑制集含解构形参叶名——块函数名撞叶名时不建外层 var 绑定、
/// 声明点不写回（STORE_VAR 少一条写回）；非抑制名块函数有入口 undefined 写
/// 与声明点写回。
#[test]
fn block_fn_suppressed_by_destructured_param_leaf() {
    // 撞解构叶名：叶名绑定（1）+ 块函数物化自写（1）= 2，无外层 var 写回。
    let suppressed = emit_ir("function f({x}) { { function x() { return 1; } } return 2; }");
    let f = &suppressed.nested[0];
    assert_eq!(count_op(&f.insts, OpCode::STORE_VAR), 2, "撞解构叶名的块函数被抑制：无外层 var 写回");

    // 非抑制对照：入口 undefined 写（1）+ 块函数物化自写（1）+ 外层 var 写回（1）= 3。
    let control = emit_ir("function f() { { function y() { return 1; } } return 2; }");
    let fc = &control.nested[0];
    assert_eq!(
        count_op(&fc.insts, OpCode::STORE_VAR),
        3,
        "非抑制块函数应有入口 undefined 写与外层 var 写回"
    );
}

/// 面 22：Annex B.3.3.3 早期错误跳过——sloppy eval 代码内块函数名撞同树词法
/// 声明时编译不报重复声明错，且函数声明不覆写词法绑定（STORE_VAR 少一条写回）；
/// 非 eval 脚本形按位置口径同判（同块 let 压掉支臂函数）。
#[test]
fn eval_early_error_skip_no_binding() {
    // base 形：碰撞在 eval 顶层 let。编译成功且函数不覆写词法绑定。
    let alloc = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&alloc, "let f = 123; if (true) function f() {}").unwrap();
    let ir = Emitter::new()
        .emit_program(&program, false, true, false)
        .unwrap_or_else(|e| panic!("base 形应编译成功：{e}"));
    // `let f = 123` 初始化写（1）+ 函数声明不覆写词法绑定（0）= 1。
    assert_eq!(count_op(&ir.insts, OpCode::STORE_VAR), 1, "早期错误跳过：函数声明不覆写词法绑定");

    // -block 形：碰撞在同块 let。编译不报「Identifier has already been declared」。
    let alloc = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&alloc, "{ let f = 123; if (true) function f() {} }").unwrap();
    let _ir = Emitter::new()
        .emit_program(&program, false, true, false)
        .unwrap_or_else(|e| panic!("-block 形应编译成功：{e}"));

    // 非 eval 脚本形态：同块 let 压掉支臂函数，指令面与 eval 形一致——
    // `let f = 123` 初始化写（1）+ 函数声明不覆写词法绑定（0）= 1。
    let alloc = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&alloc, "{ let f = 123; if (true) function f() {} }").unwrap();
    let ir = Emitter::new()
        .emit_program(&program, false, false, false)
        .unwrap_or_else(|e| panic!("非 eval 脚本形应编译成功：{e}"));
    assert_eq!(
        count_op(&ir.insts, OpCode::STORE_VAR),
        1,
        "非 eval 脚本形：支臂函数被同块 let 压掉，不覆写词法绑定"
    );
}

/// 面 14：双常量折叠入口结构回归——双字面量算术编译后目标操作码计数为 0、
/// 常量池含折值，锁死折叠入口不随后续重构丢失。
#[test]
fn binary_literal_fold_entry() {
    // `2 * 3` 乘法编码恒为 f64 → Number(6.0)；`1 + 2` 为 int+int → Int(3)。
    // 两操作数均为直接字面量才折（复合子表达式如 `1 + 2 * 3` 的外层加法不折）。
    let ir = emit_ir("var a = 2 * 3; var b = 1 + 2;");
    assert_eq!(count_op(&ir.insts, OpCode::MUL), 0, "双字面量乘法应折叠，MUL 计数为 0");
    assert_eq!(count_op(&ir.insts, OpCode::ADD), 0, "双字面量加法应折叠，ADD 计数为 0");
    assert!(ir.constants.contains(&Constant::Number(6.0)), "常量池应含乘法折值 Number(6.0)");
    assert!(ir.constants.contains(&Constant::Int(3)), "常量池应含加法折值 Int(3)");
}

/// 面 15：字符串域链折叠命中矩阵——全操作数为可折叠字面量且至少一个字符串
/// 字面量时，Addition 链折单字符串常量：ADD/CONCAT_N 计数为 0、池含折值键。
#[test]
fn string_chain_fold_hit() {
    // 纯字符串链：池含 "ab"。
    let ir = emit_ir("var s = \"a\" + \"b\";");
    assert_eq!(count_op(&ir.insts, OpCode::ADD), 0, "全字面量字符串链应折叠，ADD 计数为 0");
    assert_eq!(count_op(&ir.insts, OpCode::CONCAT_N), 0, "全字面量字符串链应折叠，CONCAT_N 计数为 0");
    assert!(pool_strings(&ir).contains("ab"), "池应含折值 ab");

    // 字符串加数字加布尔加 null：池含 "a1truenull"。
    let ir = emit_ir("var s = \"a\" + 1 + true + null;");
    assert_eq!(count_op(&ir.insts, OpCode::ADD), 0);
    assert_eq!(count_op(&ir.insts, OpCode::CONCAT_N), 0);
    assert!(pool_strings(&ir).contains("a1truenull"), "池应含折值 a1truenull");

    // 字符串加 BigInt：池含 "x10"。
    let ir = emit_ir("var s = \"x\" + 10n;");
    assert_eq!(count_op(&ir.insts, OpCode::ADD), 0);
    assert!(pool_strings(&ir).contains("x10"), "池应含折值 x10");

    // 字符串加非整数字面量（Number 臂走 js_number_to_string）：池含 "a1.5"。
    let ir = emit_ir("var s = \"a\" + 1.5;");
    assert_eq!(count_op(&ir.insts, OpCode::ADD), 0);
    assert!(pool_strings(&ir).contains("a1.5"), "池应含折值 a1.5");

    // 字符串加 -0（is_int_literal 为真走 Int 臂）：池含 "a0"。
    let ir = emit_ir("var s = \"a\" + -0;");
    assert_eq!(count_op(&ir.insts, OpCode::ADD), 0);
    assert!(pool_strings(&ir).contains("a0"), "池应含折值 a0");

    // 孤立 surrogate 字符串段：池键为 FFFD+hex4 marker 形态加 "a"。
    let ir = emit_ir("var s = \"\\ud800\" + \"a\";");
    assert_eq!(count_op(&ir.insts, OpCode::ADD), 0);
    let pool = pool_strings(&ir);
    assert!(pool.contains("\u{FFFD}d800a"), "池键应为 FFFD+hex4 marker 形态加 a: {pool:?}");

    // 超平面字符段：经 encode_key 良配对形态入池。
    let ir = emit_ir("var s = \"\\u{1F600}\" + \"a\";");
    assert_eq!(count_op(&ir.insts, OpCode::ADD), 0);
    assert!(pool_strings(&ir).contains("\u{1F600}a"), "池应含超平面字符良配对形态加 a");
}

/// 面 16：字符串域链不折矩阵——含标识符操作数或全数字链不落字符串域，
/// 既有 CONCAT_N/ADD 路径计数不变、池不含折值键。
#[test]
fn string_chain_fold_miss() {
    // 标识符操作数（两操作数形态）：不折，落回左结合 ADD。
    let ir = emit_ir("var x = 1; var s = x + \"a\";");
    assert_eq!(count_op(&ir.insts, OpCode::ADD), 1, "含标识符的链应落回 ADD");
    assert_eq!(count_op(&ir.insts, OpCode::CONCAT_N), 0);
    assert!(!pool_strings(&ir).contains("xa"), "含标识符的链不应折出字符串键");

    // 全数字链：数值域守卫排除，不折出字符串键，落回 CONCAT_N。
    let ir = emit_ir("var s = 1 + 2 + 3;");
    assert_eq!(count_op(&ir.insts, OpCode::CONCAT_N), 1, "全数字链应落回 CONCAT_N");
    assert!(!pool_strings(&ir).contains("123"), "全数字链不应折出字符串键 123");

    // 字符串夹标识符（三操作数形态）：不折，落回 CONCAT_N。
    let ir = emit_ir("var x = 1; var s = \"a\" + x + \"b\";");
    assert_eq!(count_op(&ir.insts, OpCode::CONCAT_N), 1, "含标识符的链应落回 CONCAT_N");
    assert!(!pool_strings(&ir).contains("axb"), "含标识符的链不应折出字符串键");
}

/// 面 17：模板字面量折叠命中矩阵——全内插表达式为可折叠字面量且全部 cooked
/// 为 Some 时折单字符串常量：TEMPLATE_STR 计数为 0、池含折值键。
#[test]
fn template_fold_hit() {
    let ir = emit_ir("var t = `a${1}b`;");
    assert_eq!(count_op(&ir.insts, OpCode::TEMPLATE_STR), 0, "全字面量模板应折叠，TEMPLATE_STR 计数为 0");
    assert!(pool_strings(&ir).contains("a1b"), "池应含折值 a1b");

    // 内插 BigInt：池含 "x10y"。
    let ir = emit_ir("var t = `x${10n}y`;");
    assert_eq!(count_op(&ir.insts, OpCode::TEMPLATE_STR), 0);
    assert!(pool_strings(&ir).contains("x10y"), "池应含折值 x10y");

    // 无内插表达式的单 quasi 模板：折单串。
    let ir = emit_ir("var t = `hello`;");
    assert_eq!(count_op(&ir.insts, OpCode::TEMPLATE_STR), 0);
    assert!(pool_strings(&ir).contains("hello"), "池应含折值 hello");

    // 孤立 surrogate quasi：池键为 marker 形态。
    let ir = emit_ir("var t = `\\ud800${1}`;");
    assert_eq!(count_op(&ir.insts, OpCode::TEMPLATE_STR), 0);
    let pool = pool_strings(&ir);
    assert!(pool.contains("\u{FFFD}d8001"), "池键应为 FFFD+hex4 marker 形态加 1: {pool:?}");
}

/// 面 18：模板字面量不折矩阵——内插表达式非字面量时落回 TEMPLATE_STR；
/// 带标签模板走 GET_TEMPLATE_OBJECT 加 CALL 的独立路径，不经折叠。
#[test]
fn template_fold_miss() {
    // 表达式非字面量：TEMPLATE_STR 计数 1，池不含折值键。
    let ir = emit_ir("var x = 1; var t = `a${x}b`;");
    assert_eq!(count_op(&ir.insts, OpCode::TEMPLATE_STR), 1, "非字面量内插应落回 TEMPLATE_STR");
    assert!(!pool_strings(&ir).contains("axb"), "不折时池不应含折值键");

    // 带标签模板：走 GET_TEMPLATE_OBJECT 加 CALL，不折。
    let ir = emit_ir("var tag = (s) => s[0]; var t = tag`a${1}`;");
    assert_eq!(count_op(&ir.insts, OpCode::TEMPLATE_STR), 0, "带标签模板不发 TEMPLATE_STR");
    assert_eq!(count_op(&ir.insts, OpCode::GET_TEMPLATE_OBJECT), 1, "带标签模板应发 GET_TEMPLATE_OBJECT");
    assert_eq!(count_op(&ir.insts, OpCode::CALL), 1, "带标签模板应发 CALL");
}

/// 面 19：字符串域折叠发射确定性——折叠路径纯函数无迭代序依赖，链折叠与
/// 模板折叠源串同进程连续编译指纹全等。
#[test]
fn string_fold_emission_stable() {
    assert_emission_stable("var s = \"a\" + 1 + true + null;", false);
    assert_emission_stable("var t = `a${1}b`;", false);
}

/// 按名递归查找嵌套函数（树序）。
fn find_fn_by_name<'a>(ir: &'a IRFunction, name: &str) -> &'a IRFunction {
    find_fn_by_name_opt(ir, name).unwrap_or_else(|| panic!("嵌套函数 {name} 未找到"))
}

fn find_fn_by_name_opt<'a>(ir: &'a IRFunction, name: &str) -> Option<&'a IRFunction> {
    ir.nested.iter().find_map(|f| {
        if f.function_name.as_deref() == Some(name) {
            Some(f)
        } else {
            find_fn_by_name_opt(f, name)
        }
    })
}

/// 面 20：类方法内嵌套函数对私有字段赋值目标，目标对象须入捕获集——
/// 读路径本就扫对象，赋值目标臂同口径；不捕获则运行期回落全局对象，
/// brand 检查必失败。
#[test]
fn private_field_assign_target_captures_object() {
    let src = "class C { #m = 'Test262'; method() { let self = this; \
               function innerFunction() { self.#m = 'Test262'; } innerFunction(); } }";
    let ir = emit_ir(src);
    let inner = find_fn_by_name(&ir, "innerFunction");
    let names: HashSet<&str> = inner.upvalue_captures.iter().map(|c| c.name.as_str()).collect();
    assert!(names.contains("self"), "私有字段赋值目标对象须入捕获集");
    assert!(tree_count(&ir, OpCode::SET_PRIVATE) >= 1, "私有字段写面应存在");
}

/// 面 20 对照：类方法内嵌套函数对私有字段读路径，目标对象已入捕获集（不回归）。
#[test]
fn private_field_read_captures_object() {
    let src = "class C { #m = 'Test262'; method() { let self = this; \
               function innerFunction() { return self.#m; } innerFunction(); } }";
    let ir = emit_ir(src);
    let inner = find_fn_by_name(&ir, "innerFunction");
    let names: HashSet<&str> = inner.upvalue_captures.iter().map(|c| c.name.as_str()).collect();
    assert!(names.contains("self"), "私有字段读路径目标对象须入捕获集");
}

/// 面 21：顶层 vreg 号越过 255 后，类静态块 `this` 仍正确读类构造器 vreg——
/// 构造器寄存器不截断、不与 this 槽（254）特判混淆。
#[test]
fn static_block_this_reads_ctor_vreg_beyond_u8() {
    // 大量顶层 var 把 vreg 号推过 255，再声明含静态块的类。
    let mut src = String::new();
    for i in 0..300 {
        src.push_str(&format!("var v{i} = {i};\n"));
    }
    src.push_str("class C { static { this.x = 1; } }");
    // 修复前此源码 emit 报「class constructor register … exceeds u8 limit」，
    // `emit_ir` 会 panic。
    let ir = emit_ir(&src);
    // 静态块 `this` 应发 LOAD_VAR 读构造器 vreg（Operand::Reg），非 this 槽。
    let this_load = ir
        .insts
        .iter()
        .filter(|i| i.op == OpCode::LOAD_VAR)
        .find(|i| matches!(i.a, Operand::Reg(_)))
        .expect("静态块 this 应发 LOAD_VAR Reg");
    let Operand::Reg(r) = this_load.a else { unreachable!() };
    assert!(r > 255, "静态块 this 的构造器 vreg 号应越过 255：{r}");
    assert!(
        !ir.insts
            .iter()
            .any(|i| i.op == OpCode::LOAD_VAR && matches!(i.a, Operand::This)),
        "静态块 this 不应走 this 槽"
    );
}

/// 面 22：with 入口发 TO_OBJECT 后紧跟替换式 MAKE_CELL_FRESH 物化对象进环境
/// cell——循环体重入换 cell，跨迭代旧闭包经 upvalue 仍指旧 cell（每轮独立环境，
/// 与循环词法头 fresh cell 先例同形）。发射序与 cell 分配索引在此钉死。
#[test]
fn with_entry_materializes_fresh_cell() {
    let ir = emit_ir("with({x: 42}) { x }");
    let to_obj = ir
        .insts
        .iter()
        .position(|i| i.op == OpCode::TO_OBJECT)
        .expect("with 入口应发 TO_OBJECT");
    let make_fresh = ir
        .insts
        .iter()
        .position(|i| i.op == OpCode::MAKE_CELL_FRESH)
        .expect("with 入口应发替换式 MAKE_CELL_FRESH");
    assert!(to_obj < make_fresh, "TO_OBJECT 应先于 MAKE_CELL_FRESH");
    let Operand::Imm(idx) = ir.insts[make_fresh].a else { unreachable!() };
    assert_eq!(idx, 0, "首个 with 环境 cell 应取分配索引 0");
}

/// 面 22：with 体内创建的闭包为 with 环境追加一条合成 upvalue
/// （`@@with_0`，取父帧 cell 源），闭包体自由标识符经动态读先 LOAD_UPVALUE
/// 取 with 对象再 `in` 查属性。
#[test]
fn with_closure_captures_env_upvalue() {
    let ir = emit_ir("with({x: 42}) { f = function() { return x; } }");
    let f = &ir.nested[0];
    let env = f
        .upvalue_captures
        .iter()
        .find(|c| c.name == "@@with_0")
        .expect("with 环境捕获应存在");
    assert_eq!(env.cell_idx, 0, "环境捕获应指父帧 with 对象 cell");
    assert!(env.parent_uv_idx.is_none(), "直子的环境捕获应取父帧自身 cell");
    assert!(
        count_op(&f.insts, OpCode::LOAD_UPVALUE) >= 1,
        "闭包体动态读应先 LOAD_UPVALUE 取 with 对象"
    );
    assert!(count_op(&f.insts, OpCode::IN) >= 1, "闭包体动态读应对 with 对象发 in 查属性");
}

/// 面 22：曾孙闭包透传 with 环境——孙闭包的环境捕获经 parent_uv_idx 从父闭包
/// upvalue 数组取 cell（位置透传），cell 恒为定义帧 with 入口建的那个。
#[test]
fn with_grandchild_passthroughs_env() {
    let ir = emit_ir("with({x: 7}) { function o() { return function() { return x; }; } }");
    let o = find_fn_by_name(&ir, "o");
    let o_env = o
        .upvalue_captures
        .iter()
        .find(|c| c.name == "@@with_0")
        .expect("o 的环境捕获应存在");
    assert_eq!(o_env.cell_idx, 0, "o 的环境捕获应取父帧 with 对象 cell");
    assert!(o_env.parent_uv_idx.is_none(), "o 的环境捕获应取父帧自身 cell");
    let grand = &o.nested[0];
    let g_env = grand
        .upvalue_captures
        .iter()
        .find(|c| c.name == "@@with_0")
        .expect("曾孙的环境捕获应存在");
    assert_eq!(g_env.parent_uv_idx, Some(0), "曾孙环境捕获应透传取 o 的 upvalues[0]");
}

/// 面 22（深度重锚）：with 对象属性不遮蔽闭包形参——继承条目 depth 重锚到子函数
/// 作用域基深（0），子内可解析名（形参）是 with 内部绑定，走静态解析；不重锚
/// 会把形参误动态化读 with 对象属性。
#[test]
fn with_param_shadows_env_not_dynamized() {
    let ir = emit_ir("with({p: 9}) { function f(p) { return p; } }");
    let f = find_fn_by_name(&ir, "f");
    assert_eq!(count_op(&f.insts, OpCode::IN), 0, "形参 p 应走静态解析，不发对 with 对象的 in 查询");
}

/// 面 22（P0-1 回归钉）：function 形参与外层继承名同名——形参声明覆写继承绑定后，
/// 该名不再是「继承外层名」而是本函数局部绑定，须判 with 内部绑定走静态解析
/// （形参环境先于 with 对象解析）。修复前排除臂按名排除把它误动态化，读 with 对象
/// 同名属性（得 9 而非 2）。语料必须带外层同名 var 前态——无外层 var 时继承集为
/// 空、排除臂不触发，正是既有 `with_param_shadows_env_not_dynamized` 静默的原因。
#[test]
fn with_function_param_same_name_as_inherited_not_dynamized() {
    let ir = emit_ir("var p = 1; with({p: 9}) { function f(p) { return p; } }");
    let f = find_fn_by_name(&ir, "f");
    assert_eq!(
        count_op(&f.insts, OpCode::IN),
        0,
        "与继承名同名的形参应走静态解析，不发对 with 对象的 in 查询"
    );
}

/// 面 22（P0-1 回归钉，箭头形参形态）：箭头形参与外层继承名同名，与 function 形参
/// 同缺陷面、同走单点排除臂。箭头无名，按嵌套数组取唯一闭包。
#[test]
fn with_arrow_param_same_name_as_inherited_not_dynamized() {
    let ir = emit_ir("var q = 1; with({q: 9}) { var a = []; a[0] = (q) => q; }");
    let arrow = &ir.nested[0];
    assert_eq!(
        count_op(&arrow.insts, OpCode::IN),
        0,
        "与继承名同名的箭头形参应走静态解析，不发对 with 对象的 in 查询"
    );
}

/// 面 22（深度重锚）：子局部 let 的 TDZ 不被 with 对象遮蔽——继承条目 depth 重锚
/// 到 0 使子内 let 是 with 内部绑定走静态解析，TDZ 由 cell 守卫抛 ReferenceError；
/// 不重锚会把 let 误动态化读 with 对象属性，漏抛 TDZ。
#[test]
fn with_let_tdz_not_dynamized() {
    let ir = emit_ir("with({x: 1}) { function f() { let x; return x; } }");
    let f = find_fn_by_name(&ir, "f");
    assert_eq!(count_op(&f.insts, OpCode::IN), 0, "TDZ let x 应走静态解析，不发对 with 对象的 in 查询");
}

// 面 22（唤醒深度与遮蔽分流的三条编译期单测）：
// 1. 唤醒条目的深度取来源帧作用域层的打开深度，不再置 0；
// 2. 继承层之下本帧自声明的名字走静态解析，发射序列零 IN；
// 3. 本帧自开层之下的继承名出现一次对象现取与一条 IN。

/// 面 22（唤醒深度）：子帧唤醒 with 快照时，唤醒条目的深度取来源帧作用域层的
/// 打开深度，不再置 0。父帧下标浅于该深度的继承名判外部走动态读（发 in 查询）；
/// 深度若置 0 则比较恒真，名字被误判内部走静态读，漏掉 in 查询。
#[test]
fn with_wake_entry_depth_takes_source_open_depth() {
    let ir = emit_ir("var x = 1; with({x: 9}) { function f() { return x; } f(); }");
    let f = find_fn_by_name(&ir, "f");
    assert_eq!(count_op(&f.insts, OpCode::IN), 1, "继承名 x 应判外部走动态读，发一条 in 查询");
    assert!(count_op(&f.insts, OpCode::LOAD_UPVALUE) >= 1, "动态读应先经 upvalue 现取 with 对象");
}

/// 面 22（继承层下自声明）：本帧自声明的名字在继承 with 层之下判 with 内部
/// 绑定，走静态解析；发射序列零对 with 对象的 in 查询。
#[test]
fn with_self_declared_under_inherited_layer_static() {
    let ir = emit_ir("with({x: 9}) { function f() { var x = 1; return x; } }");
    let f = find_fn_by_name(&ir, "f");
    assert_eq!(count_op(&f.insts, OpCode::IN), 0, "自声明名 x 应走静态解析，不发对 with 对象的 in 查询");
}

/// 面 22（自开层下继承名）：本帧自开的 with 层之下的继承名判外部，走动态读——
/// 出现一次对象现取（CELL_GET 从环境 cell 取现值）与一条 in 查询。
#[test]
fn with_inherited_under_self_opened_layer_dynamic() {
    let ir = emit_ir("var x = 1; function f() { with({x: 9}) { return x; } }");
    let f = find_fn_by_name(&ir, "f");
    assert_eq!(count_op(&f.insts, OpCode::CELL_GET), 1, "继承名 x 应走动态读，对象现取一次");
    assert_eq!(count_op(&f.insts, OpCode::IN), 1, "动态读应发一条 in 查询");
}

/// 面 22（TDZ 读）：with 动态读兜底臂对被 unscopables 阻塞的 let 名应抛
/// ReferenceError，而非读 undefined。修复前兜底臂用 lookup_any（无 TDZ 检查），
/// 最终 lookup_or_builtin 的 Err 臂读 undefined 而非抛错。
#[test]
fn with_unscopables_let_tdz_read_throws() {
    let ir = emit_ir("{ var o = { n: 5, [Symbol.unscopables]: { n: true } }; with (o) { n; } let n = 1; }");
    assert!(
        count_op(&ir.insts, OpCode::THROW) >= 1,
        "with 动态读兜底臂应对 TDZ let 名抛 ReferenceError"
    );
}

/// 面 22（TDZ 写）：with 动态写兜底臂对被 unscopables 阻塞的 let 名应抛
/// ReferenceError，而非静默写。修复前兜底臂调 emit_identifier_store，其
/// lookup_or_global 无 TDZ 检查。
#[test]
fn with_unscopables_let_tdz_write_throws() {
    let ir = emit_ir("{ var o = { n: 5, [Symbol.unscopables]: { n: true } }; with (o) { n = 10; } let n = 1; }");
    assert!(
        count_op(&ir.insts, OpCode::THROW) >= 1,
        "with 动态写兜底臂应对 TDZ let 名抛 ReferenceError"
    );
}

// ── 直接 eval 环境对象：继承顶层词法名经 cell 来源进环境对象 ──
// 作用域 0 的继承词法名（宿主脚本顶层 let/const/class）：脚本帧 eval 预扫描为
// 它们建 cell（捕获集并入 own_at_nested），函数帧注入点取到父帧 cell 来源后注入
// upvalue 捕获，名字保留在环境对象走快照与 STORE_UPVALUE 写回（cell 是真源，
// 镜像写与 cell 读不分叉）。无 cell 来源的镜像名仍排除（回退镜像路径）。
#[test]
fn direct_eval_env_excludes_inherited_top_level_lexical() {
    let ir = emit_ir("let zz_excl_lex=9; (function(){ let local_excl_lex=1; eval(\"local_excl_lex\"); })();");
    let f = &ir.nested[0];
    // 帧入口预置的 overlay 空对象 NEW_OBJECT（0 键）在指令流最前，环境对象是
    // 第一个带键的 NEW_OBJECT。
    let new_obj = f
        .insts
        .iter()
        .find(|i| i.op == OpCode::NEW_OBJECT && !i.ext.is_empty())
        .expect("env object NEW_OBJECT");
    let keys: HashSet<String> = new_obj
        .ext
        .iter()
        .map(|&k| match &f.constants[k as usize] {
            Constant::String(s) => s.clone(),
            other => panic!("env key is not a string: {other:?}"),
        })
        .collect();
    assert!(
        keys.contains("zz_excl_lex"),
        "cell 来源的继承顶层词法名应经 upvalue 注入进环境对象，got: {keys:?}"
    );
    assert!(keys.contains("local_excl_lex"), "函数自身词法绑定照常进环境对象，got: {keys:?}");
}

/// 链内形态按环境种类拆分：函数环境条目进环境对象，块环境条目进块对象。
#[test]
fn direct_eval_env_splits_frame_and_block_by_env_kind() {
    let ir = emit_ir("function f(){ var fv=1; with({q:1}){ let bl=2; eval(\"\"); } }");
    let f = &ir.nested[0];
    let key_sets: Vec<HashSet<String>> = f
        .insts
        .iter()
        .filter(|i| i.op == OpCode::NEW_OBJECT && !i.ext.is_empty())
        .map(|i| {
            i.ext
                .iter()
                .map(|&k| match &f.constants[k as usize] {
                    Constant::String(s) => s.clone(),
                    other => panic!("env key is not a string: {other:?}"),
                })
                .collect()
        })
        .collect();
    assert!(
        key_sets.iter().any(|keys| keys.contains("fv")),
        "帧环境对象应含函数 var，got: {key_sets:?}"
    );
    assert!(
        key_sets.iter().any(|keys| keys.contains("bl")),
        "块环境对象应含块级 let，got: {key_sets:?}"
    );
    assert!(key_sets.iter().any(|keys| keys.contains("q")), "with 对象应在指令流中，got: {key_sets:?}");
}

/// eval 脚本帧的根环境自声明进调用方环境对象，与宿主脚本根排除相对。
#[test]
fn direct_eval_env_keeps_eval_script_frame_lexical() {
    let alloc = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&alloc, "let a_eval_script=1; eval(\"a_eval_script\");").unwrap();
    let ir = Emitter::new().emit_program(&program, false, true, false).unwrap();
    let env = ir
        .insts
        .iter()
        .find(|i| i.op == OpCode::NEW_OBJECT && !i.ext.is_empty())
        .expect("eval 脚本帧环境对象 NEW_OBJECT");
    let keys: HashSet<String> = env
        .ext
        .iter()
        .map(|&k| match &ir.constants[k as usize] {
            Constant::String(s) => s.clone(),
            other => panic!("env key is not a string: {other:?}"),
        })
        .collect();
    assert!(keys.contains("a_eval_script"), "eval 脚本帧根环境词法应进环境对象，got: {keys:?}");
}

// ── 预声明占位未初始化标记位 ──
// STORE_GLOBAL_LEX ext 字第 16 位：预声明占位写带此位（运行期登记未初始化），
// 声明点与赋值的普通镜像写不带（运行期移除登记，绑定就此初始化）。
#[test]
fn predeclare_placeholder_carries_uninit_marker_bit() {
    let ir = emit_ir("let zz_marker_bit=9;");
    let stores: Vec<&Inst> = ir.insts.iter().filter(|i| i.op == OpCode::STORE_GLOBAL_LEX).collect();
    assert!(!stores.is_empty(), "顶层词法声明应有镜像写");
    let bit = 1u32 << 16;
    assert!(stores[0].ext[0] & bit != 0, "首条镜像写是预声明占位，应带未初始化标记位");
    assert!(stores.iter().skip(1).all(|i| i.ext[0] & bit == 0), "声明点与赋值的镜像写不带标记位");
}

#[test]
fn bare_let_declaration_point_writes_mirror() {
    // 无初始化器声明也在声明点完成镜像初始化：占位（带位）+ 声明点普通写（不带位）。
    let ir = emit_ir("let zz_bare_bit;");
    let stores: Vec<&Inst> = ir.insts.iter().filter(|i| i.op == OpCode::STORE_GLOBAL_LEX).collect();
    assert_eq!(stores.len(), 2, "占位与声明点镜像写各一条，got: {}", stores.len());
    let bit = 1u32 << 16;
    assert!(stores[0].ext[0] & bit != 0, "预声明占位写应带未初始化标记位");
    assert_eq!(stores[1].ext[0] & bit, 0, "声明点普通镜像写不带标记位");
}

// ── 1028.1.1：形参默认值直接 eval 的 var 注入函数 var 环境 ──

/// 形参默认值内直接 eval 声明 var：注入名预注册为函数 var 绑定，入口建 cell，
/// eval 调用后发 CELL_SET 写回，嵌套闭包经 upvalue 读声明值。
#[test]
fn param_eval_injected_builds_cell_and_writeback() {
    let src = "function f(_ = eval(\"var zz_inj = 1;\"), __) { return function g() { return zz_inj; }; }";
    let ir = emit_ir(src);
    let f = &ir.nested[0];
    assert!(count_op(&f.insts, OpCode::MAKE_CELL) >= 1, "注入名应在函数入口建 cell");
    assert!(count_op(&f.insts, OpCode::CELL_SET) >= 1, "eval 写回应发 CELL_SET 把声明值同步进 cell");
    let g = &f.nested[0];
    assert!(g.upvalue_captures.iter().any(|c| c.name == "zz_inj"), "嵌套闭包应经 upvalue 捕获注入名");
}

/// 注入名与形参同名：实例化期抛 SyntaxError（THROW），先于函数体与默认值求值。
#[test]
fn param_eval_injected_collision_throws_syntax_error() {
    let src = "function f(x = eval(\"var x = 1;\")) { return x; }";
    let ir = emit_ir(src);
    let f = &ir.nested[0];
    assert!(count_op(&f.insts, OpCode::THROW) >= 1, "注入名撞形参名应发 THROW 抛 SyntaxError");
}

/// 箭头函数注入名预注册占形参前寄存器：param_base 指向实际首参槽（VM 实参拷贝
/// 按 base+i 初始化形参），否则次形参默认值读垃圾值被跳过。结构 + 发射序锁定。
#[test]
fn arrow_param_eval_injected_param_base_covers_first_param() {
    let src = "(( _ = function() { return 1; }, \
                __ = (eval(\"var zz_arr = 2;\"), function() { return zz_arr; }) ) => {})();";
    let ir = emit_ir(src);
    let arrow = &ir.nested[0];
    assert!(arrow.is_arrow, "首层嵌套应为箭头函数");
    assert_eq!(arrow.param_layout.count, 2, "箭头函数两个固定形参");
    assert!(
        count_op(&arrow.insts, OpCode::CELL_SET) >= 1,
        "次形参默认值 eval 写回应发 CELL_SET（param_base 正确才会执行）"
    );
    let probe = arrow
        .nested
        .iter()
        .find(|n| n.upvalue_captures.iter().any(|c| c.name == "zz_arr"))
        .expect("次形参默认值内的探针闭包应捕获注入名");
    assert!(!probe.upvalue_captures.is_empty());
    assert_emission_stable(src, false);
}

/// B1 成员解构目标：静态键发 IC_SET_PROP，计算键发 SET_PROP_DYNAMIC，
/// 解构赋值目标兜底错误清零。
#[test]
fn destructure_static_and_computed_member_targets() {
    let src = "var o = {}; var k = 'x'; ({a: o.b} = {a: 1}); ([o[k]] = [7]);";
    let ir = emit_ir(src);
    assert!(tree_count(&ir, OpCode::IC_SET_PROP) >= 1, "静态成员解构目标应发 IC_SET_PROP");
    assert!(tree_count(&ir, OpCode::SET_PROP_DYNAMIC) >= 1, "计算成员解构目标应发 SET_PROP_DYNAMIC");
    assert_emission_stable(src, false);
}

/// B1 私有成员解构目标：SET_PRIVATE 提交，brand 编码随 dispatch。
#[test]
fn destructure_private_member_target() {
    let src = "class C { #p = 1; m() { ({x: this.#p} = {x: 2}); } }";
    let ir = emit_ir(src);
    assert!(tree_count(&ir, OpCode::SET_PRIVATE) >= 1, "私有成员解构目标应发 SET_PRIVATE");
    assert_emission_stable(src, false);
}

/// B1 super 成员解构目标：this 先装载（LOAD_VAR This），提交发 SUPER_PUT_PROP。
#[test]
fn destructure_super_member_target() {
    let src = "class B {} class D extends B { n() { ([super.a] = [3]); } }";
    let ir = emit_ir(src);
    let n = ir
        .nested
        .iter()
        .find(|f| f.function_name.as_deref() == Some("n"))
        .expect("方法 n 应存在");
    assert!(count_op(&n.insts, OpCode::SUPER_PUT_PROP) >= 1, "super 成员解构目标应发 SUPER_PUT_PROP");
    assert!(count_op(&n.insts, OpCode::LOAD_VAR) >= 1, "super 目标应先装载 this");
    assert_emission_stable(src, false);
}

/// B2 for-of 成员左值：静态键发 IC_SET_PROP，计算键发 SET_PROP_DYNAMIC，
/// 私有目标发 SET_PRIVATE，for-of 左值兜底错误清零。
#[test]
fn for_of_member_lvalue_targets() {
    let src = "var o = {}; var k = 'a'; for (o.a of [1]) ; for (o[k] of [2]) ;";
    let ir = emit_ir(src);
    assert!(count_op(&ir.insts, OpCode::IC_SET_PROP) >= 1, "for-of 静态成员左值应发 IC_SET_PROP");
    assert!(
        count_op(&ir.insts, OpCode::SET_PROP_DYNAMIC) >= 1,
        "for-of 计算成员左值应发 SET_PROP_DYNAMIC"
    );
    assert_emission_stable(src, false);

    let src = "class C { #p = 1; m() { for (this.#p of [2]) ; } }";
    let ir = emit_ir(src);
    assert!(tree_count(&ir, OpCode::SET_PRIVATE) >= 1, "for-of 私有成员左值应发 SET_PRIVATE");
    assert_emission_stable(src, false);
}

/// B2 for-in 成员左值：静态键发 IC_SET_PROP，计算键发 SET_PROP_DYNAMIC，
/// 私有目标发 SET_PRIVATE，for-in 左值兜底错误清零。
#[test]
fn for_in_member_lvalue_targets() {
    let src = "var o = {}; var k = 'a'; for (o.a in {b: 1}) ; for (o[k] in {c: 2}) ;";
    let ir = emit_ir(src);
    assert!(count_op(&ir.insts, OpCode::IC_SET_PROP) >= 1, "for-in 静态成员左值应发 IC_SET_PROP");
    assert!(
        count_op(&ir.insts, OpCode::SET_PROP_DYNAMIC) >= 1,
        "for-in 计算成员左值应发 SET_PROP_DYNAMIC"
    );
    assert_emission_stable(src, false);

    let src = "class C { #p = 1; m() { for (this.#p in {a: 1}) ; } }";
    let ir = emit_ir(src);
    assert!(tree_count(&ir, OpCode::SET_PRIVATE) >= 1, "for-in 私有成员左值应发 SET_PRIVATE");
    assert_emission_stable(src, false);
}

/// B2 for-in 解构左值：对象与数组 pattern 头经统一赋值路径编译通过。
#[test]
fn for_in_destructure_lvalue_targets() {
    let src = "var a, b; for ({a, b} in [{a: 1, b: 2}]) ; for ([a] in ['x']) ;";
    let ir = emit_ir(src);
    assert!(count_op(&ir.insts, OpCode::FOR_IN_NEXT) >= 2, "两个解构头各发一次循环");
    assert_emission_stable(src, false);
}

/// B2 for-of 标识符左值继承统一写链：函数作用域 var 头走 STORE_VAR，
/// 写指令位于 FOR_OF_NEXT 之后（本迭代产生值后才写）。
#[test]
fn for_of_identifier_lvalue_write_after_next() {
    let src = "function f() { var x; for (x of [1, 2]) ; }";
    let ir = emit_ir(src);
    let f = ir
        .nested
        .iter()
        .find(|n| n.function_name.as_deref() == Some("f"))
        .expect("函数 f 应存在");
    let next_pos = f
        .insts
        .iter()
        .position(|i| i.op == OpCode::FOR_OF_NEXT)
        .expect("FOR_OF_NEXT 应存在");
    let store_pos = f
        .insts
        .iter()
        .enumerate()
        .filter(|(_, i)| i.op == OpCode::STORE_VAR)
        .map(|(p, _)| p)
        .find(|&p| p > next_pos);
    assert!(store_pos.is_some(), "for-of 标识符左值写应在 FOR_OF_NEXT 之后");
    assert_emission_stable(src, false);
}

/// B2 for-in 标识符左值继承统一写链：写指令位于 FOR_IN_NEXT 之后，
/// 重复全局槽写清理后不再多发写指令。
#[test]
fn for_in_identifier_lvalue_write_after_next() {
    let src = "var o = {a: 1}; function f() { var x; for (x in o) ; }";
    let ir = emit_ir(src);
    let f = ir
        .nested
        .iter()
        .find(|n| n.function_name.as_deref() == Some("f"))
        .expect("函数 f 应存在");
    let next_pos = f
        .insts
        .iter()
        .position(|i| i.op == OpCode::FOR_IN_NEXT)
        .expect("FOR_IN_NEXT 应存在");
    let store_pos = f
        .insts
        .iter()
        .enumerate()
        .filter(|(_, i)| i.op == OpCode::STORE_VAR)
        .map(|(p, _)| p)
        .find(|&p| p > next_pos);
    assert!(store_pos.is_some(), "for-in 标识符左值写应在 FOR_IN_NEXT 之后");
    assert_emission_stable(src, false);
}

/// B2 成员左值每迭代重求值：键常量装载与提交写均位于 FOR_OF_NEXT 之后
/// （循环体内每迭代一次，符合 PutValue）。
#[test]
fn for_of_member_lvalue_reevaluated_each_iteration() {
    let src = "var o = {}; for (o.a of [1, 2]) ;";
    let ir = emit_ir(src);
    let next_pos = ir
        .insts
        .iter()
        .position(|i| i.op == OpCode::FOR_OF_NEXT)
        .expect("FOR_OF_NEXT 应存在");
    let key_load = ir
        .insts
        .iter()
        .position(|i| {
            i.op == OpCode::LOAD_CONST
                && matches!(&i.a, Operand::Const(c) if matches!(ir.constants[*c as usize], Constant::String(ref s) if s == "a"))
        })
        .expect("键常量 'a' 的 LOAD_CONST 应存在");
    let store_pos = ir
        .insts
        .iter()
        .position(|i| i.op == OpCode::IC_SET_PROP)
        .expect("IC_SET_PROP 应存在");
    assert!(key_load > next_pos, "成员键装载应在 FOR_OF_NEXT 之后（每迭代重求值）");
    assert!(store_pos > next_pos, "成员提交写应在 FOR_OF_NEXT 之后（每迭代一次）");
    assert_emission_stable(src, false);
}

/// B2 for-of/for-in 标识符左值统一守卫链：const 撞名由编译期 const 守卫拦截。
#[test]
fn for_lvalue_identifier_const_guard() {
    let src = "const x = 1; for (x of [1]) ; for (x in {a: 1}) ;";
    let ir = emit_ir(src);
    assert!(
        pool_strings(&ir).contains("Assignment to constant variable."),
        "const 撞名左值应由 const 守卫拦截"
    );
    assert_emission_stable(src, false);
}

/// B4 NaN 簇：顶层 var 后缀自增在嵌套闭包内用显式 ADD 算新值（非 INC_POST 双写 a 槽），
/// 旧值读与 tier 写同名同槽；存活语义只记 rd def 的 INC_POST 在寄存器紧张时会错色，
/// 旧值读成未初始化槽得 undefined，自增得 NaN。
#[test]
fn nested_closure_postfix_increment_explicit_add() {
    let src = "var count = 0; function f() { count++; }";
    let ir = emit_ir(src);
    let f = find_fn_by_name(&ir, "f");
    assert_eq!(count_op(&f.insts, OpCode::INC_POST), 0, "后缀自增不应再发 INC_POST");
    assert!(count_op(&f.insts, OpCode::ADD) >= 1, "后缀自增应用显式 ADD 算新值");
    assert!(count_op(&f.insts, OpCode::DEFINE_GLOBAL_PROP_C) >= 1, "tier 新值应落全局对象属性");
    assert_emission_stable(src, false);
}

/// B4 putvalue lref：with 动态写的引用解析（WITH_HAS）先于 RHS 求值发射，
/// RHS 副作用（delete）不改写已解析的引用基。
#[test]
fn with_write_lref_before_rhs() {
    let src = "with({x: 1}) { x = (side(), 2); }";
    let ir = emit_ir(src);
    let with_has = ir.insts.iter().position(|i| i.op == OpCode::WITH_HAS).expect("WITH_HAS 应存在");
    let call = ir
        .insts
        .iter()
        .position(|i| i.op == OpCode::CALL || i.op == OpCode::CALL_NATIVE)
        .expect("RHS side() 调用应存在");
    assert!(with_has < call, "with 引用解析应先于 RHS 求值");
    assert_emission_stable(src, false);
}

/// B4 with delete：with 写保留初始 obj_reg（WITH_HAS 命中对象），RHS delete 后写仍落
/// 该对象（PUT_PROP_DYNAMIC），不回落静态作用域。
#[test]
fn with_write_keeps_initial_obj_reg_after_delete() {
    let src = "var scope = {x: 1}; with (scope) { x = (delete scope.x, 2); }";
    let ir = emit_ir(src);
    let put = ir
        .insts
        .iter()
        .position(|i| i.op == OpCode::SET_PROP_DYNAMIC)
        .expect("with 命中写应发 SET_PROP_DYNAMIC");
    let delete = ir
        .insts
        .iter()
        .position(|i| i.op == OpCode::DELETE_PROP_STATIC || i.op == OpCode::DELETE_PROP_DYNAMIC)
        .expect("RHS delete 应存在");
    assert!(delete < put, "RHS delete 应先于 with 命中写");
    assert_emission_stable(src, false);
}

/// B4 with 自增 putvalue：getter 读旧值可能删属性，自增在 GET_PROP_DYNAMIC 之后
/// 复查 HasProperty（IN），复查为假时 strict 走抛错路径，与 PutValue 的 HasProperty
/// 门同形（operator-x-postfix-increment-calls-putvalue-lhs-newvalue 簇）。
#[test]
fn with_update_rechecks_property_after_getter() {
    let src = "with({get x(){delete this.x; return 2;}}) { x++; }";
    let ir = emit_ir(src);
    let get = ir
        .insts
        .iter()
        .position(|i| i.op == OpCode::GET_PROP_DYNAMIC)
        .expect("with 自增应发 GET_PROP_DYNAMIC 读旧值");
    let recheck_abs = ir
        .insts
        .iter()
        .enumerate()
        .skip(get + 1)
        .find(|(_, i)| i.op == OpCode::IN)
        .map(|(idx, _)| idx)
        .expect("getter 读后应复查 HasProperty");
    assert!(recheck_abs > get, "复查应在 GET_PROP_DYNAMIC 之后");
    assert_emission_stable(src, false);
}
