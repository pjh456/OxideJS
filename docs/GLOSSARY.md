# Glossary

Terms used throughout OxideJS documentation. OxideJS is a Rust workspace for a JavaScript engine, organized into crates for parsing, compilation, runtime, built-ins, CLI access, and conformance testing. Definitions describe the behavior of the types and pipelines in this repository.

## Project and pipeline

- **OxideJS**: the Rust JavaScript engine workspace defined by the root `Cargo.toml`. It exposes the `oxide` CLI and the `test262-runner` binary, and organizes engine functionality into 21 crates under `crates/`.
- **Engine**: `oxide_engine::Engine`, the compile-and-run convenience layer. It owns an `Arc<KernelCore>` and an `Arc<VmPool>` and provides `compile`, `eval`, `spawn`, and `new_vm`. Module compilation does not use the code cache.
- **Parser**: the parsing entry point in `oxide_parser`, a thin wrapper over `oxc_parser`. `parse` selects the source type from syntax, while `parse_module` forces module grammar.
- **Program**: the AST root produced by the parser, using the `oxc_ast` node types. It is allocated in the caller's `Allocator` and remains valid only for that allocator's lifetime.
- **Emitter**: `oxide_emit::Emitter`, which lowers a `Program` into an `IRFunction`. `emit_program` handles scripts and `emit_program_module` handles ES modules with dependency loading.
- **Compiler**: `oxide_compiler::Compiler`, which orchestrates emit, constant folding, optional optimization passes, lowering, and submodule flattening. Its flags control DCE, register allocation, REPL persistence, and eval-script forms.
- **Lowering**: the step that converts IR into bytecode. `oxide_ir::lower` produces the `CompiledModule` consumed by the VM.
- **Flattening**: `flatten_submodules`, the final compiler pass that assigns a global DFS preorder `flat_id` to every submodule and rewrites each `CREATE_CLOSURE` operand to that id.
- **Compilation pipeline**: the ordered path from source text to executable module: parse, emit to IR, fold constants, optionally run DCE, CFG, liveness, precise DCE, register allocation, and call-window encoding, then lower to bytecode and flatten submodules.

## Compilation and IR

- **IR**: intermediate representation in `oxide_ir`, positioned between the AST and bytecode. An `IRFunction` combines code, constants, parameter layout, built-in bindings, closure captures, function metadata, and nested functions.
- **Virtual register (vreg)**: an IR register operand before register allocation. After allocation, ordinary registers are physical numbers at most 253; physical slot 254 is represented semantically as `This`, slot 255 as `NewTarget`.
- **Constant pool**: the per-function list of immutable compile-time values in an `IRFunction` and its lowered `CompiledModule`. Entries are numbers, integers, BigInts, strings, booleans, null, or undefined.
- **Constant folding**: `oxide_fold::fold`, which performs forward constant propagation and in-place rewriting on IR functions and their nested functions. It does not delete instructions or remap labels.
- **CFG**: control-flow graph produced by `oxide_cfg::build_cfg`. A `Cfg` stores basic blocks as instruction index ranges, predecessor and successor edges, and an entry plus an exit sentinel.
- **Basic block**: one node of a CFG, represented by a range into `IRFunction.insts` without copying instructions. Edges are classified as jump, fallthrough, or exception.
- **Liveness**: analysis in `oxide_liveness` producing `LiveInfo`. It computes block-level live-in and live-out sets to a fixed point, then per-instruction live-before and live-after bitsets using the def/use contract.
- **DCE**: dead code elimination in `oxide_dce`. Conservative `dce` removes unreachable blocks, iteratively deletes dead instructions by use counts until a fixed point, and rebuilds the instruction stream compactly.
- **Precise DCE**: `oxide_dce::dce_precise`, the liveness-driven second pass that deletes dead instructions and local dead `STORE_VAR` writes. Zero-deletion cases reuse the existing CFG and live sets.
- **Register allocation**: `oxide_regalloc::alloc`, which colors an interference graph, splits spill intervals, rewrites virtual registers to physical registers, inserts spills and moves, and updates metadata. Failure to allocate returns a `RangeError` message.
- **Call window**: the caller register range saved across a call. `encode_call_window` encodes the live upper bound into call instructions so a frame saves only the needed prefix; functions with `try` or generator/async bodies keep the full window.
- **Bytecode**: the instruction encoding shared by compiler and VM in `oxide_bytecode`. An `Instr` is a 4-byte instruction with opcode, `rd`, `a`, and `b` fields; immediate and offset values reuse operands, and some opcodes carry extension words.
- **CompiledModule**: the compiler output for one function or top-level script. It contains bytecode, constants, register-window metadata, built-in register bindings, nested `sub_modules`, function flags, upvalue captures, and a flattened module id.

## Runtime and memory

- **Register-based VM**: `oxide_vm::Vm`, which executes bytecode using a 256-entry `JsValue` register file. By convention, slot 254 carries `this`, slot 255 carries `new.target`, and the normal argument window lies in slots 0 through 253.
- **Runtime realm**: `oxide_vm::realm::Realm`, the per-VM combination of a `KernelSession`, session GC bookkeeping, per-realm symbols, and built-in prototype slots. The shared `KernelCore` remains on the VM outside the realm.
- **KernelCore**: the immutable state shared by all VMs of a kernel. It holds the four shared forges (`PermInterner`, `ShapeForge`, `CodeForge`, `PropForge`) and configuration; its tables are append-only during normal operation, and a host rebuild requires no live VMs.
- **KernelSession**: the mutable per-session state: a `BuiltinWorld`, the global object, a global lexical mirror, and a `BuiltinSnapshot`. It supports full reset or selective rebuild of only the polluted built-in families.
- **PermInterner**: the shared append-only key interner. Property and method names receive stable `u32` ids used by shapes and inline caches; runtime string values are ordinary heap strings rather than interned keys.
- **CodeForge**: the shared LRU cache of `Arc<CompiledModule>` keyed by a caller-supplied 64-bit module hash. Its capacity is `KernelConfig::max_cached_modules`; debug builds recompile on a hit to detect hash collisions.
- **VmPool**: a thread-safe pool of reusable `Vm` instances that share one `KernelCore`. It warms `min_pool_size` VMs, bounds growth with `max_pool_size`, and avoids rebuilding kernel shared state for each execution.
- **VmGuard**: the RAII handle returned by a pool borrow. Dropping it returns a clean VM after `full_reset`, or discards a dirty VM and lets the pool create a replacement.
- **Epoch arena**: `oxide_types::mem::Epoch`, a wrapper around a `bumpalo::Bump` for run-scoped bump allocation. `reset` swaps in a fresh arena and increments the epoch id to help detect stale pointers.
- **Persistent pointer (`P`)**: `oxide_types::mem::P<T>`, a transparent `Arc` wrapper for values that must survive an `Epoch::reset()`.
- **Session GC**: `oxide_vm::session_gc::SessionGc`, an in-place mark-sweep collector for session-allocated objects and strings. It marks from VM roots and sweeps without moving survivors, so live object addresses stay stable.
- **GC safe point**: a point where session GC may run. A full collection runs at a top-level dispatch boundary only when `native_call_depth == 0`, so no built-in call holds uncleared local pointers.
- **Suspension frame (`SuspendedFrame`)**: the saved execution-core snapshot used by generators and async functions. It carries registers, program counter, bytecode, call frame, stacks, iterators, and pending exception or completion state across suspension and resumption.

## Objects and properties

- **JsValue**: the uniform ECMAScript value type, a copyable 64-bit word used in registers, stack values, and object property storage.
- **NaN-boxing**: the encoding scheme behind `JsValue`. Ordinary doubles keep their IEEE-754 bit pattern; other types use a quiet-NaN prefix plus a 3-bit tag and payload, with objects, strings, and BigInts stored as 48-bit pointers.
- **JsObject**: the ordinary or exotic JavaScript object representation. Its fixed header holds a 24-bit shape id, object flags, type tag, prototype value, and generation, while property vectors and native payloads live behind heap pointers.
- **Shape**: a hidden class node describing one structural property step. Each node records its id, parent shape, interned property-name index, and depth; structurally equal objects share the same shape chain from `EMPTY_SHAPE_ID`.
- **ShapeForge**: the concurrent cross-VM shape store. It hash-conses `(parent_shape, property_name)` transitions into shape ids, caches shape-to-slot lookups, and supports clearing transient shapes only at a boundary with no live VMs.
- **Prop**: the property-layout side of the shared kernel, used in `PropForge` and `PropTemplate`. There is no standalone `Prop` runtime type; a property template records the slot position of one property for one shape, plus a generation for versioned updates.
- **PropForge**: the shared per-shape property-template cache. Inline-cache and property-write paths query it for slot positions instead of walking the shape parent chain on every access.
- **PropAttributes**: the compact descriptor flags for a property: writable, enumerable, and configurable. `PropMetaEntry` additionally stores accessor state, getter and setter values, and a hole marker.
- **Inline cache (IC)**: per-instruction property-access cache stored in extension words after an IC opcode. Each site has four FIFO slots holding packed shape id and prototype depth plus a slot index; a hit reads or writes directly, while a miss resolves and writes back the new entry.
- **IC hit and miss**: an IC hit occurs when the receiver's shape matches a cached slot and the access completes without property resolution. A miss performs ordinary lookup and then records the resolved entry; both counts feed profiling and benchmarks.

## Built-ins and host interfaces

- **BuiltinWorld**: the per-session owner of built-in objects, including prototypes, constructors, global singletons such as `Math` and `JSON`, and stub families. Each session has its own world so built-in objects are isolated between sessions.
- **BuiltinId**: the enumeration identifying built-in objects and their storage slots in a `BuiltinWorld`. `BuiltinSnapshot` captures their generations, and `BuiltinDirtySet` records which built-in families were modified.
- **Selective built-in reset**: the rebuild path that compares a session's `BuiltinWorld` against its `BuiltinSnapshot` and reconstructs only dirty built-in families while preserving clean object identities.
- **VmHost**: the trait in `oxide_runtime_api` that exposes VM capabilities to built-ins. Built-in modules are generic over `H: VmHost`, and `Vm` implements the trait so the built-ins crate does not depend on the VM crate.
- **Native function**: a built-in or host-provided function implemented in Rust and bound into `BuiltinWorld`. Its return type is `NativeResult`, which represents success, a thrown value, or a tail call.
- **Coercion family**: shared ECMAScript conversion operations in `oxide_runtime_api`, including fast and full paths for number/string conversion and equality helpers. Built-ins and the VM use the same implementation.
- **CompilerService**: the trait through which a VM compiles dynamic scripts, eval scripts, and modules. Production VMs receive a default service; the default on a standalone VM is a no-op stub until injected.
- **`$262` host object**: the test262 host support object implemented by `oxide_vm::test262_host`, exposing host hooks used by conformance tests and eval/import helpers.

## Testing and benchmarking

- **Stress tests**: JavaScript benchmark workloads under `tests/stress/`, executed by the `js` benchmark mode and filtered by case name.
- **test262**: the TC39 ECMAScript conformance suite stored under `tests/test262/` and used to measure language and built-in compatibility.
- **test262 runner**: the `oxide_test262` binary (`test262-runner`). It discovers test files, prepends harness sources, compiles and runs each test, and classifies results as pass, fail, or skip.
- **Harness**: the test262 support scripts embedded at compile time in the runner and prepended to tests according to their `includes` metadata. Compilation artifacts for harness prefixes are cached per worker.
- **Supervised mode**: a test262 execution mode that runs test windows in supervised child processes with per-test timeouts and automatic resume after failures.
- **Safe mode**: a test262 parallel mode where workers are child processes with crash isolation and Unix-socket IPC, reusing the shard frame protocol.
- **Kernel batch**: the number of tests run by a test262 worker before rebuilding its `KernelCore` and engine, defaulting to 256 and clamped to the realm limit of 512.
- **Benchmark mode**: the `oxide bench` mode selector: `js` runs stress workloads, `rust` delegates to Cargo benchmarks in `oxide_vm`, and `leak` runs memory and leak checks.
- **Benchmark baseline**: the persisted array of `MetricCollection` records in `benchmark_baseline.json`, used as a regression anchor and regenerated with `--update-baseline`.
- **Deterministic benchmark columns**: zero-tolerance columns expected to be identical across runs: instruction count, session heap accounts, peak and retained memory, GC counts and scanned objects, and inline-cache hits and misses. Any change is a regression signal.
- **Wall-time columns**: informational timing columns for wall, execution, compilation, and GC collection time. They use a 0.50 baseline tolerance and do not affect the exit code in baseline comparison.
- **Profile flag**: the global `--profile` CLI flag that prints a read-only snapshot of counters such as GC statistics, IC hits and misses, session heap accounts, and instruction count.

## CLI and server

- **`oxide` CLI**: the main binary from `oxide_cli`. Its subcommands include `eval`, `run`, `compile`, `bench`, `server`, and a placeholder `test`; starting it with no subcommand opens the REPL.
- **REPL**: the interactive loop using persistent compilation and a persistent VM. REPL persistence makes top-level `let` and `const` bindings observable on the global object.
- **Persistent server**: the long-running `oxide server` process that reuses warmed VM pools and accepts NDJSON requests over a Unix socket or TCP endpoint.
- **Server worker**: one of the fixed worker threads in a persistent server. Each worker owns its own `VmPool` and processes eval and forge-query tasks routed to it through message channels.
- **Sidecar**: the single-line JSON identity file written by a persistent server. It records process identity, endpoint, version, timing, and authentication token for clients and liveness checks.
- **NDJSON protocol**: the server frame format: one JSON object per line, requests and responses tagged by `type`, with a maximum frame size. Malformed frames receive error responses rather than panics.
- **Independent (`--rm`) server**: a standalone server mode using a unique socket path, no sidecar file, no handover protocol, and an idle timeout that exits the process after inactivity or disconnect.
- **Forge query**: the server request that reports or acts on the four shared forges: code cache size, shape table, string intern table, and property templates. Actions include full GC, cache clearing, and pure string lookup.
- **Watchdog**: the foreground `oxide server watchdog` process that starts and monitors a server, applies a crash budget in a time window, and restarts the server after a crash.
