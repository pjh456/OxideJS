# oxide_compiler_api — dynamic compilation service trait

`crates/oxide_compiler_api` holds the object-safe compilation interface used by the VM without depending on the compiler pipeline. See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities

- Define `CompilerService` (`crates/oxide_compiler_api/src/lib.rs`) with `compile_script`, `compile_eval_script`, and `compile_module`.
- Define `ModuleSourceLoader::resolve(base_dir, specifier)` for ES module dependency loading.

## Key entry points

- `CompilerService` — `Send + Sync`, object safe. `compile_eval_script` accepts the eval-environment, with-chain length, chain-inner, and derived-super context flags.
- `ModuleSourceLoader` — returns `(source, canonical_path)` or `CompileError`.
- `DefaultCompilerService` in `oxide_compiler` is the default implementation; `oxide_runtime_api` re-exports both traits.

## Contracts and invariants

- `Vm` holds `Arc<dyn CompilerService>` so compilation can be shared across threads and realms.
- `oxide_async` and `oxide_host` depend on the trait surface in this crate, not on `oxide_compiler`.
- `compile_eval_script` callers pass lexical-environment and with-chain data as documented on the trait methods.
- Verify changes with `cargo nextest run -p oxide_compiler_api` and downstream compiler/VM tests.
