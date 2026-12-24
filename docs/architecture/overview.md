# Architecture Overview

## Scope and boundaries

OxideJS is a Rust workspace of 21 crates that implements a JavaScript engine: an oxc-based parser, an AST-to-IR compiler with optional analysis and optimization passes, a shared bytecode protocol, a register-based virtual machine, a cross-VM runtime kernel, native ECMAScript built-ins, a CLI with a persistent server, and a test262 conformance runner. The workspace root `Cargo.toml` defines edition 2021, resolver 2, and the 21 members under `crates/`.

Boundaries of the current implementation:

- Execution is interpreted from bytecode on a fixed register file; there is no JIT tier or native-code cache in the workspace.
- The host-facing execution surface is `oxide_engine::Engine`, the `oxide` CLI, and the persistent server. Built-in ECMAScript objects plus the minimal `$262` test host form the JavaScript-visible surface; there is no browser DOM, Node.js compatibility layer, or package manager.
- Module dependencies are resolved through the `ModuleSourceLoader` trait. Emission uses `oxide_emit::module::ModuleSourceLoader`; dynamic compilation services use the `oxide_runtime_api::ModuleSourceLoader` counterpart. `Engine` implements the emission trait with `FileModuleLoader`, which resolves relative specifiers against the importing module directory, resolves leading-slash specifiers after stripping the leading slash, and maps `type` import attributes to JS, JSON, text, or bytes module kinds.
- Runtime sharing is in-process. A `KernelCore` is shared through `Arc` by the VMs of one engine or one server process. Separate processes, and each test262 worker engine, build their own kernel.
- `third_party/regress` is a patched regex dependency, and `third_party/tzdb` supplies time-zone data compiled into `oxide_builtins` rather than a crate dependency.
- Errors from parsing, compilation, and execution are returned as `String` messages or structured types at crate boundaries, as described under cross-module contracts below. JavaScript exceptions are represented internally by `JsError` and unwind to the caller of `Vm::run`.

## System invariants

The code enforces these system-wide invariants:

- **Parser mode split.** `oxide_parser::parse` uses oxc's unambiguously detected source type and applies the sloppy call-LHS rewrite; `oxide_parser::parse_module` forces module grammar even without `import` or `export`. Module compilation sets `CompiledModule::is_es_module`.
- **Single bytecode and IR contract.** `oxide_bytecode` owns the instruction encoding and opcode table. `oxide_ir::contract` owns def/use and purity rules consumed by the analysis passes, so compiler passes and the VM agree on instruction semantics.
- **Register layout.** A `Vm` has a 256-entry `JsValue` register file. Ordinary registers occupy slots 0 through 253, slot 254 is `this`, and slot 255 is `new.target`. `oxide_regalloc::alloc` returns an error instead of producing an infeasible coloring.
- **Conditional optimization chain.** `Compiler::compile_ir` always runs constant folding, runs conservative DCE when `enable_dce` is true, and runs the liveness, precise DCE, register-allocation, and call-window chain only when `enable_regalloc` is true and `IRFunction::const_overflow` is false.
- **Cache identity.** Script compilation through `Engine::compile_with` is keyed by the source-text hash from `compiled_module_cache_key`. `CodeForge::get_or_insert_with` returns the same `Arc<CompiledModule>` on a hit, and debug builds recompile and assert structural equality to detect collisions. `Engine::compile_module_source` bypasses the cache.
- **Shared kernel lifetime.** The shared `KernelCore` state is not rebuilt while VMs are live. Transient shape and property clearing and whole-kernel rebuilds require no live VMs (`active_vms == 0`), and realm identifiers are limited to 512 per kernel lifetime.
- **Per-VM session isolation.** Each VM owns a `Realm` containing a `KernelSession`, session GC bookkeeping, realm symbols, and built-in prototype slots. Global objects, global lexical state, and built-in worlds are session-local and can be selectively rebuilt without rebuilding clean built-ins.
- **Non-moving session GC.** `SessionGc` observes marks and sweeps session objects and strings in place, preserving addresses of survivors. Dispatch-triggered collection is restricted to instruction boundaries of the top-level dispatch when `native_call_depth == 0`; explicit collection and reset/idle paths invoke it outside active dispatch. Managed native payloads expose edges, size, and drop hooks to the collector.
- **Pool discipline.** `VmPool` prewarms `min_pool_size` VMs (clamped by `max_pool_size`) and returns reusable VMs through `VmGuard`. Dropping a guard resets a clean VM with `Vm::full_reset` and discards a dirty or panicking VM, creating a replacement for the pool.
- **Built-ins do not depend on the VM.** `oxide_builtins` has no normal dependency on `oxide_vm`. Built-ins are generic over `oxide_runtime_api::VmHost`; `Vm` implements that trait so the VM crate can host built-ins without a crate cycle.

## System overview

```text
                         source text (script, eval, or ES module)
                                        |
                                        v
                   oxide_parser::parse / parse_module
                      (oxc AST in caller/thread allocator)
                                        |
                                        v
          oxide_emit::Emitter::emit_program / emit_program_module
                 (module dependencies via ModuleSourceLoader)
                                        |
                                        v
                              IRFunction (oxide_ir)
                                        |
       +--------------------------------+------------------------------------+
       | Compiler::compile_ir (oxide_compiler)                              |
       |   oxide_fold::fold                                                 |
       |   --> [enable_dce] oxide_dce::dce                                  |
       |   --> [enable_regalloc, !const_overflow]                           |
       |         CFG + liveness -> dce_precise -> regalloc -> encode_call_  |
       |         window (recomputing CFG/liveness as needed)                |
       |   --> oxide_ir::lower::lower_owned                                 |
       |   --> flatten_submodules                                           |
       +--------------------------------+------------------------------------+
                                        |
                                        v
                           CompiledModule (oxide_bytecode)
                                        |
                     +------------------+--------------------+
                     |                                       |
             CodeForge (LRU, source hash key)        Engine / VmPool
             enabled for script compilation          (Arc<KernelCore>)
                                                             |
                                                             v
                  +---------------------------------------------------------+
                  | Vm (per execution, borrowed from VmPool or standalone)  |
                  |  regs[256]: 0..=253 args/values, 254 this, 255 new.target|
                  |  Realm: KernelSession + SessionGc + symbols + prototypes |
                  +----------------------------+----------------------------+
                                               |
          oxide_builtins native functions <----+----> VmHost implementation
          (generic over H: VmHost)                  (on Vm)
                                               |
                                               v
                                  JsValue completion value or error

Entry points:
  oxide_cli (oxide)       -> Engine -> compiler/code cache/pool -> Vm
  oxide_cli server        -> worker threads, each with its own VmPool
  oxide_test262 runner    -> Engine per worker -> same compile/run stack
```

## Workspace layers and dependency direction

[generated/deps.md](./generated/deps.md) is the authoritative dependency reference. It lists all 21 crates, direct internal normal dependencies, reverse dependencies, internal dev-dependencies, and the 0-based longest-path layer for each crate. The layers run from foundations at layer 0 (`oxide_bytecode`, `oxide_log`, `oxide_net`, `oxide_parser`) through `oxide_ir`, `oxide_code_cache`, and `oxide_types` at layer 1, `oxide_cfg` and `oxide_kernel` at layer 2, `oxide_liveness` and `oxide_runtime_api` at layer 3, optimization and built-in crates at layer 4, `oxide_compiler` and `oxide_vm` at layer 5, `oxide_engine` at layer 6, and entry crates `oxide_cli` and `oxide_test262` at layer 7.

Dependency direction rules verified by the manifests and dependency checks:

- `oxide_builtins` does not depend on `oxide_vm` as a normal dependency; `oxide_runtime_api` is the abstraction seam and `oxide_vm` appears only in `oxide_builtins` dev-dependencies.
- `oxide_cfg`, `oxide_liveness`, `oxide_dce`, and `oxide_regalloc` have no normal dependency on `oxide_vm`. They operate on `oxide_ir` and pass outputs and are reusable test-wise against a VM only as dev-dependencies.
- `oxide_ir` depends on `oxide_bytecode` and `oxide_log`, never on `oxide_emit`; the IR crate stays below emission.
- `oxide_types` remains foundational: its only internal normal dependency is the layer-0 `oxide_log` crate.
- `oxide_compiler` is the only crate that sequences the optimization passes; the pass crates do not orchestrate one another.
- `oxide_engine` sits above the compiler and VM and below the entry crates; `oxide_cli` and `oxide_test262` are top-level entry crates with no reverse normal dependents.

## Compilation pipeline

`Compiler::compile` and `Compiler::compile_module` both feed an `IRFunction` into `Compiler::compile_ir`, which runs the following stages in order:

1. **Parse.** `oxide_parser` parses source into an `oxc` AST `Program` allocated in an `Allocator`. `with_parse_allocator` provides a reusable thread-local bump allocator whose lifetime bounds the AST; parse errors are returned as `Vec<OxideError>`.
2. **Emit.** `oxide_emit::Emitter` lowers `Program` to `IRFunction`. `emit_program` handles scripts and carries flags for REPL persistence (`repl_persist`), eval-script global declaration semantics, and eval environment/with-chain forms. `emit_program_module` handles ES modules, loading dependencies through `ModuleSourceLoader` and recording relative module structure. The IR carries instructions, labels, constants, parameter layout, built-in register bindings, upvalue captures, function metadata, and nested functions.
3. **Constant folding.** `oxide_fold::fold` always runs, recursively over the function and its nested functions. It performs forward constant propagation and rewrites instructions in place into constant loads or moves; it does not delete instructions or remap labels. Downstream DCE rebuilds the CFG on the rewritten stream.
4. **Conservative DCE.** When `enable_dce` is set, `oxide_dce::dce` computes block reachability, iteratively removes instructions whose results are unused, and compacts the instruction stream. When it removes nothing it returns the CFG it built so the next stage can reuse it; otherwise the CFG must be rebuilt.
5. **Optional liveness, precise DCE, register allocation, and call-window encoding.** When `enable_regalloc` is set and `const_overflow` is false, the compiler obtains a CFG (reusing the DCE result when valid), computes `oxide_liveness::liveness`, and runs `oxide_dce::dce_precise` to delete dead instructions and dead local stores. If precise DCE changes the function, the compiler rebuilds the CFG and recomputes liveness; otherwise it reuses them. `oxide_regalloc::alloc` colors the interference graph, splits and inserts spills, rewrites virtual registers to physical registers, updates metadata, and processes nested functions with their own allocations. Because rewriting invalidates liveness, the compiler rebuilds the CFG and liveness once more and calls `oxide_regalloc::encode_call_window` to encode the live upper bound at call sites.
6. **Lower.** `oxide_ir::lower::lower_owned` converts the optimized IR into a `CompiledModule` containing bytecode, constants, register-window metadata, built-in bindings, nested `sub_modules`, and flags. Lowering returns a `String` error if the function cannot be encoded, including constant-pool overflow.
7. **Flatten.** `oxide_compiler::flatten::flatten_submodules` assigns each submodule a global DFS preorder `flat_id` and rewrites `CREATE_CLOSURE` operands to those ids so closures can be resolved through a flat table regardless of their defining module. For async modules with top-level await it inserts a placeholder slot at table index 0 and rehomes the entry module to index 1.

The three compilation paths differ in orchestration and caching:

- **Script compilation.** `Compiler::compile` takes a script `Program` from `parse`. `Engine::compile`/`Engine::compile_with` parse with `parse`, compute `compiled_module_cache_key(source)`, and use `KernelCore::code_forge()` so repeated source strings share one `Arc<CompiledModule>`. `Compiler::with_dce`, `with_regalloc`, `with_repl_persist`, and eval-script builder methods select the flags above.
- **Module compilation.** `Compiler::compile_module` takes a `Program` from `parse_module`, passes `module_path` and a `ModuleSourceLoader` to `emit_program_module`, and sets `is_es_module = true`. `Engine::compile_module_source` wraps this with `FileModuleLoader` and does not use `CodeForge`, because resolved relative paths make the output path-dependent rather than a function of source text alone.
- **Dynamic compilation service.** `oxide_runtime_api::CompilerService` exposes `compile_script`, `compile_eval_script`, and `compile_module` to the VM for `Function`, `eval`, and `$262.evalScript`. `oxide_compiler::DefaultCompilerService` implements these methods by parsing with the thread-local parse allocator and invoking `Compiler`; a standalone `Vm` starts with a no-op service that returns errors until a service is injected. `Engine` and `VmPool` inject `DefaultCompilerService`.

## Runtime model

### Engine and VM ownership

`oxide_engine::Engine` owns an `Arc<KernelCore>` and an `Arc<VmPool>`. `Engine::new` creates the kernel from a `KernelConfig`, initializes the pool with the configured minimum and maximum pool sizes, and every execution borrows a VM from that pool or constructs a standalone VM through `new_vm`. `Engine::eval` compiles source, spawns a `VmGuard`, runs the module, and returns the completion value. `Engine::compile_with` accepts a caller-built `Compiler` so flags such as `no_dce` and `no_regalloc` can be applied without bypassing the cache path.

### KernelCore and KernelSession

`oxide_kernel::KernelCore` holds immutable kernel configuration, the four shared forges (`PermInterner`, `ShapeForge`, `CodeForge`, `PropForge`), an `active_vms` guard counter, a realm-id counter, and shared-buffer size accounting. Its configuration includes pool size bounds, cache capacity, execution limits (`max_steps`, `max_call_depth`), GC threshold, and log levels. `KernelCore::new` initializes the logging subsystem. `sweep_runner_forges` clears transient shape/property state only when no VMs are live, and `should_rebuild_perm` reports when an embedding host should rebuild the whole kernel rather than growing the interner without bound.

`oxide_kernel::KernelSession` holds per-session mutable state: the `BuiltinWorld`, `global_object`, `global_lexical` mirror, and a `BuiltinSnapshot`. `KernelSession::selective_reset` compares the current generation of globals and built-in families against the snapshot (`BuiltinDirtySet`) and rebuilds only dirty objects and families, leaving clean built-in object identities in place. `Vm::full_reset` uses this selective path, rebinds built-in slots on the global object, reinitializes intrinsic prototypes, clears execution state, and records a fresh snapshot.

### Value, object model, and memory abstractions

`oxide_types` defines the shared value and object model. `JsValue` is a copyable 64-bit NaN-boxed word holding ordinary doubles, tagged primitives, symbols, BigInts, strings, and object pointers. `JsObject` has a fixed header with shape id, flags, type tag, prototype value, and generation, with property vectors and native payloads stored behind heap pointers. Shapes form parent-linked hidden classes keyed by interned property-name ids from `PermInterner`; `ShapeForge` interns transitions and `PropForge` caches per-shape property templates. `oxide_types::mem::Epoch` wraps a bump arena with an epoch id; `reset` swaps in a fresh arena and increments the id so stale pointers can be detected in debug builds. `P<T>` is an `Arc`-backed persistent pointer used for session-owned globals and intrinsic prototypes that must remain valid across resets.

### Session GC and safe points

`oxide_vm::session_gc::SessionGc` is an in-place mark-sweep collector for session objects and session strings allocated by a VM. It marks from VM roots, sweeps dead entries without moving survivors, and maintains counters for collections, scanned/live/dead objects, freed bytes, and collection duration. Collection is triggered by thresholds and may also be requested explicitly. Dispatch-loop collection checks run only at instruction boundaries of the top-level dispatch when `native_call_depth == 0`, keeping built-in native frames from holding uncleared raw pointers during a sweep; explicit collection paths also run only outside active native/dispatch frames. `SessionGc` accounts for object heap data and consults native payload edge and size hooks so built-in state is traced and freed with its owning object.

### VM execution and sessions

`oxide_vm::Vm` executes a `CompiledModule` through a dispatch loop over `oxide_bytecode::Instr` values. A `Realm` per VM combines the VM's `KernelSession`, session GC bookkeeping, realm symbols, and intrinsic prototype slots; `Vm` owns the register file, call frames, operand/spill stacks, active bytecode table, promise microtask queue, and dynamic compiler service handle. `Vm::run` loads the module, clears prior execution state, installs the module's flattened table generation, initializes registers and built-in mirror slots, dispatches top-level bytecode, drains microtasks, and returns `Result<JsValue, String>`. `Vm::run_tla` follows the same load path but drives top-level-await modules as synthetic async functions. Suspendable functions save `SuspendedFrame` snapshots across generator and async suspension, and `Realm`/`Vm` state keeps suspended frames as GC roots.

### Built-ins and VmHost

`oxide_builtins` implements the ECMAScript standard library as Rust modules (for example `object`, `array`, `string`, `regexp`, `promise`, `proxy`, `reflect`, `typed_array`, `atomics`, `intl`, and `temporal`). Each native function is generic over `H: oxide_runtime_api::VmHost` and returns a `NativeResult` (a normal value, a thrown JavaScript value, or a tail call). `Vm` implements `VmHost`, exposing allocation, string creation, property access, species/constructor helpers, promise and job-queue operations, module/eval state, and realm queries. `oxide_runtime_api::coercion` provides the shared `to_number`, `to_string`, `to_boolean`, equality, and comparison implementations used by built-ins, the VM, and constant folding. `oxide_vm::bindings` installs built-in objects and methods onto each session's global object and rebinds them after selective reset; `oxide_vm::test262_host` adds the minimal `$262` host object.

### VM pool lifecycle

`oxide_vm::VmPool` owns a queue of available VMs, a maximum size, a shared `Arc<KernelCore>`, a fixed `Arc<dyn CompilerService>`, and optional shared `PoolCounters`. `VmPool::spawn` returns a `VmGuard` that exclusively borrows a VM; when the pool is at capacity, spawn waits for a return with a timeout fallback to growth. Dropping a `VmGuard` either calls `Vm::full_reset` and returns the VM to the available queue, or discards a dirty or panicking VM and replaces it. `collect_idle_gc` forces session GC on idle pooled VMs and is used by CLI server forge queries.

## Entry points

### CLI and REPL

`oxide_cli` builds the `oxide` binary from `crates/oxide_cli/src/main.rs`. With no subcommand it starts an interactive REPL that uses persistent compilation and a persistent VM; REPL persistence makes top-level `let` and `const` bindings observable on the global object. Subcommands are `eval` (with optional instruction trace), `run` (file, repeat count, trace), `compile` (expression or file, with `--no-dce` and `--no-regalloc`), `bench` (modes `js`, `rust`, and `leak`, with filtering, warmup, iterations, baseline update, and instruction sampling options), and `server`. `test` is a placeholder that reports not implemented. The global `--profile` flag prints counter snapshots such as GC statistics, inline-cache hits and misses, session heap accounting, and instruction count when enabled. Execution failures are printed and mapped to a nonzero `ExitCode`. The `oxide_cli` library target exposes `format_js_value` and the `server` module for integration tests and the server implementation.

### Persistent server

`oxide server` manages a long-running process that reuses warmed VM pools. `oxide_cli::server::server::run_server` starts the persistent daemon form, while `run_server_rm` implements independent `--rm` mode with a unique socket path, no sidecar file, and an idle timeout. The server listens through `oxide_net::Endpoint` on a Unix socket or TCP endpoint and exchanges NDJSON frames whose `ServerRequest` and `ServerResponse` enums are tagged by `type`. Protocol parsing in `protocol.rs` limits frames to `MAX_FRAME_BYTES` (1 MiB) and converts malformed JSON, unknown types, malformed payloads, empty frames, and oversized frames into `ProtocolError` values that are returned as error response frames rather than panics. Worker threads are spawned by `spawn_workers`: each worker builds and owns a `VmPool` on its own thread, all workers share one `Arc<KernelCore>` so compiled modules and shape/interner tables are reused across workers, and each worker has a bounded task channel receiving eval and forge-query tasks. `sidecar.rs` writes a single-line JSON identity record (process id, endpoint, version, timing, token) for control clients and liveness checks; `watchdog` runs a foreground supervisor that restarts a crashed server under a bounded crash budget. The CLI server subcommands cover start (persistent or `--rm`), stop, status, health, info, version, cleanup, restart, log, forge, and watchdog.

### test262 runner

`oxide_test262` builds the `test262-runner` binary from `crates/oxide_test262/src/main.rs`. It discovers test files from the test262 corpus, loads embedded harness sources and prepares cached harness prefixes/modules, compiles and executes each test through `Engine`, and classifies each result as pass, fail, or skip via `judge.rs`. The default path runs a pool of worker threads; each worker builds its own `Engine` because kernel/session state holds raw pointers and is not `Send`. Runner engines use `KernelConfig::minimal()` with overrides: `max_steps = Some(50_000_000)`, `max_call_depth = 256`, `min_pool_size = 0`, and `max_pool_size = Some(1)`. Step-limit failures are treated as skips unless `--no-skip` is set. Additional execution modes are `--supervise` (child-process windows with per-test timeout and resume after failure), `--safe` (parallel worker child processes communicating over a Unix socket with the shard frame protocol for crash isolation), remote shard `--worker`/`--remote-supervise` modes, and chunked child execution selected by environment variables. To respect the 512-realm limit, `test262-runner` rebuilds its `KernelCore` and engines every `OXIDE_TEST262_KERNEL_BATCH` tests, defaulting to 256 and clamping to `MAX_KERNEL_BATCH` (512).

## Cross-module contracts and error boundaries

- **Frontend to compiler.** `oxide_parser` returns `Program` borrowing the caller allocator and `Vec<OxideError>` on failure. `oxide_compiler::DefaultCompilerService` and `oxide_engine::Engine` convert parse errors into a single `String` by joining error messages with newlines. `oxide_emit` consumes the `Program` and returns `Result<IRFunction, String>`; `oxide_ir` defines the IR instruction, operand, and contract types shared by all passes.
- **Compiler passes.** Pass crates communicate through `IRFunction` and pass-output views (`oxide_cfg::Cfg`, `oxide_liveness::LiveInfo`, `oxide_regalloc::AllocMap`). `oxide_compiler::Compiler::compile_ir` owns their order and reuse rules. Any pass failure is a `String`, including register-allocation and lowering failures; no pass calls the VM.
- **Bytecode ABI.** `oxide_bytecode::CompiledModule`, `Constant`, `UpvalueCapture`, `Instr`, and `OpCode` are the handoff from compiler to VM. `flatten_submodules` rewrites `CREATE_CLOSURE` operands to `flat_id` values in the module tree. `oxide_types` also exports the binding sentinels `MODULE_NAMESPACE_BINDING` and `MODULE_SOURCE_BINDING`, which the module emitter uses for stable namespace and source-phase re-export identities.
- **Runtime kernel and VM.** `oxide_kernel` builds and selectively rebuilds `BuiltinWorld` and session state without depending on `oxide_vm`. `oxide_vm::bindings` installs and rebinds built-ins onto the session global object. `JsObject` exposes heap-data release and generation tracking used by session teardown, reset, and GC. The `VmPool` contract requires callers to return VMs through `VmGuard`; `Vm::full_reset` is the reuse boundary that guarantees isolation between borrowed executions.
- **Built-ins and VM.** All access from native built-ins to the engine passes through `VmHost`; `NativeResult` distinguishes success, a thrown `JsValue`, and a tail call. This keeps `oxide_builtins` generic and prevents a crate cycle with `oxide_vm`. `oxide_runtime_api::CompilerService` is the corresponding decoupling seam for dynamic compilation; a VM without an injected service returns an error from dynamic compilation paths.
- **Execution results.** `Vm::run` and `Vm::run_tla` return `Result<JsValue, String>`; uncaught JavaScript exceptions unwind to an error message string. `Engine::eval` returns that string directly, CLI commands print it and map failure to an exit code, server workers convert it to an error response frame, and the test262 runner classifies it as fail or skip.
- **Server protocol.** `oxide_cli::server::protocol` treats each input line independently: a malformed or oversized frame yields `ProtocolError`, which `to_error_frame` turns into an error response; valid requests are routed to a worker and answered with a tagged `ServerResponse`. No malformed frame path is expected to panic. `Vm::full_reset` and the server worker lifecycle are the isolation boundary between requests and between restarted server processes.
- **Logging.** `oxide_log` provides initialization, level filtering per subsystem, and `OXIDE_LOG` environment overrides; `KernelCore::new` configures it from `KernelConfig::log_levels` and optional log file output. Other crates emit through subsystem macros and do not own global subscriber setup.

## Repository layout

```text
OxideJS/
├── Cargo.toml                  # workspace manifest, 21 members, shared profiles and lints
├── Cargo.lock
├── crates/                     # 21 workspace crates
│   ├── oxide_parser/           # oxc-based AST frontend
│   ├── oxide_compiler/         # pipeline orchestration
│   ├── oxide_emit/             # AST -> IR
│   ├── oxide_ir/               # IR, contract, lowering
│   ├── oxide_fold/ oxide_cfg/ oxide_liveness/ oxide_dce/ oxide_regalloc/
│   ├── oxide_bytecode/ oxide_types/ oxide_code_cache/ oxide_kernel/
│   ├── oxide_runtime_api/ oxide_builtins/ oxide_vm/ oxide_engine/
│   ├── oxide_log/ oxide_net/
│   ├── oxide_cli/              # oxide binary and server library
│   └── oxide_test262/          # test262-runner binary
├── docs/
│   ├── GLOSSARY.md             # shared terminology
│   ├── architecture/           # this overview, crate index, and generated/deps.md
│   ├── spec/                   # protocol contracts such as server-protocol.md
│   ├── adr/                    # architecture decision records
│   └── generated/              # generated benchmark and test262 reports
├── tests/
│   ├── stress/                 # JavaScript benchmark workloads
│   └── test262/                # test262 corpus and harness
├── benchmark/                  # benchmark tooling and scripts
├── scripts/                    # repository maintenance scripts
├── third_party/                # patched regress source and tzdb data
├── benchmark_baseline.json     # persisted benchmark baseline
└── rust-toolchain.toml / rustfmt.toml / deny.toml
```
