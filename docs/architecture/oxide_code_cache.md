# oxide_code_cache — shared LRU cache for compiled modules

`crates/oxide_code_cache` — layer 1; internal normal dependencies `oxide_bytecode`, `oxide_log`.

## Responsibilities and boundaries

`oxide_code_cache` provides a reusable, bounded cache for immutable compiled modules.
It deliberately stays independent of parsing and compilation logic; callers bring both the key and the artifact.

- `CodeForge` maps a caller-supplied `u64` key to a shared `Arc<CompiledModule>` behind a `Mutex`.
- It owns no parser, compiler, hash function, or module-loading logic: callers compute the key and supply the compilation callback.
- Capacity is fixed at construction from a `NonZeroUsize`; the cache evicts least-recently-used entries so repeated compilation of distinct source does not grow without bound.
- It provides shared insertion, lookup, get-or-compile, clear, and length observability.
- Debug builds verify hits in `get_or_insert_with` by recompiling and comparing the whole `CompiledModule`, including nested submodules, to detect hash collisions.
- It logs cache events through `code_cache_debug!` to the `oxide::kernel` debug target.
- It does not load module dependencies, persist across processes, or format user-facing errors; compile failures remain opaque `String` values owned by callers.

## Key entry points and types

- `CodeForge`: public struct wrapping `Mutex<LruCache<u64, Arc<CompiledModule>>>`; all methods take `&self`.
- `CodeForge::new(capacity: NonZeroUsize) -> Self`: creates an empty cache with a fixed capacity; zero is unrepresentable.
- `get(&self, hash: u64) -> Option<Arc<CompiledModule>>`: looks up an entry and promotes recency on a hit; returns `None` on a miss.
- `insert(&self, hash: u64, module: CompiledModule) -> Arc<CompiledModule>`: inserts and returns the shared `Arc`, logging an eviction when a new key is added at capacity.
- `get_or_insert_with<F>(&self, hash: u64, compile: F) -> Result<Arc<CompiledModule>, String>` where `F: Fn() -> Result<CompiledModule, String>`: the primary hit and miss entry point.
- `clear(&self)`, `len(&self) -> usize`, and `is_empty(&self) -> bool`: reset and inspection methods.
- `code_cache_debug!`: exported logging macro in `src/code_cache_log.rs` that routes to `oxide_log::__log_event!` at `DEBUG`.
- Outside this crate, `oxide_kernel::code_forge` re-exports `CodeForge` and `KernelCore` owns it.

## Internal data flow

1. Construction stores a new `LruCache` inside a `Mutex`. The lock is held only for map operations; compilation never runs under the lock on a cache miss.
2. `get(hash)` locks the map, calls `LruCache::get` to promote the entry, clones the `Arc` on a hit, unlocks, logs a hit, and returns the result.
3. `insert(hash, module)` wraps the module in a new `Arc`, locks the map, checks whether the cache is full and lacks the key before peeking the least-recently-used key, and `put`s the entry, evicting when needed.
4. After unlocking, `insert` logs `CodeForge evict` when it recorded an eviction, otherwise `CodeForge insert`, and returns the new `Arc`.
5. `get_or_insert_with` first locks and checks `get`. On a hit it clones the cached `Arc` and releases the lock, then logs a hit.
6. On a debug hit, `get_or_insert_with` calls `compile()?` to recompile and compares the cached module with the fresh module via `debug_assert_eq!`, then returns the cached `Arc`. Release builds do not call the callback on a hit.
7. On a miss, `get_or_insert_with` releases the lock, invokes `compile()`, and propagates any `Err(String)` without inserting.
8. On a successful miss, `get_or_insert_with` wraps the result in `Arc`, locks again, `put`s the entry (evicting if needed), logs `CodeForge miss`, and returns the `Arc`.
9. `clear` empties the map without logging; `len` and `is_empty` lock and report current occupancy.

## Contracts and invariants

- **Key identity.** The key is opaque to `CodeForge`: the crate neither derives nor validates it. The contract is that equal keys denote structurally equal modules under the active compiler configuration.
- **Key source at callers.** Production script and eval callers derive the key with `oxide_compiler::compiler::compiled_module_cache_key`, a hash of source text; other tests use AST hashes such as `compiled_module_hash`. `Engine::compile_module_source` bypasses `CodeForge` because module outputs depend on paths and loaders.
- **Shared cached value.** A hit returns the same `Arc` stored in the cache, so `Arc::ptr_eq` holds. Cached modules are immutable by convention and shared across VMs and callers; callers must not mutate cached content and must use a different key or clear the cache to change a mapping.
- **Capacity and eviction.** Capacity is at least one and fixed for a `CodeForge` instance; `len()` never exceeds it and accesses via `get` promote recency.
- **Kernel configuration.** In `KernelCore`, capacity comes from `KernelConfig::max_cached_modules` (the presets default to 512), and construction panics via `expect` if the configured value is zero. Mutating `KernelConfig::max_cached_modules` after `KernelCore::new` does not resize an existing `CodeForge`.
- **Debug collision detection.** With `debug_assertions`, every `get_or_insert_with` hit recompiles using the caller's callback and compares full `CompiledModule` equality including `sub_modules`.
- **Collision failure and bypass.** A mismatch panics with a structural hash collision message; `get` and release-build hits skip this check. The compile callback must be deterministic for the same key and compiler configuration; a recompilation error during debug verification propagates as an error.
- **Concurrency.** The map is protected by a `Mutex`; `get_or_insert_with` uses separate lock scopes for the hit check and miss insertion, so concurrent misses may compile separately and the later `put` can overwrite the earlier entry.
- **Correctness under races.** Concurrent behavior relies on equal keys producing equivalent modules, not on the callback running once.
- **Error handling.** Compile errors are returned as opaque `String` values and are not cached; parse and compile error formatting belongs to callers.
- **Entry lifetime.** Entries remain available to all holders of the shared `KernelCore` `Arc<CodeForge>` until evicted by LRU pressure, removed by `clear`, or dropped with the kernel.
- **Logging target.** Cache logs use the `oxide::kernel` target at `DEBUG` level, controlled by the Kernel subsystem filter.

## Module relationships

- [generated/deps.md](./generated/deps.md) lists `oxide_code_cache` at layer 1 with internal normal dependencies `oxide_bytecode` (for `CompiledModule`) and `oxide_log` (for the logging macro).
- Its reverse normal dependents are `oxide_kernel` (ownership and re-export) and `oxide_cli` (server forge query).
- `oxide_kernel::KernelCore` owns `Arc<CodeForge>` in its `code_forge` field and exposes it through `code_forge()`.
- `oxide_kernel` re-exports `CodeForge` from `oxide_kernel/src/code_forge.rs`; `oxide_cli` server forge queries read entry count and capacity or call `clear`.
- Production callers include `oxide_engine::Engine::compile_with`, `oxide_cli` server eval and benchmark paths, and test or benchmark helpers that invoke `get_or_insert_with` with a compiler callback.
- The cache crate stays independent of `oxide_kernel`, `oxide_compiler`, `oxide_parser`, and `oxide_vm` in normal dependencies; `oxide_compiler` and `oxide_parser` are dev-dependencies used only by tests.
- See [overview.md](./overview.md) and [GLOSSARY.md](../GLOSSARY.md) for CodeForge and KernelCore definitions and the compile pipeline context.

## Change points and verification

- Run `cargo nextest run -p oxide_code_cache` for the crate tests.
- Related cache behavior can be verified with `cargo nextest run -p oxide_engine` for compile cache hit and miss tests.
- Hash-key behavior can be verified with `cargo nextest run -p oxide_compiler` for the key computation tests.
- `tests/code_forge_tests.rs` covers same-`Arc` hits, misses for distinct keys, LRU ordering and capacity enforcement, debug collision checks for top-level and nested submodule differences, and destructuring key distinctions using dev-dependencies.
- Changes to capacity configuration require checking `KernelCore::new` and the CLI server forge query.
- Changes to key computation require checking `oxide_compiler` hash helpers and every caller that supplies a hash to `get_or_insert_with`.
- Changes to collision checking require updating the debug collision tests and confirming release behavior remains assertion-free.
- If adding cache events, keep the `oxide::kernel` target through `code_cache_debug!` rather than introducing another target.
- Update [overview.md](./overview.md) if cache ownership, key identity, or module compilation caching changes.

## Known gaps

- The production script cache key is derived from source text only, so compiler option sets such as DCE, register allocation, REPL persistence, and eval-script forms are not represented. Sharing one `CodeForge` across differing compiler configurations for identical source can reuse an incompatible cached module in release builds or trigger the debug equality check.
- `KernelCore::set_max_cached_modules` updates stored configuration but cannot resize an already-constructed `CodeForge`.
- `get_or_insert_with` is not atomic across check and insert; parallel cold misses may duplicate compilation work.
