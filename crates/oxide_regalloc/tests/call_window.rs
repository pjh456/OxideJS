//! 调用点存活上界编码：pub 入口 encode_call_window 的 ext 高 8 位编码与跳过行为集成测试。

use oxide_bytecode::opcode::OpCode;
use oxide_cfg::build_cfg;
use oxide_ir::inst::Inst;
use oxide_ir::operand::Operand;
use oxide_ir::IRFunction;
use oxide_liveness::LiveInfo;
use oxide_regalloc::encode_call_window;

#[test]
fn call_window_packs_upper_bound_from_live_after() {
    // 0: CALL（r1=callee, r2=this, r3=首参, 1 参）  def {0} use {1,2,3}
    // 1: ADD r5 = r4 + r4    r4 跨调用存活
    // 2: RETURN r5
    let mut f = IRFunction::new();
    f.insts.push(Inst::call(Operand::Reg(1), Operand::Reg(2), Operand::Reg(3), 1));
    f.insts
        .push(Inst::new(OpCode::ADD, Operand::Reg(5), Operand::Reg(4), Operand::Reg(4)));
    f.insts
        .push(Inst::new(OpCode::RETURN, Operand::Reg(5), Operand::None, Operand::None));
    let cfg = build_cfg(&f);
    let live = oxide_liveness::liveness(&f, &cfg);
    encode_call_window(&mut f, &live);
    // 存活集 {4} → 上界 5，ext = 1 | (5 << 8)
    assert_eq!(f.insts[0].ext[0], 1 | (5 << 8));
}

#[test]
fn call_window_covers_native_arg_extent() {
    // 0: CALL_NATIVE（r1=callee, r2=this, r4 首参, 2 参 → 实参跨 [252, 254)）
    // 1: ADD r5 = r4 + r4    r4 跨调用存活
    // 2: RETURN r5
    // 存活上界 {4} → 5；原生实参跨 252+2=254 并入 → 上界 254，覆盖参数窗口带。
    let mut f = IRFunction::new();
    f.insts
        .push(Inst::call_native(Operand::Reg(1), Operand::Reg(2), Operand::Reg(252), 2));
    f.insts
        .push(Inst::new(OpCode::ADD, Operand::Reg(5), Operand::Reg(4), Operand::Reg(4)));
    f.insts
        .push(Inst::new(OpCode::RETURN, Operand::Reg(5), Operand::None, Operand::None));
    let cfg = build_cfg(&f);
    let live = oxide_liveness::liveness(&f, &cfg);
    encode_call_window(&mut f, &live);
    assert_eq!(f.insts[0].ext[0], 2 | (254 << 8));
}

#[test]
fn spread_call_window_encodes_upper_in_header_bits_16_23() {
    // 0: NEW_EXPRESSION_SPREAD（r1=结果, r2=ctor, 1 静态实参 + 1 spread 源）
    // 1: ADD r5 = r4 + r4    r4 跨调用存活
    // 2: RETURN r5
    // spread 头低 16 位是 nstatic|nspread，存活上界写入位 16..23：ext = 0x101 | (5 << 16)。
    let mut f = IRFunction::new();
    f.insts
        .push(Inst::new_expression_spread(Operand::Reg(1), Operand::Reg(2), &[1, 0x8000_0000 | 3]));
    f.insts
        .push(Inst::new(OpCode::ADD, Operand::Reg(5), Operand::Reg(4), Operand::Reg(4)));
    f.insts
        .push(Inst::new(OpCode::RETURN, Operand::Reg(5), Operand::None, Operand::None));
    let cfg = build_cfg(&f);
    let live = oxide_liveness::liveness(&f, &cfg);
    encode_call_window(&mut f, &live);
    assert_eq!(f.insts[0].ext[0], 0x0101 | (5 << 16));
    assert_eq!(f.insts[0].ext[0] & 0xFF, 1, "nstatic 低 8 位不动");
    assert_eq!((f.insts[0].ext[0] >> 8) & 0xFF, 1, "nspread 字节不动");
}

#[test]
fn call_window_zero_when_nothing_survives() {
    // 0: CALL（结果未用）  1: LOAD_CONST r6  2: RETURN r6
    let mut f = IRFunction::new();
    f.insts.push(Inst::call(Operand::Reg(1), Operand::Reg(2), Operand::Reg(3), 1));
    f.insts.push(Inst::load_const(Operand::Reg(6), 0));
    f.insts
        .push(Inst::new(OpCode::RETURN, Operand::Reg(6), Operand::None, Operand::None));
    let cfg = build_cfg(&f);
    let live = oxide_liveness::liveness(&f, &cfg);
    encode_call_window(&mut f, &live);
    // 无跨调用存活 → 保持全量（ext 高 8 位 = 0）
    assert_eq!(f.insts[0].ext[0], 1);
}

#[test]
fn call_window_excludes_this_and_new_target() {
    // 0: LOAD_CONST r6  1: CALL  2: LOAD_VAR r8, This（254 跨调用存活）
    // 3: ADD r7=r6+r8  4: RETURN r7
    let mut f = IRFunction::new();
    f.insts.push(Inst::load_const(Operand::Reg(6), 0));
    f.insts.push(Inst::call(Operand::Reg(1), Operand::Reg(2), Operand::Reg(3), 1));
    f.insts
        .push(Inst::new(OpCode::LOAD_VAR, Operand::Reg(8), Operand::This, Operand::None));
    f.insts
        .push(Inst::new(OpCode::ADD, Operand::Reg(7), Operand::Reg(6), Operand::Reg(8)));
    f.insts
        .push(Inst::new(OpCode::RETURN, Operand::Reg(7), Operand::None, Operand::None));
    let cfg = build_cfg(&f);
    let live = oxide_liveness::liveness(&f, &cfg);
    encode_call_window(&mut f, &live);
    // 存活 {6, 254} → 上界 7（254 由帧单独保存，不放大窗口）
    assert_eq!(f.insts[1].ext[0], 1 | (7 << 8));
}

#[test]
fn call_window_skips_generator_body() {
    let mut f = IRFunction::new();
    f.is_generator = true;
    f.insts.push(Inst::call(Operand::Reg(1), Operand::Reg(2), Operand::Reg(3), 1));
    f.insts
        .push(Inst::new(OpCode::ADD, Operand::Reg(5), Operand::Reg(4), Operand::Reg(4)));
    f.insts
        .push(Inst::new(OpCode::RETURN, Operand::Reg(5), Operand::None, Operand::None));
    let cfg = build_cfg(&f);
    let live = oxide_liveness::liveness(&f, &cfg);
    encode_call_window(&mut f, &live);
    // 生成器体不编码 → ext 保持纯 nargs
    assert_eq!(f.insts[0].ext[0], 1);
}

#[test]
fn call_window_stale_live_reruns() {
    // 空 LiveInfo（维度不符）→ 内部重跑，仍正确编码。
    let mut f = IRFunction::new();
    f.insts.push(Inst::call(Operand::Reg(1), Operand::Reg(2), Operand::Reg(3), 1));
    f.insts
        .push(Inst::new(OpCode::ADD, Operand::Reg(5), Operand::Reg(4), Operand::Reg(4)));
    f.insts
        .push(Inst::new(OpCode::RETURN, Operand::Reg(5), Operand::None, Operand::None));
    encode_call_window(&mut f, &LiveInfo::new());
    assert_eq!(f.insts[0].ext[0], 1 | (5 << 8));
}

#[test]
fn call_window_skips_function_with_try() {
    // 含 TRY_BEGIN 的函数整体跳过编码（全量窗口）：保守回退，避免截断边界风险。
    let mut f = IRFunction::new();
    f.insts.push(Inst::try_begin(0)); // 0: TRY_BEGIN → L0
    f.insts.push(Inst::call(Operand::Reg(1), Operand::Reg(2), Operand::Reg(3), 1));
    f.insts
        .push(Inst::new(OpCode::ADD, Operand::Reg(5), Operand::Reg(4), Operand::Reg(4)));
    f.insts
        .push(Inst::new(OpCode::RETURN, Operand::Reg(5), Operand::None, Operand::None));
    f.label_pos = vec![Some(2)];
    f.label_count = 1;
    let cfg = build_cfg(&f);
    let live = oxide_liveness::liveness(&f, &cfg);
    encode_call_window(&mut f, &live);
    // 存活集 {4} 本可编码上界 5，但含 try 保持全量（ext 高 8 位 = 0）
    assert_eq!(f.insts[1].ext[0], 1);
}
