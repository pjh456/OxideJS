# oxide_cfg — basic-block partitioning and CFG construction over IR

`crates/oxide_cfg` (layer 2; normal deps: `oxide_bytecode`, `oxide_ir`, `oxide_log`; dev-deps: `oxide_parser`, `oxide_emit`)

## Responsibilities and boundaries

`oxide_cfg` is the control-flow analysis pass between raw IR and the CFG consumers. It
derives a disposable snapshot from one `IRFunction` and keeps the IR untouched.

- Partitions `IRFunction.insts` into basic blocks and assigns each block an instruction
  index range without copying instructions.
- Builds bidirectional edges between blocks and classifies each edge as `Jump`,
  `Fallthrough`, or `Exception`.
- Appends an exit sentinel block and derives predecessors from successors.
- Provides the `preds`/`succs` iteration skeleton consumed by liveness, DCE, and register
  allocation; it does not implement those analyses.
- Handles one function per call. It does not recurse into `IRFunction.nested`; callers
  build a separate `Cfg` for each nested function.
- Does not mutate IR, resolve labels, lower bytecode, log per-instruction traces, or store
  analysis output back into `IRFunction`.
- Accepts no configuration and has no mutable global state; the stages are pure functions
  connected only by explicit intermediate values.

## Key entry points and types

- `build_cfg(f: &IRFunction) -> Cfg` (`src/lib.rs`): the single public construction
  entry point. It runs the four build stages and returns the finished snapshot.
- `Cfg { blocks: Vec<BasicBlock>, entry: BBId, exit: BBId }` (`src/lib.rs`): the graph
  snapshot. Real blocks are numbered in instruction order and the exit sentinel is last.
- `Cfg::new()` and `Default for Cfg`: construct an empty `Cfg` with no blocks and both
  `entry` and `exit` set to `0`. This differs from the degenerate graph `build_cfg`
  returns for an empty `IRFunction`.
- `BasicBlock { inst_range: Range<usize>, preds: Vec<BBId>, succs: Vec<(BBId, EdgeKind)> }`
  (`src/lib.rs`): one block viewing `IRFunction.insts[inst_range]` in place.
- `BBId = usize` (`src/lib.rs`): an index into `Cfg.blocks`.
- `EdgeKind { Jump, Fallthrough, Exception }` (`src/lib.rs`): unconditional or
  conditional branch target, sequential control transfer, and exception-handler entry.
- `partition_blocks` (`src/partition.rs`), `split_and_edges` and `block_id_of`
  (`src/split.rs`), `add_exception_edges` (`src/exception.rs`), and `finalize`
  (`src/finalize.rs`): the internal, crate-private stage functions.
- `is_terminator(op)` (`src/lib.rs`, private): block-tail terminator predicate delegating
  to `OpCode::is_terminator`.
- `cfg_error!`, `cfg_warn!`, `cfg_info!`, `cfg_debug!`, and `cfg_trace!`
  (`src/cfg_log.rs`): exported logging macros targeting `oxide::kernel` through
  `oxide_log`.

## Internal data flow

1. `build_cfg` first checks `f.insts.is_empty()`. An empty function returns one empty
   block `0..0` with no edges and `entry == exit == 0`. Otherwise it runs four stages.
2. **Pass 1, block heads (`partition_blocks`).** Allocates a boolean head table of length
   `insts.len() + 1`, so a target at the end of the instruction slice remains
   representable. Marks index `0`, every defined position in `f.label_pos`, targets of
   `Operand::Label` operands in the `b` slot, and the position after `JMP`, `BREAK`,
   `CONTINUE`, `JMP_IF_TRUE`, `JMP_IF_FALSE`, and `JMP_IF_NULLISH`. The extra slot allows
   the `i + 1` head mark. An unresolved label operand triggers a debug assertion.
3. **Pass 2, splitting and ordinary edges (`split_and_edges`).** Collects head positions,
   creates one `BasicBlock` per head with an empty `preds` list, and sets
   `exit_id = blocks.len()` before adding the sentinel. Empty tail blocks are skipped.
   For each non-empty block the last instruction decides outgoing edges:
   - A non-terminator gets one `Fallthrough` edge to the next block, except the final
     block.
   - `JMP`, `BREAK`, and `CONTINUE` get a `Jump` edge to the resolved label target.
   - Conditional jumps get a `Jump` edge to the target plus a `Fallthrough` edge to the
     next block.
   - `RETURN` and `HALT` get a `Fallthrough` edge to `exit_id`; `THROW` gets no edge.
   - Unresolved jump labels trigger debug assertions and omit the edge.
   `block_id_of` maps a label target instruction position to its block id by binary search
   over sorted block starts.
4. **Pass 3, exception edges (`add_exception_edges`).** Scans `TRY_BEGIN`/`TRY_END` with a
   stack to pair nested spans `(p_begin, p_end, catch_label)`. For each span whose catch
   label resolves, every block overlapping `[p_begin, p_end)` (start before `p_end` and end
   after `p_begin`) receives an `Exception` edge to the catch block unless the same target
   and kind already exist. Separately, every block containing `TRY_FINALLY_BEGIN` gets an
   `Exception` edge to the finally entry from that block alone; unresolved finally labels
   trigger debug assertions. The finally edges are collected before mutation to avoid
   borrow conflicts.
5. **Pass 4, finalization (`finalize`).** Appends the exit sentinel block with range `0..0`
   and no successors. Iterates all blocks and pushes each source block id into every
   edge target's `preds`, asserting in debug builds that total successor edges equal total
   predecessor edges. Returns `Cfg { blocks, entry: 0, exit: exit_id }`; `build_cfg` then
   emits a debug log with the block count.

## Contracts and invariants

- **Entry and exit.** For any non-empty function, `entry` is block `0`, the exit sentinel
  occupies the final index, `exit` equals that index, and the sentinel has range `0..0`
  and no successors.
- **Empty function shape.** `build_cfg` on an empty `IRFunction` yields one block `0..0`
  with `entry == 0` and `exit == 0`; `Cfg::new()` instead yields zero blocks.
- **Target validity.** Every stored edge target is a valid index below `blocks.len()`.
  Blocks remain ordered by strictly increasing `inst_range.start`, which `block_id_of`
  relies on.
- **Bidirectional edges.** `preds` is derived only from `succs`; total edge counts stay
  symmetric and every predecessor list matches incoming edges.
- **Terminator definition.** `OpCode::is_terminator` covers `BREAK`, `CONTINUE`, `JMP`,
  `JMP_IF_FALSE`, `JMP_IF_TRUE`, `JMP_IF_NULLISH`, `THROW`, `RETURN`, and `HALT`.
  `TRY_BEGIN` and `TRY_FINALLY_BEGIN` are intra-block markers, not terminators, even
  though lowering treats them as jump-like for label backpatching.
- **Conditional branches.** A conditional jump block always has both a `Jump` edge and a
  `Fallthrough` edge; the extra head mark guarantees the next block exists.
- **Sequential transfer.** A non-terminator block falls through to its successor except
  when it is the last block. `RETURN` and `HALT` transfer normally to the exit sentinel as
  `Fallthrough`; `THROW` has no control-flow successor.
- **Exception coverage.** A `TRY_BEGIN` span gets `Exception` edges from every block
  overlapping the try body, not only the block containing `TRY_BEGIN`, so values read by
  the handler stay live across the whole body. `TRY_FINALLY_BEGIN` adds an `Exception` edge
  only from its own block. Duplicate `(target, Exception)` pairs are suppressed.
- **Idempotence and purity.** Given the same IR, two `build_cfg` calls return equal `Cfg`
  values; no IR state changes.
- **Label precondition.** The builder assumes labels are already resolved into
  `label_pos`. It does not resolve them and never repairs the instruction stream.

## Module relationships

- [generated/deps.md](./generated/deps.md) places `oxide_cfg` at layer 2 with normal
  dependencies on `oxide_bytecode` (opcode semantics), `oxide_ir` (`IRFunction`, `Inst`,
  `Operand`), and `oxide_log` (logging macros).
- Its normal dependents are `oxide_compiler`, `oxide_dce`, `oxide_liveness`, and
  `oxide_regalloc`, all of which consume `build_cfg`, `Cfg`, or `EdgeKind`.
- `oxide_liveness` iterates `preds`/`succs` for dataflow; `oxide_dce` traverses from entry
  and follows `Exception` edges conservatively; `oxide_regalloc` builds a CFG per function
  and per nested function and recomputes it where needed.
- `oxide_compiler` rebuilds the CFG after passes rewrite instruction indices, such as
  after precise DCE and register allocation.
- Tests use `oxide_parser` and `oxide_emit` only as dev-dependencies to build real IR.
- [overview.md](./overview.md) shows the CFG stages inside the compilation pipeline, and
  [GLOSSARY.md](../GLOSSARY.md) defines CFG, basic block, and the consumer analyses.

## Change points and verification

- Run `cargo nextest run -p oxide_cfg` for all crate tests.
- Integration tests live in `tests/build_unit.rs` (structure-only public-API checks) and
  `tests/regression.rs` (parse, emit, then `build_cfg` over real programs). Verified test
  names include `linear_function_is_single_block_plus_exit`,
  `if_else_conditional_jump_splits_block_with_dual_edges`,
  `try_begin_does_not_split_block_and_emits_exception_edge`, `empty_function_yields_degenerate_cfg`,
  `build_cfg_is_idempotent`, `try_catch_regression_anchor`, and
  `nested_function_cfgs_are_independent`.
- Stage-local unit tests also live inside `partition.rs`, `split.rs`, `exception.rs`, and
  `finalize.rs`.
- Any instruction rewrite that inserts, deletes, or renumbers instructions invalidates
  every `inst_range`; rebuild the CFG instead of patching it.
- Changing which opcodes are terminators affects block splitting, DCE reachability, and
  liveness simultaneously; keep `OpCode::is_terminator` and the opcode semantics table as
  the single source of truth.
- Exception-edge changes affect handler liveness and conservative DCE; verify try/catch and
  try/finally shapes in both structural and real-IR tests.
- Update [overview.md](./overview.md) when the pass contract or pipeline order changes.

## Known gaps

- Unresolved labels are handled defensively only with debug assertions; release builds
  silently omit affected edges or spans, and an unresolved catch label in `TRY_BEGIN` is
  skipped without an assertion.
- Unmatched `TRY_END` markers are ignored, and unmatched `TRY_BEGIN` markers never produce
  spans. The builder does not diagnose malformed try nesting.
- A label pointing at `insts.len()` creates an empty tail block that is excluded from edge
  construction. Nested functions are never traversed automatically.
