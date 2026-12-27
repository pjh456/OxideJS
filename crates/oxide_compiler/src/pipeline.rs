//! 编译管线编排：PassManager 持有被编排 IR，CFG/活集分析带版本号缓存。
//!
//! `build_cfg` 与 `liveness` 都是 IRFunction 的纯函数（只读）。缓存用版本号
//! 记录指令改写次数：任何改写指令的 pass 结束后版本号 +1，旧版本缓存整体
//! 作废；零改写 pass（保守 DCE 零删除、精确 DCE 零删除）不动版本号，缓存
//! 原样复用。
//!
//! 版本号吸收旧管线的三条显式复用分支：
//! - 保守 DCE 零删除返回 Pass A CFG：种子进缓存，liveness 直接复用（免重建）；
//! - 精确 DCE 零删除 `live_reusable`：版本号不动，命中第一轮活集（免重建）；
//! - RegAlloc 改写后第三轮 CFG/活集：版本号 +1 后由 `live` 自然重建。

use oxide_cfg::Cfg;
use oxide_ir::IRFunction;
use oxide_liveness::LiveInfo;

/// 分析缓存：CFG 与活集按版本号存取，版本一致才命中。
struct AnalysisCache {
    version: u64,
    cfg: Option<(u64, Cfg)>,
    live: Option<(u64, LiveInfo)>,
    /// 重建计数（测试观测缓存命中与失效）。
    cfg_builds: u32,
    live_builds: u32,
}

impl AnalysisCache {
    fn stale(version: u64) -> Self {
        Self {
            version,
            cfg: None,
            live: None,
            cfg_builds: 0,
            live_builds: 0,
        }
    }

    /// 指令改写：版本号 +1，旧版本缓存整体作废。
    fn bump(&mut self) {
        self.version += 1;
        self.cfg = None;
        self.live = None;
    }

    /// 当前 IR 的 CFG：版本变化时重建并写回缓存。
    fn ensure_cfg(&mut self, ir: &IRFunction) -> &Cfg {
        if self.cfg.as_ref().is_none_or(|(v, _)| *v != self.version) {
            self.cfg = Some((self.version, oxide_cfg::build_cfg(ir)));
            self.cfg_builds += 1;
        }
        &self.cfg.as_ref().unwrap().1
    }

    /// 当前 IR 的 liveness：版本变化时重建（消费同版本 CFG），版本一致命中缓存。
    fn live(&mut self, ir: &IRFunction) -> &LiveInfo {
        if self.live.as_ref().is_none_or(|(v, _)| *v != self.version) {
            let cfg = self.ensure_cfg(ir);
            let live = oxide_liveness::liveness(ir, cfg);
            self.live = Some((self.version, live));
            self.live_builds += 1;
        }
        &self.live.as_ref().unwrap().1
    }
}

/// Pass 编排与分析缓存：持有被编排 IR；缓存版本号即指令改写次数。
pub struct PassManager {
    ir: IRFunction,
    cache: AnalysisCache,
}

impl PassManager {
    /// 构造：版本号 0，缓存空。
    pub fn new(ir: IRFunction) -> Self {
        Self {
            ir,
            cache: AnalysisCache::stale(0),
        }
    }

    /// 被编排 IR（只读）。
    pub fn ir(&self) -> &IRFunction {
        &self.ir
    }

    /// 取出 IR 移交 lower。
    pub fn into_ir(self) -> IRFunction {
        self.ir
    }

    /// 当前 IR 的 liveness：版本变化时重建，版本一致命中缓存。
    pub fn live(&mut self) -> &LiveInfo {
        self.cache.live(&self.ir)
    }

    /// 重建计数：`(cfg 构建次数, liveness 构建次数)`。
    #[cfg(test)]
    pub fn build_counts(&self) -> (u32, u32) {
        (self.cache.cfg_builds, self.cache.live_builds)
    }

    /// 常量折叠：单向前扫常量传播加就地改写，不删指令、不重映射 label，
    /// 改写后分析缓存作废。
    pub fn fold(&mut self) {
        oxide_fold::fold(&mut self.ir);
        self.cache.bump();
    }

    /// 保守 DCE（顶层函数，不递归 nested）。零删除时 IR 未变，把 Pass A 的
    /// CFG 种子进缓存供 liveness 复用；有删除时 inst 已 compact，缓存作废。
    pub fn dce(&mut self) {
        match oxide_dce::dce(&mut self.ir) {
            // 零删除：IR 未变，种子 CFG 供 liveness 复用，已有活集仍有效。
            Some(cfg) => self.cache.cfg = Some((self.cache.version, cfg)),
            None => self.cache.bump(),
        }
    }

    /// 精确 DCE：消费当前 liveness。零删除（`live_reusable`）IR 未变，缓存
    /// 原样复用；有删除时 inst 下标位移，缓存作废。
    pub fn dce_precise(&mut self) {
        let live = self.cache.live(&self.ir);
        let outcome = oxide_dce::dce_precise(&mut self.ir, live);
        if !outcome.live_reusable {
            self.cache.bump();
        }
    }

    /// 寄存器分配：消费当前 liveness（维度守卫在 alloc 内部）。无可行染色时
    /// RangeError 原样上抛；成功改写指令（vreg→物理号并插入 spill），缓存作废。
    pub fn alloc(&mut self) -> Result<(), oxide_diag::CompileError> {
        let live = self.cache.live(&self.ir);
        oxide_regalloc::alloc(&mut self.ir, live)?;
        self.cache.bump();
        Ok(())
    }

    /// 调用窗口编码：消费 alloc 后重建的物理级 liveness。改写调用指令
    /// ext 的存活上界，缓存作废。
    pub fn encode_call_window(&mut self) {
        let live = self.cache.live(&self.ir);
        oxide_regalloc::encode_call_window(&mut self.ir, live);
        self.cache.bump();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_bytecode::opcode::OpCode;
    use oxide_ir::inst::Inst;
    use oxide_ir::operand::Operand;

    /// 直线函数：常量装载 + 返回，各 pass 零删除。
    fn linear_fn() -> IRFunction {
        let mut f = IRFunction::new();
        f.insts
            .push(Inst::new(OpCode::LOAD_CONST, Operand::Reg(0), Operand::Const(0), Operand::None));
        f.insts
            .push(Inst::new(OpCode::RETURN, Operand::Reg(0), Operand::None, Operand::None));
        f
    }

    /// RETURN 后接不可达块（label 目标成块头）：保守 DCE 有删除，缓存作废。
    fn dead_tail_fn() -> IRFunction {
        let mut f = IRFunction::new();
        f.insts
            .push(Inst::new(OpCode::LOAD_CONST, Operand::Reg(0), Operand::Const(0), Operand::None));
        f.insts
            .push(Inst::new(OpCode::RETURN, Operand::Reg(0), Operand::None, Operand::None));
        f.insts
            .push(Inst::new(OpCode::LOAD_CONST, Operand::Reg(1), Operand::Const(1), Operand::None));
        f.insts
            .push(Inst::new(OpCode::RETURN, Operand::Reg(1), Operand::None, Operand::None));
        f.insts.push(Inst::jmp(0));
        f.label_pos = vec![Some(2)];
        f.label_count = 1;
        f
    }

    #[test]
    fn live_cached_within_same_version() {
        let mut pm = PassManager::new(linear_fn());
        let _ = pm.live();
        let _ = pm.live();
        assert_eq!(pm.build_counts(), (1, 1), "同版本二次查询不重建");
    }

    #[test]
    fn zero_deletion_chain_reuses_first_round_live() {
        let mut pm = PassManager::new(linear_fn());
        let _ = pm.live();
        // 零删除链：DCE 种子 CFG（免重建），精确 DCE live_reusable（免重建）。
        pm.dce();
        pm.dce_precise();
        let _ = pm.live();
        assert_eq!(pm.build_counts(), (1, 1), "零删除链全程只建一轮分析");
    }

    #[test]
    fn dce_deletion_invalidates_cache() {
        let mut pm = PassManager::new(dead_tail_fn());
        let _ = pm.live();
        pm.dce(); // 有删除：缓存作废
        assert_eq!(pm.ir().insts.len(), 2, "不可达块已删除");
        pm.dce_precise(); // 消费重建的活集
        let insts = pm.ir().insts.len();
        let (len, words) = {
            let live = pm.live();
            (live.inst_live_after.len(), live.words)
        };
        assert_eq!(len, insts * words, "重建活集与 compact 后 IR 对齐");
        assert_eq!(pm.build_counts(), (2, 2), "删除后重建一轮");
    }

    #[test]
    fn fold_invalidates_cache() {
        let mut pm = PassManager::new(linear_fn());
        let _ = pm.live();
        pm.fold();
        let _ = pm.live();
        assert_eq!(pm.build_counts(), (2, 2), "折叠改写后重建");
    }

    #[test]
    fn call_window_encode_invalidates_cache() {
        let mut pm = PassManager::new(linear_fn());
        let _ = pm.live();
        pm.encode_call_window();
        let _ = pm.live();
        assert_eq!(pm.build_counts(), (2, 2), "编码改写后重建");
    }
}
