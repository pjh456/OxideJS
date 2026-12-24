# oxide_log — unified logging infrastructure for engine subsystems

`crates/oxide_log` (layer 0, no internal crate dependencies; depends on `tracing`, `tracing-subscriber`, and `tracing-appender`). See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and the shared terminology in [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities and boundaries

- Initializes the process-wide `tracing` subscriber once through `init`, routing formatted events to stderr, stdout, a daily rolling file, or an exact append-only file.
- Maintains independent per-subsystem log levels for `Vm`, `Ic`, `Kernel`, and `Builtins`, with runtime updates through `set_level` and startup overrides from the `OXIDE_LOG` environment variable.
- Supplies the `__log_event!` forwarding macro and a hidden `tracing` re-export so other crates define named logging macros without owning subscriber setup.
- Provides the subsystem target mapping used by both the macro pre-check and the subscriber filter layer.
- Formats events in compact form with ANSI disabled and a millisecond epoch timestamp (`MillisTime`), and exposes the `Level` type used by configuration and server log readers.
- Does not own per-crate named macros, log file path policy, or environment variable `OXIDE_LOG_FILE`. Callers such as `KernelCore::new`, `run_server`, and the test262 runner read `OXIDE_LOG_FILE` and choose an `Output` variant.
- Does not provide log querying or tailing; server log reading is implemented separately in `oxide_cli` using the `Level` enum and the emitted line layout.
- Depends on no engine crate; all engine crates sit above it in the workspace layering.

## Key entry points and types

- `crates/oxide_log/src/init.rs::init`: one-time global subscriber initialization, taking `&LogConfig`.
- `crates/oxide_log/src/init.rs::LogConfig` and `crates/oxide_log/src/init.rs::Output`: output target (`Stderr`, `Stdout`, `File(PathBuf)`, `FileExact(PathBuf)`) and `[Level; SUBSYSTEM_COUNT]` initial levels. `LogConfig::default()` selects stderr with every subsystem `Off`.
- `crates/oxide_log/src/init.rs::set_level`, `crates/oxide_log/src/init.rs::is_enabled`, and `crates/oxide_log/src/init.rs::get_subsystem`: runtime level update, pre-event gate used by logging macros, and the global filter accessor.
- `crates/oxide_log/src/level.rs::Level`: `repr(u8)` ordering `Off < Error < Warn < Info < Debug < Trace`; `as_tracing_level` maps levels to `tracing::Level`, with `Off` and `Error` both mapping to `ERROR`.
- `crates/oxide_log/src/subsystem.rs::SubsystemId`, `crates/oxide_log/src/subsystem.rs::SUBSYSTEM_COUNT`, and `crates/oxide_log/src/subsystem.rs::subsystem_of`: `repr(usize)` subsystem enum (`Vm = 0`, `Ic = 1`, `Kernel = 2`, `Builtins = 3`), array length `4`, and compile-time-evaluable target mapping.
- `crates/oxide_log/src/filter.rs::SubsystemFilter`: clonable `tracing` layer filter holding `Arc<[AtomicU8; SUBSYSTEM_COUNT]>` level slots and implementing `Filter<S>`.
- `crates/oxide_log/src/macros.rs::__log_event!`: `#[macro_export]` wrapper that gates on `is_enabled` before emitting a `tracing` event at the given target.
- `crates/oxide_log/src/subsystem.rs::parse_level` and `crates/oxide_log/src/subsystem.rs::apply_env_levels`: case-insensitive level parsing and `OXIDE_LOG` directive application.

The crate root `crates/oxide_log/src/lib.rs` re-exports `init`, `is_enabled`, `set_level`, `LogConfig`, `Output`, `Level`, `SubsystemId`, `SUBSYSTEM_COUNT`, and `SubsystemFilter`, and exposes `#[doc(hidden)] pub use tracing` for macro expansion.

## Internal data flow

1. Initialization in `init` runs inside `Once::call_once`. It creates a fresh `SubsystemFilter` with all levels `Off`, writes `LogConfig::levels` into indices 0 through 3, stores a clone of the filter in the global `SUBSYSTEM` `OnceLock`, and builds an `EnvFilter` from `OXIDE_LOG` with fallback `oxide=trace`.
2. `init` then calls `subsystem::apply_env_levels()`, which reads `OXIDE_LOG` again and applies recognized `target=level` directives through `set_level`, overriding the configured levels.
3. The subscriber is assembled as `Registry + EnvFilter + fmt::Layer` with `SubsystemFilter` attached. All layers disable ANSI and use `MillisTime`, formatting timestamps as `epoch_seconds.milliseconds`.
4. `Output::Stderr` and `Output::Stdout` attach one formatting layer to the chosen stream. `Output::File(dir)` creates a daily rolling `oxide.log` appender under `dir`, wraps it in `tracing_appender::non_blocking`, stores the `WorkerGuard` in the global `FILE_GUARD`, and attaches both a stderr layer and a file layer sharing the same filter through `Arc`. `Output::FileExact(path)` opens the file with create and append, writes synchronously without a worker guard, and attaches only the file layer.
5. Event emission starts in a crate macro that expands to `__log_event!`. The macro computes `const SUBSYSTEM_ID = subsystem_of(target)` at compile time, calls `is_enabled(SUBSYSTEM_ID, &level)`, and emits `tracing::event!` only when allowed.
6. The subscriber layer independently applies `SubsystemFilter::enabled`, mapping the event target through `subsystem_of`, reading the subsystem's current atomic level, and comparing the event level against that maximum.
7. Runtime `set_level` stores the new `Level` value into the shared atomic slot with `Relaxed` ordering. Both the macro pre-check and the subscriber layer observe the same slot immediately, so no subscriber rebuild is needed.
8. The subscriber layer's `is_enabled_for` maps the target, reads the subsystem maximum, and applies the level table directly: `Off` rejects everything, `Error` accepts only `ERROR`, `Warn` accepts `ERROR` and `WARN`, and similarly through `Info`, `Debug`, and `Trace`. The macro pre-check in `is_enabled` uses the same maximum-level comparison against `as_tracing_level`.
9. Every stream layer is built with `.with_ansi(false)`, `.with_timer(MillisTime)`, and `.compact()`. A `SubsystemFilter` clone shares its `Arc` level array, so all layers attached during `init` stay synchronized with later `set_level` calls.
10. `init` passes `OXIDE_LOG` to both `EnvFilter::try_from_env("OXIDE_LOG")` and `subsystem::apply_env_levels()`. An emitted event must therefore pass the `EnvFilter` target filter as well as the `SubsystemFilter` subsystem level gate.

## Contracts and invariants

- `init` is idempotent: the first call wins and later calls are ignored. Callers must initialize before expecting events to be emitted; before initialization `is_enabled` returns `false`, so logging macros drop events without panicking.
- Direct access through `get_subsystem`, and therefore `set_level`, panics before initialization because the global `SUBSYSTEM` `OnceLock` is unset.
- `SubsystemId` discriminant values are the indices into the filter's level array. The variant order, `SUBSYSTEM_COUNT`, and the `SubsystemFilter::new` array length must stay aligned.
- `SubsystemFilter` cloning is shallow: clones share the same atomic level storage, and the global `SUBSYSTEM` `OnceLock` holds one such clone that `get_subsystem` returns by static reference.
- `Level` numeric values (`0` through `5`) must match the numeric decoding in `SubsystemFilter::get_level`; unknown raw values decode as `Off`.
- `Level::Off` is handled by explicit `Off` branches in both filters. `as_tracing_level` maps `Off` and `Error` to `ERROR`, so callers must not use `as_tracing_level` alone to represent disabled logging.
- Target mapping in `subsystem_of` recognizes exact `oxide::vm`, `oxide::ic`, `oxide::kernel`, and `oxide::builtins`, plus the same prefixes followed by `::`. Any other target, including `oxide::test262`, `regress::match`, `oxide::vmx`, or the empty string, falls back to `Kernel`.
- `OXIDE_LOG` is a comma-separated list of `target=level` directives. Targets are `oxide` (sets all four subsystems) or one of the four exact subsystem names; levels are case-insensitive and trimmed. Invalid directives are skipped silently, and a missing variable makes `apply_env_levels` return immediately.
- `Output::File` mirrors events to stderr and the rolling file with the same filter state; the `WorkerGuard` remains alive in `FILE_GUARD` for the process lifetime. `Output::FileExact` writes only to its file and panics if opening the file fails rather than silently falling back to stderr.
- Environment overrides are applied after `LogConfig::levels`, so `OXIDE_LOG` wins at startup and later `set_level` calls win over both.
- Each formatted line uses the compact layout with the millisecond epoch timestamp first and the tracing level next. `crates/oxide_cli/src/server/log.rs::line_level` relies on the second whitespace-separated field naming `ERROR`, `WARN`, `INFO`, `DEBUG`, or `TRACE`; timestamp and layout changes must preserve that parse contract.
- The macro expands through `$crate::tracing::event!`, using the hidden `tracing` re-export from the crate root. Downstream macros refer to `oxide_log::tracing::Level` for event levels rather than importing `tracing` directly.

## Module relationships

- `oxide_log` is a layer-0 foundation. [generated/deps.md](./generated/deps.md) lists 16 reverse normal dependents covering compiler passes, kernel, VM, built-ins, engine-adjacent crates, CLI, and test262.
- `crates/oxide_kernel/src/kernel/core.rs::KernelCore::new` chooses `Output::File` when `OXIDE_LOG_FILE` is a non-empty directory and `Output::Stderr` otherwise, then calls `oxide_log::init` with `config.log_levels`. `KernelConfig::log_levels` is `[Level; SUBSYSTEM_COUNT]`.
- `crates/oxide_cli/src/main.rs::make_engine` translates CLI verbosity into `KernelConfig::log_levels`: verbose sets all subsystems to `Info`, quiet sets all to `Off`, and the default sets all to `Error`, after which `Engine::new` leads to `KernelCore::new`.
- `crates/oxide_cli/src/server/server.rs::run_server` calls `oxide_log::init` first with `Output::FileExact` at the sidecar path with a `.log` extension and all subsystems at `Level::Info`, so persistent server startup writes logs to a file rather than stderr.
- `crates/oxide_cli/src/server/server.rs::run_server_rm` does not call `oxide_log::init` directly; the independent server initializes logging later through `KernelCore::new(KernelConfig::standard())`, which applies the `OXIDE_LOG_FILE` selection rule.
- `crates/oxide_test262/src/main.rs` parses `OXIDE_TEST262_LOG_LEVEL` with `parse_level` (default `Info`), maps `OXIDE_LOG_FILE` to `Output::File` or `Output::Stderr`, and initializes all subsystems to that level.
- `oxide_cli/src/server/log.rs` consumes `Level` to parse and filter persisted server log lines by severity threshold and tail count.
- Compiler and runtime crates wrap `__log_event!` in local macros: for example `crates/oxide_kernel/src/kernel_log.rs` and the compiler pipeline `*_log.rs` modules in the parser, bytecode, IR, emitter, fold, CFG, liveness, DCE, register allocation, runtime API, types, and code cache crates target `oxide::kernel`; `crates/oxide_vm/src/vm_log.rs` targets both `oxide::vm` and `oxide::ic`; `crates/oxide_builtins/src/builtins_log.rs` targets `oxide::builtins`.
- `crates/oxide_test262/src/test262_log.rs` defines `test262_error!`, `test262_info!`, and `test262_debug!` with target `oxide::test262`, which maps to the `Kernel` subsystem under the current fallback rule.
- `crates/oxide_cli/src/server/liveness.rs` calls `__log_event!` directly with target `oxide::kernel` for startup liveness scan events.

## Change points and verification

- Adding a subsystem requires updating `SubsystemId`, `SUBSYSTEM_COUNT`, the `SubsystemFilter` array, the index mapping in `init`, the `subsystem_of` branches, and `apply_env_levels` target names. Note that `init` explicitly maps indices 0 through 3 and ignores higher indices.
- Changing `Level` representation requires synchronized updates to `SubsystemFilter::get_level` decoding.
- Adding an `Output` variant requires handling it in `init` and confirming whether it needs a worker guard, stderr mirror, or panic-on-open behavior.
- Keep event target strings aligned with the exact and `::` prefix rules in `subsystem_of`; unknown targets silently count against the `Kernel` subsystem.
- When adding or changing named logging macros, decide whether the new event belongs to `oxide::kernel`, `oxide::vm`, `oxide::ic`, or `oxide::builtins`, and remember that both the macro pre-check and the subscriber filter read the same level slot.
- When changing log line formatting or `MillisTime`, update `oxide_cli/src/server/log.rs` parsing assumptions and any server log tests that depend on the second whitespace-separated field.
- Verify changes with `cargo nextest run -p oxide_log`. Tests present in source include `subsystem_filter_tests.rs::off_subsystem_drops_events_while_other_subsystems_keep_their_level` and `subsystem_filter_tests.rs::set_level_and_env_override_take_effect_immediately`.
- Unit tests also cover the crate internals: `init::tests::is_enabled_gates_by_subsystem_level_and_follows_updates`, plus `subsystem::tests::subsystem_of_maps_engine_targets_to_subsystems`, `subsystem::tests::subsystem_of_maps_nested_targets_to_owner_subsystem`, `subsystem::tests::subsystem_of_falls_back_to_kernel_for_unknown_targets`, and `subsystem::tests::subsystem_of_is_evaluable_at_compile_time`.
- Because level state and `OXIDE_LOG` are process-global, tests reset levels and remove the environment variable after use; keep new tests isolated or reset global state.

## Known gaps

- The output target is fixed at the first `init` call; there is no public API to change the sink after initialization or to close and reopen the exact log file.
- `init` maps `LogConfig::levels` indices to `SubsystemId` values with a hard-coded match for 0 through 3 rather than iterating the enum, so expanding `SUBSYSTEM_COUNT` requires manual synchronization.
