//! liveness 分析 pass：IRFunction + CFG → LiveInfo（只读）。
//!
//! 消费 `oxide_ir::IRFunction`（只读）与 `oxide_cfg::Cfg`（preds/succs + exit 哨兵），
//! 产出 LiveInfo 分析视图（pass 输出不住进 IR）。两阶段：`dataflow`（块级
//! liveIn/liveOut 不动点）→ `ranges`（块内反向扫描逐指令 live 集）。gen/kill 直接消费
//! contract.rs def_reg/use_regs，None→0 / This→254 / NewTarget→255 零重复映射。

#[macro_use]
mod liveness_log;
mod dataflow;
mod live_info;
mod ranges;

pub use live_info::{bitset_get, LiveInfo};

use oxide_cfg::Cfg;
use oxide_ir::IRFunction;

/// 计算 liveness：`&IRFunction + &Cfg → LiveInfo`。纯函数，只读 IR。
/// 空 IRFunction 退化：返回 LiveInfo::new()。
pub fn liveness(f: &IRFunction, cfg: &Cfg) -> LiveInfo {
    if f.insts.is_empty() {
        return LiveInfo::new();
    }
    liveness_debug!("liveness: {} blocks, {} insts", cfg.blocks.len(), f.insts.len());
    let (block_in, block_out, reg_count) = dataflow::block_liveness(f, cfg);
    let (inst_before, inst_after) = ranges::inst_liveness(f, cfg, &block_out, &block_in, reg_count);
    LiveInfo {
        block_live_in: block_in,
        block_live_out: block_out,
        inst_live_before: inst_before,
        inst_live_after: inst_after,
        words: (reg_count + 1).div_ceil(64),
    }
}

/// LiveInfo 与指令数维度对齐守卫：拍平后外层长度 = N×words，空 LiveInfo 的
/// words 为 0（0==N*0 会误判对齐），须同时判 words > 0 与非空指令流。
/// `flat_len` 是消费方实际读取的拍平活集长度（before 或 after，二者同容量）。
/// 不对齐即过期，消费方须重算或拒用（各 pass 的重算纪律同源此守卫）。
pub fn live_info_aligned(f: &IRFunction, live: &LiveInfo, flat_len: usize) -> bool {
    !f.insts.is_empty() && live.words > 0 && flat_len == f.insts.len() * live.words
}
