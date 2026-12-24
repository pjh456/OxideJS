# oxide_liveness - block and per-instruction liveness analysis over IR
`crates/oxide_liveness` (layer 3; normal dependencies: `oxide_cfg`, `oxide_ir`, `oxide_log`; test-only: `oxide_parser`, `oxide_emit`, `oxide_bytecode`). See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities and boundaries

- Compute a read-only liveness view for one `oxide_ir::IRFunction` and one `oxide_cfg::Cfg`, returning `LiveInfo`.
- Run two stages: block-level `live_in`/`live_out` dataflow to a fixed point, then backward per-block scans for per-instruction `live_before`/`live_after` sets.
- Consume `Inst::def_reg` and `Inst::use_regs` from `oxide_ir::contract`; never duplicate operand-to-register mapping in this crate.
- Model exception edges conservatively: exception successors contribute to liveness, handler entry implicitly defines register 0, and handler requirements stay live through exception-capable blocks.
- Stay a pure analysis pass: it does not modify IR, build or validate CFGs, recurse into nested functions, or store results in IR.
- Return a standalone snapshot with no identity or version field; callers own the decision to reuse or discard it after IR or control-flow changes.
- Emit `liveness_error!`, `liveness_warn!`, `liveness_info!`, `liveness_debug!`, and `liveness_trace!` through `oxide_log` under target `oxide::kernel`.
- Handle an empty instruction stream before inspecting the CFG, returning an empty view rather than a block-shaped result.

## Key entry points and types

- `liveness(&IRFunction, &Cfg) -> LiveInfo` (`src/lib.rs`): the only public analysis entry. Empty `insts` returns `LiveInfo::new()`.
- `LiveInfo` (`src/live_info.rs`): `Debug`, `Clone`, and `Default` analysis view with five public fields:
  - `block_live_in: Vec<Vec<u64>>` and `block_live_out: Vec<Vec<u64>>`, one bitset per CFG block.
  - `inst_live_before: Vec<u64>` and `inst_live_after: Vec<u64>`, flattened as `insts.len() * words` words; instruction `i` occupies `[i * words, (i + 1) * words)`.
  - `words: usize`, the number of `u64` words per bitset; an empty `LiveInfo` has `words == 0`.
- `LiveInfo::new()` and `LiveInfo::default()` return an all-empty view.
- `bitset_get(&[u64], r) -> bool` (`src/live_info.rs`): returns whether bit `r` is set; out-of-range queries return `false`.
- `oxide_liveness::bitset_set` and `bitset_clear` are crate-private helpers with no bounds checks; callers guarantee register indices fit the bitset capacity.
- Bitset layout is register-indexed: register `r` is word `r >> 6`, bit `r & 63`.
- A set bit means the register value may be read before being overwritten; cleared bits mean the register is not read on any path represented by the analysis view.
- Block sets and per-instruction sets use the same `words` width, so consumers slice flattened instruction sets using the reported width and must reject mismatched dimensions themselves.

## Internal data flow

1. `dataflow::block_liveness` scans every instruction's `def_reg` and `use_regs` to find the maximum register number. The upper bound starts at 255, covering `This` (254) and `NewTarget` (255), and deliberately ignores `IRFunction::n_registers` because emitter metadata need not be filled in. The derived capacity is `reg_count + 1`, with `words = (reg_count + 1).div_ceil(64)`.
2. For each block, the block `gen` set is computed by a reverse instruction scan: clear the instruction's defined register first, then set its used registers, matching `live = (live - def) union use`. The block `kill` set is computed by a forward scan that inserts every defined register.
3. `dataflow::exception_target_blocks` makes one pass over all CFG edges and marks blocks that are destinations of `EdgeKind::Exception`. For each such handler entry block, `gen` has bit 0 cleared and `kill` has bit 0 set, modeling the implicit write of the thrown value to `regs[0]` when dispatch enters a handler.
4. `reverse_postorder` performs a deterministic DFS from `cfg.entry` following successor vectors in stored order, reverses the postorder, and appends unvisited blocks in ascending index order. No hash-map iteration order participates.
5. The fixed-point loop visits blocks in that reverse postorder and computes:
   - `live_out[b]` as the union of `live_in` over every successor, with exception edges treated as successors.
   - `exc_floor` as the union of `live_in` over successors reached by `EdgeKind::Exception`.
   - `live_in[b] = gen[b] | (live_out[b] & !kill[b]) | exc_floor`.

   The exception floor keeps handler-required registers live into a try-body block even when the block itself defines and kills those registers, because the exception may occur before the in-block definition.
6. Iteration stops when a full pass makes no change. Output and input scratch buffers are reused across blocks and iterations; a debug assertion bounds the iteration count to detect non-convergence. The exit sentinel participates as an empty block with empty sets.
7. `ranges::inst_liveness` processes each block from `block_live_out[b].clone()`; it does not start from `block_live_in[b]`. Before scanning, it forms `exc_keep` for the block as the union of `block_live_in` of every successor reached through `EdgeKind::Exception`; the set is empty when the block has no exception edge.
8. Each block is scanned backward. For instruction `i`, the current `live` becomes `inst_live_after[i]`. The scan clears `def_reg` (kill before gen), sets every register in `use_regs`, and then unions `armed` into `live`; the result becomes `inst_live_before[i]`.
9. When the backward scan clears a defined register that is present in `exc_keep`, that register is also set in `armed` and remains live through earlier instructions in the block.
10. This keeps handler-needed values live across in-block redefinitions for exception paths originating at any instruction of an exception-capable block. `armed` accumulates and is never cleared within the block, so the reverse scan matches the block-level exception floor.
11. At the end of a block that is itself an exception target, bit 0 is cleared to match the implicit handler-entry definition. A debug assertion checks that the final backward-scan set equals `block_live_in[b]` for every block.
12. The block-level sets and flattened instruction sets are returned in one `LiveInfo`; no partial view is cached between calls.

## Contracts and invariants

- **Def/use single source.** All register effects come from `oxide_ir::contract`: `None` maps to register 0, `This` to 254, `NewTarget` to 255, `CALL` variants carry implicit def register 0, `HALT` carries implicit use of register 0, and range, spread, template, brand, and extension operands are expanded by the contract. Liveness must change whenever that contract or VM instruction semantics change.
- **Kill before gen.** Reverse scans always clear the defined register before setting uses. Read-modify-write instructions such as `COMPOUND_ADD` list the destination among their uses, so the old value must remain live before the instruction.
- **Per-instruction start point.** The reverse scan starts from block `live_out`, never from `live_in`; starting from `live_in` would over-approximate instruction sets. The end-of-block debug assertion ties the two stages together.
- **Exception modeling.** Handler entry live-in sets exclude register 0, and try-body blocks include `exc_keep`/`exc_floor` from exception successors. This relies on CFG exception edges and on the VM dispatch invariant that handler entry receives the thrown value in register 0.
- **CFG assumptions.** `Cfg` must be built by `oxide_cfg::build_cfg` from the exact, unchanged `IRFunction`: valid block ranges that partition instructions, valid block ids, `entry` set, and complete `jump`, `fallthrough`, and `exception` successors. Liveness does not read `preds`, does not inspect `label_pos`, and does not validate or repair ranges, labels, or edges.
- **Why reuse is valid after compiler stages.** `oxide_fold::fold` rewrites instructions in place without deleting instructions or remapping labels. Conservative DCE returns its CFG only when it deleted nothing. Precise DCE reports reusable liveness only when the function is unchanged. Register allocation invalidates analysis views, so the compiler rebuilds the CFG and liveness before call-window encoding; lowering runs after all liveness consumers. Reusing a CFG or `LiveInfo` across any instruction deletion, insertion, or reordering is unsound.
- **Determinism.** Reverse postorder depends only on entry, block numbering, and stored successor order; unreachable blocks are appended in ascending index order. Results are deterministic and covered by `liveness_is_deterministic`.
- **No implicit liveness of empty slots.** Register numbers exist only from actual def/use operands plus the 255 floor; no metadata-driven register count enlarges the bitsets.
- **Bit capacity.** `reg_count` is derived from actual def/use operands with a floor of 255, so bit positions beyond capacity are absent; `bitset_get` maps them to false.
- **Output dimensions.** For non-empty functions, both block arrays have one entry per CFG block and each block bitset has `words` words; flattened instruction arrays have `insts.len() * words` words.
- **Read-only contract.** The analysis borrows both inputs immutably; any IR rewrite, label remap, or CFG rebuild requires a fresh call.

## Module relationships

- Consumes `oxide_ir` for `IRFunction` and the instruction contract, `oxide_cfg` for `Cfg`, `BasicBlock`, and `EdgeKind`, and `oxide_log` for event emission.
- Consumed by `oxide_dce`, whose precise pass reads `LiveInfo::inst_live_after` and `bitset_get`, and by `oxide_regalloc`, whose interference graph and call-window logic consume `inst_live_before` and call `liveness` directly.
- Sequenced by `oxide_compiler::Compiler::compile_ir` between CFG construction and precise DCE, and again after register allocation for call-window encoding. Test-only dependencies exercise parse, emit, and bytecode types in the smoke suite.
- `oxide_dce` uses only the produced view (`inst_live_after` and `bitset_get`); `dce_precise` does not invoke liveness itself and expects the caller to supply an aligned view.
- `oxide_regalloc` calls `liveness` on demand and consumes `inst_live_before` for interference edges; its call-window encoder builds a fresh view over the rewritten function.
- The compiler can pass the conservative DCE CFG to the first liveness call only when conservative DCE performed zero deletions; otherwise it builds a fresh CFG before calling `liveness`.
- Logging macros publish to the kernel subsystem of `oxide_log`; filtering is controlled by the shared logging configuration rather than local state.
- Has no normal dependency on `oxide_vm`; the analysis never executes code.

## Change points and verification

- Change points include `oxide_ir::contract` register effects, `oxide_cfg` block partitioning and exception-edge construction, bitset layout or `words` computation, and the VM exception dispatch convention for register 0.
- Update `dataflow`, `ranges`, `live_info`, and DCE/regalloc consumers together when changing bitset representation, `words` derivation, or exception-edge semantics.
- Re-check exception invariants whenever try lowering or handler layout changes: every try-body block must carry an exception edge to its handler, and handler entry must define register 0 implicitly.
- Verify with `cargo nextest run -p oxide_liveness`.
- Verified unit coverage includes `linear_function_liveness`, `if_else_join_unions_live_sets`, `loop_back_edge_keeps_value_alive`, `try_catch_reg0_not_polluting_entry`, `none_operand_maps_to_reg0`, `linear_block_instruction_sets`, `read_modify_write_kills_before_gen`, `call_result_reg0_range_is_short`, and `catch_entry_reg0_not_live_before_block`.
- Verified integration coverage in `tests/smoke.rs` includes `smoke_simple_function`, `smoke_if_else`, `smoke_loop_with_variables`, `smoke_try_catch`, `smoke_nested_calls`, and `liveness_is_deterministic`; these check block and flattened-instruction dimensions, handler register-0 behavior, and repeatability.

## Known gaps

- Liveness validates neither the CFG nor its alignment with the IR, and does not check that block and instruction stages agree outside debug assertions.
- The pass does not recurse into nested functions; callers analyze each function separately.
- Native-dispatch clobber sets from `Inst::clobbers` are intentionally not treated as kills by liveness; register allocation incorporates clobbers in its interference graph instead.
- Staleness is a consumer responsibility: `LiveInfo` carries no IR identity or version, so consumers must check dimensions and `words != 0` before use.
- The two-stage algorithm recomputes block and instruction sets from scratch on every call; it has no incremental update path for small IR edits.
- Exception handling in the analysis relies on CFG edge labels rather than re-deriving try spans; a CFG without exception edges produces ordinary control-flow liveness only.
