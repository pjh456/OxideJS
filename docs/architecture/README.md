# Architecture Documentation

OxideJS is a Rust workspace of 46 crates that implements a JavaScript engine: an oxc-based parser, an AST-to-IR compiler with analysis and optimization passes, a shared bytecode protocol, a register-based virtual machine, a cross-VM runtime kernel, native ECMAScript built-ins, a CLI with a persistent server, and a test262 runner. This directory documents the architecture as one system: how the crates fit together, which contracts cross crate boundaries, and where each piece lives.

## How to read this

1. Start with [overview.md](./overview.md). It defines the system scope, the invariants enforced by the code, the compile/run pipeline, the runtime sharing model, the entry points, and the cross-crate contracts.
2. Check [generated/deps.md](./generated/deps.md) for the current workspace dependency table and layer numbers. That page is derived from the Cargo manifests and is the reference for dependency direction.
3. Read the crate documents below in the order that matches the pipeline or the layer you are changing. The shared foundations and frontend crates explain the data contracts first; the runtime and entry crates build on them.
4. Use [GLOSSARY.md](../GLOSSARY.md) for canonical definitions of terms such as `Program`, `IRFunction`, `CompiledModule`, `KernelCore`, `KernelSession`, `VmPool`, and `VmHost`.
5. To trace a claim in these documents, open the named crate under `crates/<crate>/src/` and search for the cited type, trait, or function. The documents cite symbols and source paths rather than line numbers so references stay stable as files change.

## Documentation map

- [overview.md](./overview.md): system boundaries, system-wide invariants, pipeline and runtime diagrams, entry-point boundaries, failure boundaries, and repository layout.
- [generated/deps.md](./generated/deps.md): generated workspace crate dependency table, layer numbers, internal dev-dependencies, and dependency direction checks.
- `./<crate>.md`: one module document for each workspace crate, linked from the index below.
- [GLOSSARY.md](../GLOSSARY.md): shared terminology used throughout the architecture documents.

## Crate index

The layer column follows the longest-path layer calculation in [generated/deps.md](./generated/deps.md). The groups below are arranged as a reading path from foundations through the compilation pipeline to runtime and entry points.

### Shared foundations

| Crate | Layer | Document | Role |
|---|---:|---|---|
| `oxide_log` | 0 | [oxide_log.md](./oxide_log.md) | Unified logging initialization, subsystem filters, and runtime level control. |
| `oxide_net` | 0 | [oxide_net.md](./oxide_net.md) | Engine-independent Unix-socket and TCP transport wrappers (`Conn`, `Listener`, `Endpoint`). |
| `oxide_bytecode` | 0 | [oxide_bytecode.md](./oxide_bytecode.md) | Shared instruction encoding, opcode table, and `CompiledModule` ABI used by compiler and VM. |
| `oxide_types` | 1 | [oxide_types.md](./oxide_types.md) | Core value and object model: `JsValue`, `JsObject`, shapes, errors, persistent pointers, and epoch arena. |
| `oxide_code_cache` | 1 | [oxide_code_cache.md](./oxide_code_cache.md) | `CodeForge`, the LRU cache of compiled modules keyed by a caller-supplied module hash. |
| `oxide_diag` | 0 | [oxide_diag.md](./oxide_diag.md) | Typed compile-time error enum (`CompileError`) shared by emit, compiler, and runtime API boundaries. |
| `oxide_concurrency` | 0 | [oxide_concurrency.md](./oxide_concurrency.md) | Cross-thread message queues and shared byte buffers for `SharedArrayBuffer` storage. |

### Frontend and compilation pipeline

| Crate | Layer | Document | Role |
|---|---:|---|---|
| `oxide_parser` | 0 | [oxide_parser.md](./oxide_parser.md) | Parser entry over oxc that produces an AST `Program` and parse diagnostics. |
| `oxide_ir` | 1 | [oxide_ir.md](./oxide_ir.md) | `IRFunction` representation, the instruction def/use contract, and lowering to bytecode. |
| `oxide_emit` | 4 | [oxide_emit.md](./oxide_emit.md) | AST-to-IR emitter for scripts and ES modules, including module dependency loading hooks. |
| `oxide_fold` | 4 | [oxide_fold.md](./oxide_fold.md) | Constant propagation and folding pass over IR with in-place instruction rewrites. |
| `oxide_cfg` | 2 | [oxide_cfg.md](./oxide_cfg.md) | Basic-block partitioning and control-flow graph construction over IR. |
| `oxide_liveness` | 3 | [oxide_liveness.md](./oxide_liveness.md) | Block-level dataflow and per-instruction liveness analysis producing `LiveInfo`. |
| `oxide_dce` | 4 | [oxide_dce.md](./oxide_dce.md) | Conservative dead-code elimination and liveness-driven precise DCE. |
| `oxide_regalloc` | 4 | [oxide_regalloc.md](./oxide_regalloc.md) | Interference-graph register allocation, spill rewriting, and call-window encoding. |
| `oxide_compiler` | 5 | [oxide_compiler.md](./oxide_compiler.md) | `Compiler` pipeline orchestration, structural hashes, submodule flattening, and the default compilation service. |
| `oxide_compiler_api` | 2 | [oxide_compiler_api.md](./oxide_compiler_api.md) | Object-safe `CompilerService` and `ModuleSourceLoader` traits used by the VM without depending on the compiler crate. |
| `oxide_ecma_ops` | 2 | [oxide_ecma_ops.md](./oxide_ecma_ops.md) | Pure ECMA-262 coercion, equality, comparison, number formatting, and BigInt helpers over `oxide_types`. |

### Runtime, kernel, and built-ins

| Crate | Layer | Document | Role |
|---|---:|---|---|
| `oxide_kernel` | 2 | [oxide_kernel.md](./oxide_kernel.md) | Shared runtime kernel: `KernelConfig`, `KernelCore`, `KernelSession`, shared forges, and built-in world construction and rebuild. |
| `oxide_runtime_api` | 3 | [oxide_runtime_api.md](./oxide_runtime_api.md) | `VmHost` and `CompilerService` interfaces plus shared coercion helpers that decouple built-ins from the VM. |
| `oxide_builtins` | 9 | [oxide_builtins.md](./oxide_builtins.md) | ECMAScript built-in objects and native functions implemented generically over `VmHost`; the 12 domain subcrates live under `crates/oxide_builtins/` and share this document. |
| `oxide_async` | 9 | [oxide_async.md](./oxide_async.md) | Register-based VM body: dispatch, session GC, property/IC/proxy subsystems, Promise runtime, `VmPool`, and the `VmHost` implementation. |
| `oxide_props` | 10 | [oxide_props.md](./oxide_props.md) | Public-path shell that re-exports `oxide_async`. |
| `oxide_vm` | 11 | [oxide_vm.md](./oxide_vm.md) | Public-path shell for the VM: re-exports `oxide_props`, which re-exports `oxide_async`. |
| `oxide_host` | 12 | [oxide_host.md](./oxide_host.md) | Worker-thread runtime: worker event loop, message delivery, and Worker global bindings, injected by `oxide_engine` through the `host` feature. |
| `oxide_engine` | 13 | [oxide_engine.md](./oxide_engine.md) | `Engine`, the convenience layer that binds a shared `KernelCore`, a `VmPool`, compilation, and evaluation. |
| `oxide_heap` | 11 | [oxide_heap.md](./oxide_heap.md) | Session heap interface, GC state, mark-sweep collector, execution-state boxes, and native-box dispatch. |
| `oxide_test_harness` | 15 | [oxide_test_harness.md](./oxide_test_harness.md) | Shared test runner infrastructure: judgment, reporting, heartbeats, shard protocols, supervision, and `$262` host bindings. |
| `oxide_server` | 17 | [oxide_server.md](./oxide_server.md) | Persistent server subsystem: NDJSON control plane, sidecar identity, eval path, worker pool, and watchdog. |
| `oxide_bench` | 17 | [oxide_bench.md](./oxide_bench.md) | Benchmark subsystem: JS stress tests, Rust benchmark delegation, leak detection, and baseline regression reporting. |

### Entry points

| Crate | Layer | Document | Role |
|---|---:|---|---|
| `oxide_cli` | 14 | [oxide_cli.md](./oxide_cli.md) | The `oxide` binary (eval, run, compile, bench, REPL, persistent server) and the server library. |
| `oxide_test262` | 14 | [oxide_test262.md](./oxide_test262.md) | The `test262-runner` conformance runner with harness handling, parallel execution, and supervised and worker modes. |

## How to update these docs

- Keep each claim tied to code. Cite the crate, the source path under `crates/<crate>/src/`, and the type, trait, or function that establishes the behavior. Do not add line numbers, dates, or commit identifiers to the prose.
- Edit the module document for the crate whose behavior changes. Also update [overview.md](./overview.md) when a cross-crate pipeline order, runtime sharing rule, entry-point boundary, or failure contract changes.
- Regenerate [generated/deps.md](./generated/deps.md) from `Cargo.toml` and `crates/*/Cargo.toml` whenever workspace dependencies change. Treat the layer numbers and edge lists in that page as generated output, not hand-maintained text.
- Keep terminology consistent with [GLOSSARY.md](../GLOSSARY.md). If a crate changes its public role or entry symbols, update both its module document and the one-line role in the crate index above.
- Verify every link and every cited symbol against the current tree after refactors that rename crates, modules, files, or public interfaces. Remove or correct statements that no longer match the implementation rather than describing a desired future state.
