# Architecture Overview

## Scope and boundaries

- OxideJS is a Rust workspace of 46 crates implementing a JavaScript engine.
- It has an oxc parser, an AST-to-IR compiler with optional passes, a shared
- bytecode protocol, a register VM, a cross-VM runtime kernel, native built-ins,
- a CLI with a persistent server, and a test262 runner.
- Root `Cargo.toml` sets edition 2021, resolver 2, and 46 members under `crates/`.
- Execution is interpreted from bytecode on a fixed register file; no JIT tier
- or native-code cache exists in the workspace.
- The host surface is `oxide_engine::Engine`, the `oxide` CLI, the server.
- Built-in ECMAScript objects plus the minimal `$262` test host are the visible
- surface; no DOM, Node.js layer, or package manager.
- Module deps resolve via `ModuleSourceLoader`; emission uses the `oxide_emit`
- trait, dynamic services the `oxide_runtime_api` counterpart.
- `Engine` implements emission with `FileModuleLoader` (resolves relative and
- leading-slash specifiers, maps `type` import attrs to JS/JSON/text/bytes).
- Runtime sharing is in-process: a `KernelCore` is shared via `Arc` by the VMs
- of one engine/server; separate processes and test262 workers build their own.
- `third_party/regress` is a patched regex dep; time-zone data comes from the
- embedded tzdb snapshot inside `timezone_provider` (jiff-tzdb).
- Parse/compile/exec errors return `String` or structured types at boundaries;
- JS exceptions are `JsError` internally and unwind to `Vm::run`'s caller.

## System invariants

- **Parser mode split.** `parse` uses oxc's detected source type and the sloppy
- call-LHS rewrite; `parse_module` forces module grammar; module compilation sets
- `CompiledModule::is_es_module`.
- **Bytecode and IR contract.** `oxide_bytecode` owns encoding and the opcode
- table; `oxide_ir::contract` owns def/use and purity rules shared by passes/VM.
- **Register layout.** A `Vm` has 256 `JsValue` registers: 0..253 ordinary,
- 254 `this`, 255 `new.target`; `regalloc::alloc` errors on infeasible coloring.
- **Optimization chain.** `compile_ir` always folds constants and runs
- conservative DCE when `enable_dce`; runs liveness, precise DCE, regalloc, and
- call window only when `enable_regalloc` and not `const_overflow`.
- **Cache identity.** `compile_with` is keyed by `compiled_module_cache_key`;
- `CodeForge::get_or_insert_with` returns the same `Arc<CompiledModule>` on a hit
- (debug builds recompile and assert equality); `compile_module_source` bypasses it.
- **Shared kernel lifetime.** Shared `KernelCore` is not rebuilt while VMs live;
- shape/property clears and rebuilds need `active_vms == 0`; realm ids cap at 512.
- **Per-VM session isolation.** Each VM owns a `Realm` (a `KernelSession`, GC
- bookkeeping, realm symbols, prototype slots); globals, lexical state, and
- built-in worlds are session-local and selectively rebuilt.
- **Non-moving session GC.** `SessionGc` marks/sweeps in place, preserving
- survivor addresses; dispatch collection runs only at top-level instruction
- boundaries when `native_call_depth == 0`; explicit paths run outside dispatch.
- **Pool discipline.** `VmPool` prewarms `min_pool_size` (clamped by max) and
- returns VMs via `VmGuard`; dropping resets a clean VM (`full_reset`) or
- discards a dirty/panicking VM and makes a replacement.
- **Built-ins avoid the VM.** `oxide_builtins` has no normal dep on `oxide_vm`;
- built-ins are generic over `VmHost`, which `Vm` implements (no crate cycle).

## System overview

```text
source text -> oxide_parser::parse/parse_module (oxc AST)
  -> oxide_emit::emit_program/emit_program_module -> IRFunction (oxide_ir)
  -> Compiler::compile_ir: fold -> [dce] -> [liveness/dce_precise/regalloc/
     encode_call_window] -> lower_owned -> flatten
  -> CompiledModule (oxide_bytecode)
       |                         |
   CodeForge (LRU)         Engine / VmPool (Arc<KernelCore>)
                                 |
                                 v
        Vm (borrowed from VmPool or standalone): regs[256],
        Realm = KernelSession + SessionGc + symbols + prototypes
        oxide_builtins natives <-> VmHost (on Vm) -> JsValue/error

Entry points:
  oxide_cli (oxide)    -> Engine -> compiler/cache/pool -> Vm
  oxide_cli server     -> worker threads, each with its own VmPool
  oxide_test262 runner -> Engine per worker -> same compile/run stack
```

## Workspace layers and dependency direction

- [deps.md](./generated/deps.md) is the authoritative dependency reference: all
- 46 crates, normal/reverse deps, dev-deps, and the 0-based longest-path layer.
- Layers 0-18 from deps.json: 0 concurrency/diag/log/net;
- 1 bytecode/parser/types; 2 code_cache/compiler_api/ecma_ops/ir;
- 3 cfg/emit/fold/forge; 4 builtin_world/liveness; 5 dce/kernel/regalloc;
- 6 compiler/runtime_api; 7 builtins core/iterators/temporal;
- 8 builtins array/collections/intl/json/module/string; 9 typed_arrays;
- 10 host; 11 builtins_primitives/heap; 12 async/builtins; 13 props;
- 14 vm; 15 oxide_host; 16 engine/test_harness;
- 17 bench/server/test262; 18 cli.
- `oxide_builtins` has no normal dep on `oxide_vm` (seam is `oxide_runtime_api`).
- `oxide_cfg`/`oxide_liveness`/`oxide_dce`/`oxide_regalloc` have no normal dep on
- `oxide_vm`; they act on `oxide_ir` and are test-reusable as dev-deps.
- `oxide_ir` depends on `oxide_bytecode`/`oxide_log`, never `oxide_emit`.
- `oxide_types` is foundational (only internal normal dep is `oxide_log`).
- `oxide_compiler` is the only crate sequencing passes; passes don't self-orchestrate.
- `oxide_engine` sits above compiler/VM, below entry crates; `oxide_cli` and
- `oxide_test262` are top-level with no reverse normal dependents.

## Compilation pipeline

- `compile` and `compile_module` feed an `IRFunction` into `compile_ir`.
- **Parse.** `oxide_parser` makes an `oxc` AST `Program` in an `Allocator`
- (thread-local bump via `with_parse_allocator`); errors are `Vec<OxideError>`.
- **Emit.** `Emitter` lowers `Program` to `IRFunction`. `emit_program` handles
- scripts (REPL persist, eval global-decl, eval env/with-chain flags);
- `emit_program_module` handles ES modules via `ModuleSourceLoader`. The IR
- carries instructions, labels, constants, param layout, built-in register
- bindings, upvalue captures, and metadata.
- **Constant folding.** `fold` always runs recursively, forward-propagates
- constants, and rewrites instructions in place into loads/moves; it deletes
- nothing and remaps no labels. DCE rebuilds the CFG on the stream.
- **Conservative DCE.** With `enable_dce`, `dce` drops unused-result
- instructions and compacts; if nothing is removed it returns its CFG for reuse.
- **Liveness/precise DCE/regalloc/call window.** With `enable_regalloc` and not
- `const_overflow`: get a CFG (reuse DCE's if valid), compute `liveness`, run
- `dce_precise` (rebuild CFG/liveness if it changed). `regalloc::alloc` colors,
- spills, rewrites virtual to physical registers, handles nested functions;
- rewriting invalidates liveness, so rebuild once more and `encode_call_window`.
- **Lower.** `lower_owned` makes a `CompiledModule` (bytecode, constants,
- register-window metadata, built-in bindings, `sub_modules`, flags); errors on
- encode failure including pool overflow.
- **Flatten.** `flatten_submodules` gives each submodule a DFS-preorder
- `flat_id` and rewrites `CREATE_CLOSURE` operands; async TLA modules insert a
- placeholder at index 0 and rehome the entry module to 1.

The three compilation paths differ in orchestration and caching:

- **Script.** `compile` takes a script `Program`; `Engine::compile`/`compile_with`
- parse, compute the cache key, and use `code_forge()` so repeated sources share
- one `Arc<CompiledModule>`; `with_dce`/`with_regalloc`/`with_repl_persist` set flags.
- **Module.** `compile_module` takes a `Program` from `parse_module`, passes
- `module_path` and a loader to `emit_program_module`, sets `is_es_module`;
- `compile_module_source` wraps it with `FileModuleLoader` and skips `CodeForge`.
- **Dynamic service.** `CompilerService` exposes `compile_script`,
- `compile_eval_script`, `compile_module`; `DefaultCompilerService` parses with
- the thread-local allocator and invokes `Compiler`. A standalone `Vm` starts
- with a no-op error service; `Engine`/`VmPool` inject the default.

## Runtime model

- `Engine` owns `Arc<KernelCore>` and `Arc<VmPool>`; `new` builds the kernel
- from a `KernelConfig` and the pool with min/max. Each execution borrows a VM
- or builds a standalone one via `new_vm`. `eval` compiles, spawns a `VmGuard`,
- runs, returns the value; `compile_with` takes a caller `Compiler`.

- `KernelCore` holds config, the four forges (`PermInterner`, `ShapeForge`,
- `CodeForge`, `PropForge`), `active_vms`, a realm-id counter, and buffer
- accounting; `new` inits logging; `sweep_runner_forges` clears transient state
- only when no VM is live.
- `KernelSession` holds `BuiltinWorld`, `global_object`, `global_lexical`,
- `BuiltinSnapshot`; `selective_reset` rebuilds only dirty objects/families;
- `Vm::full_reset` uses it, rebinds slots, reinits prototypes, clears state.

- `JsValue` is a copyable 64-bit NaN-boxed word. `JsObject` has a fixed header
- (shape id, flags, tag, prototype, generation) with properties/payloads behind
- heap pointers. Shapes are parent-linked hidden classes; `ShapeForge` interns
- transitions, `PropForge` caches templates. `mem::Epoch` wraps a bump arena
- (`reset` swaps it); `P<T>` is an `Arc` pointer surviving resets.

- `SessionGc` is an in-place mark-sweep collector for VM session objects and
- strings; it marks from VM roots, sweeps without moving, and counts. Collection
- is threshold- or explicitly-triggered; dispatch checks run only at top-level
- instruction boundaries when `native_call_depth == 0`. It consults native
- payload edge/size hooks so built-in state is traced and freed with its object.

- `Vm` runs a `CompiledModule` via a dispatch loop over `Instr`. A `Realm` per
- VM combines the `KernelSession`, GC bookkeeping, realm symbols, prototype
- slots; `Vm` owns registers, frames, stacks, the bytecode table, microtasks,
- and the compiler service handle.
- `run` loads, clears state, installs the flattened table generation, inits
- registers/mirror slots, dispatches, drains microtasks, returns
- `Result<JsValue, String>`; `run_tla` drives TLA modules as async functions.

- `oxide_builtins` implements the standard library as Rust modules; each native
- is generic over `H: VmHost` and returns a `NativeResult`. `Vm` implements
- `VmHost`; `coercion` provides shared conversions; `bindings` installs and
- rebinds built-ins on each session global; `test262_host` adds `$262`.

- `VmPool` owns a VM queue, max size, `Arc<KernelCore>`, a fixed
- `Arc<dyn CompilerService>`, optional `PoolCounters`. `spawn` returns a
- `VmGuard` (waits at capacity, then grows); dropping resets or replaces the VM;
- `collect_idle_gc` forces GC on idle pooled VMs.

## Entry points

- `oxide_cli` builds `oxide`. No subcommand starts a REPL with persistent
- compilation and VM (top-level `let`/`const` observable). Subcommands: `eval`,
- `run`, `compile`, `bench`, `server`; `test` is a placeholder. `--profile`
- prints counter snapshots. Failures map to a nonzero `ExitCode`. The lib target
- exposes `format_js_value` and the `server` module.

- `oxide server` reuses warmed VM pools; `run_server` is the daemon,
- `run_server_rm` is `--rm` mode. It listens via `oxide_net::Endpoint` and
- exchanges NDJSON frames tagged by `type`; `protocol.rs` caps frames at 1 MiB
- and turns bad frames into `ProtocolError` error frames.
- `spawn_workers` starts workers; each owns a `VmPool` on its thread and all
- share one `Arc<KernelCore>`, each with a bounded task channel. `sidecar.rs`
- writes an identity record; `watchdog` restarts a crashed server.

- `oxide_test262` builds `test262-runner`. It discovers tests, loads harness
- sources, prepares cached prefixes/modules, runs each test via `Engine`, and
- classifies pass/fail/skip via `judge.rs`.
- The default path runs worker threads; each builds its own `Engine` (VM/session
- state is thread-affine, each thread owns its pool); `KernelCore` is
- `Send`/`Sync` and shareable via `Arc`.
- Each test borrows a VM via `Engine::spawn` (pool 0 to 1); the guard recycles
- clean VMs via `Vm::full_reset`. Engines use `KernelConfig::minimal()` with
- `max_steps = 50_000_000`, `max_call_depth = 256`, pool size 0 to 1.
- Step-limit failures are skips unless `--no-skip`. Extra modes: `--supervise`,
- `--safe`, remote `--worker`/`--remote-supervise`, chunked. It rebuilds
- `KernelCore`/engines every `OXIDE_TEST262_KERNEL_BATCH` tests (default 256).

## Cross-module contracts and error boundaries

- **Frontend to compiler.** `oxide_parser` returns `Program` and `Vec<OxideError>`;
- `DefaultCompilerService`/`Engine` join parse errors into one `String`;
- `oxide_emit` returns `Result<IRFunction, String>`.
- **Compiler passes.** Passes use `IRFunction` and views (`Cfg`, `LiveInfo`,
- `AllocMap`); `compile_ir` owns order; failures are `String`; no pass calls VM.
- **Bytecode ABI.** `CompiledModule`/`Constant`/`UpvalueCapture`/`Instr`/`OpCode`
- are the handoff; `flatten_submodules` rewrites `CREATE_CLOSURE` to `flat_id`;
- `oxide_types` exports the module binding sentinels.
- **Runtime kernel and VM.** `oxide_kernel` builds/rebuilds `BuiltinWorld` and
- session state without `oxide_vm`; `bindings` installs/rebinds built-ins;
- `VmPool` returns VMs via `VmGuard`; `full_reset` isolates borrowed executions.
- **Built-ins and VM.** Native engine access goes through `VmHost`;
- `NativeResult` distinguishes success/thrown/tail-call; `CompilerService` is the
- dynamic-compile seam.
- **Execution results.** `run`/`run_tla` return `Result<JsValue, String>`;
- `Engine::eval` returns it, CLI maps to an exit code, server makes an error
- frame, test262 classifies fail/skip.
- **Server protocol.** Each line is independent; bad frames yield `ProtocolError`
- error frames, valid ones route to a worker; no bad path panics.
- **Logging.** `oxide_log` provides init, per-subsystem filtering, `OXIDE_LOG`
- overrides; `KernelCore::new` configures it.

## Repository layout

```text
OxideJS/
├── Cargo.toml / Cargo.lock      # workspace manifest, 46 members, profiles, lints
├── crates/                      # 46 crates: concurrency, diag, log, net, bytecode,
│                                # parser, types, code_cache, compiler_api, ecma_ops,
│                                # ir, cfg, emit, fold, dce, liveness, regalloc,
│                                # compiler, runtime_api, builtins (12 nested: array,
│                                # collections, core, host, intl, iterators, json,
│                                # module, primitives, string, temporal, typed_arrays),
│                                # heap, async, props, vm, host, kernel (forge,
│                                # builtin_world), engine, server, bench, cli,
│                                # test_harness, test262 (runner)
├── docs/                        # GLOSSARY, architecture/, spec/, adr/, generated/
├── tests/                       # stress/ workloads, test262/ corpus + harness
├── benchmark/                   # benchmark tooling and scripts
├── scripts/                     # repository maintenance scripts
├── third_party/                 # patched regress source
├── benchmark_baseline.json      # persisted benchmark baseline
└── rust-toolchain.toml / rustfmt.toml / deny.toml
```
