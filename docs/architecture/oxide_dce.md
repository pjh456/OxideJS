# oxide_dce - conservative and liveness-driven dead code elimination over IR
`crates/oxide_dce` (layer 4; normal dependencies: `oxide_bytecode`, `oxide_cfg`, `oxide_ir`, `oxide_liveness`, `oxide_log`; test-only: `oxide_emit`, `oxide_parser`, `oxide_vm`). See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities and boundaries

- Provide two mutating dead code elimination passes over one `oxide_ir::IRFunction`: conservative `dce` and liveness-driven `dce_precise`.
- Conservative `dce` combines block reachability, fixed-point use-count deletion of pure dead instructions, and one compacting rebuild of the instruction stream.
- Precise `dce_precise` consumes a caller-supplied `LiveInfo` and deletes pure instructions whose defined register is not live afterward, plus eligible locally dead `STORE_VAR` instructions.
- Preserve observable behavior: impure instructions, label-target instructions, top-level variable stores, escaped variable stores, and const-assignment failure paths are retained.
- Modify only `IRFunction.insts` and `IRFunction.label_pos`; nested functions, constants, register-count metadata, and label-count fields are untouched.
- Report reuse information to the caller: `dce` returns the CFG it built when nothing was deleted, and `dce_precise` reports whether its input liveness view remains reusable.
- Emit `dce_error!`, `dce_warn!`, `dce_info!`, `dce_debug!`, and `dce_trace!` through `oxide_log` under target `oxide::kernel`.

## Key entry points and types

- `dce(&mut IRFunction) -> Option<Cfg>` (`src/lib.rs`): conservative entry. Returns `Some(Cfg)` when zero instructions were deleted, including the empty-function early return, meaning the built CFG still matches the unchanged function. Returns `None` when any instruction was deleted, meaning the CFG is stale and the caller must rebuild it.
- `dce_precise(&mut IRFunction, &LiveInfo) -> PreciseOutcome` (`src/lib.rs`): precise entry. Returns whether the supplied liveness view can be reused after the call.
- `PreciseOutcome` (`src/lib.rs`): public result struct with `pub live_reusable: bool`.
- `pass_a_reachable(&IRFunction, &Cfg) -> Vec<bool>` (`src/reachability.rs`): returns an instruction-indexed keep bitmap with unreachable blocks marked false.
- `pass_b_dead_code(&IRFunction, &mut [bool])` (`src/iter_sweep.rs`): updates the keep bitmap in place using a work queue until no further pure dead definitions qualify.
- `collect_escaped_slots(&[IRFunction], &mut Vec<bool>)` (`src/iter_sweep.rs`): recursively records variable slots referenced by nested functions; shared by conservative and precise sweeps.
- `pass_dead_with_liveness(&IRFunction, &LiveInfo, &mut [bool])` (`src/precise_sweep.rs`): marks dead instructions in one liveness-driven pass without cascading.
- `pass_c_sweep(&mut IRFunction, &[bool])` (`src/rebuild.rs`): compacts instructions in keep order and remaps `label_pos`.
- Logging macros are exported from `src/dce_log.rs` and wrap `oxide_log::__log_event!`.

## Internal data flow

### Conservative pass

1. An empty instruction stream returns `Some(oxide_cfg::build_cfg(f))` immediately without modifying the function.
2. Pass A builds a CFG with `oxide_cfg::build_cfg` and performs DFS from `cfg.entry` over all CFG successors. Jump, fallthrough, and exception edges are all traversed, so catch and finally entries reached only by exception edges remain reachable. Reachable block ranges are expanded into an instruction-indexed keep bitmap; instructions in unreachable blocks remain false.
3. Pass B computes `max_reg` dynamically from the defined and used registers of currently kept instructions, starting from zero rather than trusting `IRFunction::n_registers`.
4. Pass B builds a `use_count` array over kept instructions by accumulating every `inst.use_regs()` occurrence, and builds per-register definer lists from kept instructions in ascending index order.
5. Pass B builds a label-target bitmap from every in-range `Some(pos)` in `f.label_pos`. Out-of-range positions are ignored defensively. Label-target instructions are never deleted because a surviving jump may reference them.
6. Pass B recursively scans the nested function tree with `collect_escaped_slots`, recording variable slots referenced by nested `LOAD_VAR.a` and `STORE_VAR.rd` operands encoded as register numbers.
7. Initial candidates are kept, non-label-target instructions with a defined register whose use count is zero, whose purity check passes, and which are not a `STORE_VAR` targeting an escaped slot. Initial screening pushes candidates onto a work queue.
8. Each dequeued instruction is fully rechecked against the current keep bitmap, label-target set, use counts, escaped-slot condition, and `is_pure(f)`. Deletion flips keep to false and decrements the use count of every register the instruction reads; registers whose count reaches zero enqueue their kept definers, and the deleted instruction's defined register also enqueues its kept definers.
9. Because counts only decrease and keep bits only change from true to false, the worklist reaches a unique fixed point equivalent to repeated full scans. A dead chain such as constant loads feeding moves is removed through successive queue propagation.
10. Pure dead deletions are blocked by `is_pure(f)`: impure operations such as `CALL`, `STORE_VAR`, property operations, increments, and spill or unspill operations are never deleted. `LOAD_VAR` of `This` in a derived constructor is treated as impure by the shared contract.
11. `CALL` variants are not deletion candidates because they are impure, but their uses still contribute to use counts and keep pure producers of their arguments alive.
12. Pass C runs only when the keep bitmap contains at least one false entry. It allocates `old_to_new` indices, clones kept instructions into a new vector in original order, replaces `f.insts`, and remaps each `Some(old)` label position to `old_to_new[old]` when kept or to `None` when its target was deleted. Original `None` entries stay `None` and retain their label-id slots.
13. A debug assertion verifies that every remapped label position is at most the new instruction count; an empty trailing block target at the new end is permitted.
14. Zero deletions skip Pass C entirely, leaving instructions and label positions bit-for-bit unchanged, and return the Pass A CFG in `Some`. Any deletion returns `None` because instruction indices and CFG ranges no longer match.

### Precise pass

1. An empty instruction stream returns `PreciseOutcome { live_reusable: true }` without using the supplied liveness view, because nothing changes.
2. For a non-empty function, a dimension guard requires `live.inst_live_after.len() == f.insts.len() * live.words` and `live.words != 0`. Failing the guard returns `PreciseOutcome { live_reusable: false }` without modifying the function, which prevents an undersized or empty view from misindexing deletions.
3. The precise sweep starts with every keep bit set. It builds the same label-target bitmap from in-range `label_pos` entries and skips label-target instructions.
4. It computes the maximum def/use register number, creates an escaped-slot bitmap, and fills it with `collect_escaped_slots` over `f.nested`. Nested functions are only inspected for cross-function slot references; they are not rewritten.
5. For each kept, non-label-target instruction, the sweep extracts its `inst_live_after` slice using `i * live.words .. (i + 1) * live.words`. If the instruction has a defined register that is not set in that slice and `is_pure(f)` is true, it marks the instruction deleted and moves on.
6. If the instruction is `STORE_VAR`, the sweep reads its destination slot from `rd`; a non-register destination is skipped. The store is deleted only when all four conditions hold: the function is not top level, the form operand `b` is `Imm(0)`, the slot is not referenced by nested functions, and the slot is not live after the instruction.
7. The top-level guard preserves globally observable assignments. The `Imm(0)` guard preserves const-assignment paths where `b == 1` can throw a runtime `TypeError`. The escaped-slot guard preserves values read by nested closures or submodules. The liveness guard avoids deleting a store whose slot is reused by register allocation and read later.
8. This sweep is single-pass and non-cascading. Deleting a `STORE_VAR` does not re-evaluate its value producers in the same call; recomputing liveness and calling again reaches a fixed point, as asserted by `dce_precise_converges`.
9. When at least one bit is cleared, Pass C runs with the same compaction and label remapping as the conservative pass. Otherwise Pass C is skipped and instructions and label positions remain unchanged.
10. `live_reusable` is true only when the function was left unchanged with a valid non-empty view (or the function was empty); it is false after any deletion or guard failure.

## Contracts and invariants

- **Modified fields.** Both entries may replace `insts` and rewrite `label_pos`; `constants`, `n_registers`, `label_count`, `nested`, and other function metadata stay unchanged.
- **Label preservation.** Every surviving non-`None` label position points to the new index of its original target, and deleted targets become `None` while keeping the original vector length and label ids. Label-target instructions themselves are always retained, so jumps to them stay resolvable for lowering.
- **CFG and liveness freshness.** A CFG is reused only through `dce` returning `Some`. A `LiveInfo` is reused only through `dce_precise.live_reusable == true` after a successful guard. Neither pass rebuilds liveness or validates block-level sets, and `dce_precise` reads only `inst_live_after` plus `words`.
- **Purity contract.** Deletion of pure instructions relies on `Inst::is_pure(f)` from `oxide_ir::contract`, including its `LOAD_VAR` derived-constructor exception, and on `def_reg`/`use_regs` matching VM execution semantics.
- **Use-count monotonicity.** Conservative Pass B only decrements counts and clears keep bits, so order-independent fixed point and idempotence hold. Calling `dce` twice produces the same instructions and labels.
- **Exception conservatism.** Pass A traverses exception edges as ordinary successors, so handlers are never made unreachable merely because normal control flow does not reach them. The CFG itself must be constructed from the current IR.
- **Empty function behavior.** Conservative `dce` no-ops and returns a degenerate CFG; precise `dce_precise` no-ops and reports `live_reusable: true`.
- **Dimension safety.** Precise deletion is gated before any index arithmetic; conservative instruction access is index-bounded by the keep bitmap and `max_reg` derived from the same instruction stream.
- **No unsafe code.** All state is owned local vectors and bitmaps; no mutation aliases callers' borrowed analysis data.

## Module relationships

- Depends on `oxide_ir` for `IRFunction`, `Inst`, `Operand`, and contract methods; on `oxide_cfg` for `build_cfg`, `Cfg`, and edge/successor traversal; on `oxide_bytecode` for `OpCode` discriminants; on `oxide_liveness` for `LiveInfo` and `bitset_get`; and on `oxide_log` for logging macros.
- Consumed in normal compilation only by `oxide_compiler::Compiler::compile_ir`, which runs conservative DCE when enabled, then runs liveness and precise DCE when register allocation is enabled and `const_overflow` is clear.
- The compiler uses the conservative zero-deletion CFG to seed the first liveness call when available; otherwise it rebuilds a CFG. After precise deletion it rebuilds the CFG and liveness according to `live_reusable` before register allocation.
- Test-only dependencies `oxide_parser`, `oxide_emit`, and `oxide_vm` drive parse-emit-run equivalence checks. There is no normal dependency on `oxide_vm`.
- Precise DCE does not call `oxide_liveness::liveness` itself; the caller owns liveness construction and recomputation, keeping pass responsibilities separated.

## Change points and verification

- Change deletion rules or purity data together with `oxide_ir::contract` and VM instruction semantics, especially implicit register effects, read-modify-write uses, and derived-constructor `LOAD_VAR`.
- When changing IR fields, keep Pass C limited to `insts` and `label_pos` unless callers are updated for new invariants; label remapping must stay synchronized with CFG rebuild expectations.
- When changing variable-slot encoding or nested function structure, update `collect_escaped_slots` so both conservative and precise passes retain cross-function stores consistently.
- When adding instructions with side effects or implicit writes, verify `is_pure` and def/use entries before allowing either pass to consider them.
- Verify with `cargo nextest run -p oxide_dce`.
- Verified conservative unit coverage includes `linear_dead_chain_deleted`, `impure_ops_never_deleted`, `store_var_never_deleted`, `dead_create_closure_deleted_nested_untouched`, `chained_dead_writes_deleted_iteratively`, `label_target_inst_never_deleted`, `store_var_slot_read_by_nested_kept`, and `multi_definers_same_register_deleted`.
- Verified precise unit coverage includes `reuse_killed_dead_write_deleted`, `local_dead_store_var_deleted`, `top_level_store_var_kept`, `escaped_slot_store_var_kept`, `const_guard_store_var_kept`, `spill_unspill_never_deleted_mov_kept_when_live`, `stale_liveinfo_no_op`, and `dce_precise_converges`.
- Verified integration checks include `dce_is_idempotent`, `all_live_function_unchanged`, `all_live_precise_unchanged`, `dead_code_removed_semantics_preserved`, `precise_dce_semantics_preserved`, `top_level_store_var_survives_precise`, and `precise_removes_dead_local_store`.

## Known gaps

- Precise DCE is deliberately single-pass and non-cascading; achieving a fixed point across newly dead producers requires the caller to recompute liveness and call it again.
- The liveness dimension guard checks only `inst_live_after` length and `words > 0`; it does not verify block liveness dimensions or that the supplied view was computed from this exact IR, so callers must ensure freshness.
- Neither pass recurses into nested functions; callers must process nested functions separately.
- Dead code elimination never removes unused constant-pool entries, shrinks `n_registers`, or repairs `label_count`, and it removes dead nested function objects only when the creating instruction itself is deleted without touching the nested body.
- Precise deletion of local stores relies on the supplied liveness view's exception-aware liveness for try and catch regions; a hand-built or incorrectly modeled live set can make conservative safety depend on the caller.
