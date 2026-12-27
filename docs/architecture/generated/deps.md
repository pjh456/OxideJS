# Workspace Crate Dependencies

Derived from the workspace manifests.

Sources: the root `Cargo.toml` workspace manifest plus every member manifest: `crates/*/Cargo.toml`, `crates/oxide_kernel/*/Cargo.toml`, and `crates/oxide_builtins/*/Cargo.toml`.

Regenerate this page whenever workspace dependencies change.

- The table covers all 46 workspace crates.
- The layer is the 0-based longest path over internal normal dependencies.
- Only internal normal dependencies are shown.
- Internal dev-dependencies are listed separately below.
- They are not part of the layer calculation.

| Crate | Path | Layer | Direct internal normal dependencies | Reverse normal dependencies |
|---|---|---:|---|---|
| [oxide_concurrency](../oxide_concurrency.md) | `crates/oxide_concurrency` | 0 | - | `oxide_forge`, `oxide_kernel` |
| [oxide_diag](../oxide_diag.md) | `crates/oxide_diag` | 0 | - | `oxide_async`, `oxide_compiler`, `oxide_compiler_api`, `oxide_emit`, `oxide_engine`, `oxide_regalloc`, `oxide_test262` |
| [oxide_log](../oxide_log.md) | `crates/oxide_log` | 0 | - | `oxide_async`, `oxide_builtin_world`, `oxide_builtins`, `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_string`, `oxide_bytecode`, `oxide_cfg`, `oxide_cli`, `oxide_code_cache`, `oxide_compiler`, `oxide_dce`, `oxide_emit`, `oxide_fold`, `oxide_forge`, `oxide_heap`, `oxide_host`, `oxide_ir`, `oxide_liveness`, `oxide_parser`, `oxide_regalloc`, `oxide_runtime_api`, `oxide_server`, `oxide_test262`, `oxide_types` |
| [oxide_net](../oxide_net.md) | `crates/oxide_net` | 0 | - | `oxide_cli`, `oxide_server`, `oxide_test262`, `oxide_test_harness` |
| [oxide_bytecode](../oxide_bytecode.md) | `crates/oxide_bytecode` | 1 | `oxide_log` | `oxide_async`, `oxide_cfg`, `oxide_cli`, `oxide_code_cache`, `oxide_compiler`, `oxide_compiler_api`, `oxide_dce`, `oxide_emit`, `oxide_engine`, `oxide_fold`, `oxide_heap`, `oxide_host`, `oxide_ir`, `oxide_regalloc`, `oxide_runtime_api`, `oxide_test262` |
| [oxide_parser](../oxide_parser.md) | `crates/oxide_parser` | 1 | `oxide_log` | `oxide_bench`, `oxide_compiler`, `oxide_emit`, `oxide_engine`, `oxide_server` |
| [oxide_types](../oxide_types.md) | `crates/oxide_types` | 1 | `oxide_log` | `oxide_async`, `oxide_bench`, `oxide_builtin_world`, `oxide_builtins`, `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_intl`, `oxide_builtins_iterators`, `oxide_builtins_json`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_builtins_string`, `oxide_builtins_temporal`, `oxide_builtins_typed_arrays`, `oxide_ecma_ops`, `oxide_emit`, `oxide_engine`, `oxide_fold`, `oxide_forge`, `oxide_heap`, `oxide_host`, `oxide_kernel`, `oxide_props`, `oxide_runtime_api`, `oxide_test262`, `oxide_test_harness` |
| [oxide_code_cache](../oxide_code_cache.md) | `crates/oxide_code_cache` | 2 | `oxide_bytecode`, `oxide_log` | `oxide_forge`, `oxide_kernel` |
| [oxide_compiler_api](../oxide_compiler_api.md) | `crates/oxide_compiler_api` | 2 | `oxide_bytecode`, `oxide_diag` | `oxide_async`, `oxide_compiler`, `oxide_host`, `oxide_runtime_api` |
| [oxide_ecma_ops](../oxide_ecma_ops.md) | `crates/oxide_ecma_ops` | 2 | `oxide_types` | `oxide_emit`, `oxide_fold`, `oxide_runtime_api`, `oxide_test_harness` |
| [oxide_ir](../oxide_ir.md) | `crates/oxide_ir` | 2 | `oxide_bytecode`, `oxide_log` | `oxide_cfg`, `oxide_compiler`, `oxide_dce`, `oxide_emit`, `oxide_fold`, `oxide_liveness`, `oxide_regalloc` |
| [oxide_cfg](../oxide_cfg.md) | `crates/oxide_cfg` | 3 | `oxide_bytecode`, `oxide_ir`, `oxide_log` | `oxide_compiler`, `oxide_dce`, `oxide_liveness`, `oxide_regalloc` |
| [oxide_emit](../oxide_emit.md) | `crates/oxide_emit` | 3 | `oxide_bytecode`, `oxide_diag`, `oxide_ecma_ops`, `oxide_ir`, `oxide_log`, `oxide_parser`, `oxide_types` | `oxide_compiler`, `oxide_engine` |
| [oxide_fold](../oxide_fold.md) | `crates/oxide_fold` | 3 | `oxide_bytecode`, `oxide_ecma_ops`, `oxide_ir`, `oxide_log`, `oxide_types` | `oxide_compiler` |
| [oxide_forge](../oxide_kernel.md) | `crates/oxide_kernel/forge` | 3 | `oxide_code_cache`, `oxide_concurrency`, `oxide_log`, `oxide_types` | `oxide_builtin_world`, `oxide_kernel` |
| [oxide_builtin_world](../oxide_kernel.md) | `crates/oxide_kernel/world` | 4 | `oxide_forge`, `oxide_log`, `oxide_types` | `oxide_kernel` |
| [oxide_liveness](../oxide_liveness.md) | `crates/oxide_liveness` | 4 | `oxide_cfg`, `oxide_ir`, `oxide_log` | `oxide_compiler`, `oxide_dce`, `oxide_regalloc` |
| [oxide_dce](../oxide_dce.md) | `crates/oxide_dce` | 5 | `oxide_bytecode`, `oxide_cfg`, `oxide_ir`, `oxide_liveness`, `oxide_log` | `oxide_compiler` |
| [oxide_kernel](../oxide_kernel.md) | `crates/oxide_kernel` | 5 | `oxide_builtin_world`, `oxide_code_cache`, `oxide_concurrency`, `oxide_forge`, `oxide_types` | `oxide_async`, `oxide_bench`, `oxide_builtins`, `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_intl`, `oxide_builtins_iterators`, `oxide_builtins_json`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_builtins_string`, `oxide_builtins_temporal`, `oxide_builtins_typed_arrays`, `oxide_cli`, `oxide_engine`, `oxide_host`, `oxide_props`, `oxide_runtime_api`, `oxide_server`, `oxide_test_harness` |
| [oxide_regalloc](../oxide_regalloc.md) | `crates/oxide_regalloc` | 5 | `oxide_bytecode`, `oxide_cfg`, `oxide_diag`, `oxide_ir`, `oxide_liveness`, `oxide_log` | `oxide_compiler` |
| [oxide_compiler](../oxide_compiler.md) | `crates/oxide_compiler` | 6 | `oxide_bytecode`, `oxide_cfg`, `oxide_compiler_api`, `oxide_dce`, `oxide_diag`, `oxide_emit`, `oxide_fold`, `oxide_ir`, `oxide_liveness`, `oxide_log`, `oxide_parser`, `oxide_regalloc` | `oxide_bench`, `oxide_cli`, `oxide_engine`, `oxide_server` |
| [oxide_runtime_api](../oxide_runtime_api.md) | `crates/oxide_runtime_api` | 6 | `oxide_bytecode`, `oxide_compiler_api`, `oxide_ecma_ops`, `oxide_kernel`, `oxide_log`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_intl`, `oxide_builtins_iterators`, `oxide_builtins_json`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_builtins_string`, `oxide_builtins_temporal`, `oxide_builtins_typed_arrays`, `oxide_cli`, `oxide_engine`, `oxide_heap`, `oxide_host`, `oxide_test_harness` |
| [oxide_builtins_core](../oxide_builtins.md) | `crates/oxide_builtins/core` | 7 | `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_array`, `oxide_builtins_host`, `oxide_builtins_json`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_heap` |
| [oxide_builtins_iterators](../oxide_builtins.md) | `crates/oxide_builtins/iterators` | 7 | `oxide_kernel`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_host`, `oxide_builtins_primitives`, `oxide_builtins_string`, `oxide_builtins_typed_arrays`, `oxide_heap` |
| [oxide_builtins_temporal](../oxide_builtins.md) | `crates/oxide_builtins/temporal` | 7 | `oxide_kernel`, `oxide_runtime_api`, `oxide_types` | `oxide_builtins`, `oxide_builtins_intl`, `oxide_builtins_primitives` |
| [oxide_builtins_array](../oxide_builtins.md) | `crates/oxide_builtins/array` | 8 | `oxide_builtins_core`, `oxide_builtins_iterators`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_primitives`, `oxide_builtins_typed_arrays` |
| [oxide_builtins_collections](../oxide_builtins.md) | `crates/oxide_builtins/collections` | 8 | `oxide_builtins_iterators`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_primitives`, `oxide_heap` |
| [oxide_builtins_intl](../oxide_builtins.md) | `crates/oxide_builtins/intl` | 8 | `oxide_builtins_temporal`, `oxide_kernel`, `oxide_runtime_api`, `oxide_types` | `oxide_builtins`, `oxide_builtins_primitives` |
| [oxide_builtins_json](../oxide_builtins.md) | `crates/oxide_builtins/json` | 8 | `oxide_builtins_core`, `oxide_kernel`, `oxide_runtime_api`, `oxide_types` | `oxide_builtins`, `oxide_builtins_primitives` |
| [oxide_builtins_module](../oxide_builtins.md) | `crates/oxide_builtins/module` | 8 | `oxide_builtins_core`, `oxide_kernel`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_primitives`, `oxide_test_harness` |
| [oxide_builtins_string](../oxide_builtins.md) | `crates/oxide_builtins/string` | 8 | `oxide_builtins_iterators`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_primitives`, `oxide_heap` |
| [oxide_builtins_typed_arrays](../oxide_builtins.md) | `crates/oxide_builtins/typed_arrays` | 9 | `oxide_builtins_array`, `oxide_builtins_iterators`, `oxide_kernel`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_host`, `oxide_builtins_primitives`, `oxide_heap`, `oxide_test_harness` |
| [oxide_builtins_host](../oxide_builtins.md) | `crates/oxide_builtins/host` | 10 | `oxide_builtins_core`, `oxide_builtins_iterators`, `oxide_builtins_typed_arrays`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_primitives`, `oxide_cli`, `oxide_heap`, `oxide_host`, `oxide_test_harness` |
| [oxide_builtins_primitives](../oxide_builtins.md) | `crates/oxide_builtins/primitives` | 11 | `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_intl`, `oxide_builtins_iterators`, `oxide_builtins_json`, `oxide_builtins_module`, `oxide_builtins_string`, `oxide_builtins_temporal`, `oxide_builtins_typed_arrays`, `oxide_kernel`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_engine`, `oxide_host` |
| [oxide_heap](../oxide_heap.md) | `crates/oxide_heap` | 11 | `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_iterators`, `oxide_builtins_string`, `oxide_builtins_typed_arrays`, `oxide_bytecode`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_async` |
| [oxide_async](../oxide_async.md) | `crates/oxide_async` | 12 | `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_iterators`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_builtins_string`, `oxide_builtins_typed_arrays`, `oxide_bytecode`, `oxide_compiler_api`, `oxide_diag`, `oxide_heap`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_host`, `oxide_props`, `oxide_vm` |
| [oxide_builtins](../oxide_builtins.md) | `crates/oxide_builtins` | 12 | `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_intl`, `oxide_builtins_iterators`, `oxide_builtins_json`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_builtins_string`, `oxide_builtins_temporal`, `oxide_builtins_typed_arrays`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_engine` |
| [oxide_props](../oxide_props.md) | `crates/oxide_props` | 13 | `oxide_async`, `oxide_kernel`, `oxide_types` | `oxide_vm` |
| [oxide_vm](../oxide_vm.md) | `crates/oxide_vm` | 14 | `oxide_async`, `oxide_props` | `oxide_bench`, `oxide_cli`, `oxide_engine`, `oxide_host`, `oxide_server`, `oxide_test_harness` |
| [oxide_host](../oxide_host.md) | `crates/oxide_host` | 15 | `oxide_async`, `oxide_builtins_host`, `oxide_builtins_primitives`, `oxide_bytecode`, `oxide_compiler_api`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types`, `oxide_vm` | `oxide_engine`, `oxide_test_harness` |
| [oxide_engine](../oxide_engine.md) | `crates/oxide_engine` | 16 | `oxide_builtins`, `oxide_builtins_primitives`, `oxide_bytecode`, `oxide_compiler`, `oxide_diag`, `oxide_emit`, `oxide_host`, `oxide_kernel`, `oxide_parser`, `oxide_runtime_api`, `oxide_types`, `oxide_vm` | `oxide_bench`, `oxide_cli`, `oxide_server`, `oxide_test262` |
| [oxide_test_harness](../oxide_test_harness.md) | `crates/oxide_test_harness` | 16 | `oxide_builtins_host`, `oxide_builtins_module`, `oxide_builtins_typed_arrays`, `oxide_ecma_ops`, `oxide_host`, `oxide_kernel`, `oxide_net`, `oxide_runtime_api`, `oxide_types`, `oxide_vm` | `oxide_test262` |
| [oxide_bench](../oxide_bench.md) | `crates/oxide_bench` | 17 | `oxide_compiler`, `oxide_engine`, `oxide_kernel`, `oxide_parser`, `oxide_types`, `oxide_vm` | `oxide_cli` |
| [oxide_server](../oxide_server.md) | `crates/oxide_server` | 17 | `oxide_compiler`, `oxide_engine`, `oxide_kernel`, `oxide_log`, `oxide_net`, `oxide_parser`, `oxide_vm` | `oxide_cli` |
| [oxide_test262](../oxide_test262.md) | `crates/oxide_test262` | 17 | `oxide_bytecode`, `oxide_diag`, `oxide_engine`, `oxide_log`, `oxide_net`, `oxide_test_harness`, `oxide_types` | - |
| [oxide_cli](../oxide_cli.md) | `crates/oxide_cli` | 18 | `oxide_bench`, `oxide_builtins_host`, `oxide_bytecode`, `oxide_compiler`, `oxide_engine`, `oxide_kernel`, `oxide_log`, `oxide_net`, `oxide_runtime_api`, `oxide_server`, `oxide_vm` | - |

## Internal dev-dependencies

These edges are test-only.

They do not affect layers or the normal dependency rules:

- `oxide_async`: `oxide_builtins`, `oxide_builtins_primitives`, `oxide_compiler`, `oxide_emit`, `oxide_host`, `oxide_ir`, `oxide_parser`, `oxide_test262`, `oxide_vm`
- `oxide_builtins`: `oxide_compiler`, `oxide_parser`, `oxide_vm`
- `oxide_cfg`: `oxide_emit`, `oxide_parser`
- `oxide_code_cache`: `oxide_compiler`, `oxide_parser`
- `oxide_compiler`: `oxide_code_cache`
- `oxide_dce`: `oxide_emit`, `oxide_parser`, `oxide_vm`
- `oxide_forge`: `oxide_log`
- `oxide_host`: `oxide_builtins_typed_arrays`, `oxide_compiler`, `oxide_parser`
- `oxide_liveness`: `oxide_bytecode`, `oxide_emit`, `oxide_parser`
- `oxide_regalloc`: `oxide_compiler`, `oxide_dce`, `oxide_emit`, `oxide_parser`, `oxide_vm`
- `oxide_runtime_api`: `oxide_engine`
- `oxide_test262`: `oxide_compiler`, `oxide_kernel`, `oxide_parser`, `oxide_vm`
- `oxide_vm`: `oxide_builtins`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_builtins_typed_arrays`, `oxide_bytecode`, `oxide_compiler`, `oxide_diag`, `oxide_emit`, `oxide_host`, `oxide_ir`, `oxide_kernel`, `oxide_parser`, `oxide_runtime_api`, `oxide_test262`, `oxide_types`

## Main compile/run pipeline

```text
source
  -> oxide_parser (AST)
  -> oxide_emit (IR)
  -> oxide_fold, then optional oxide_cfg / oxide_liveness / oxide_dce / oxide_regalloc
  -> oxide_ir::lower (compiled bytecode module)
  -> oxide_vm (execute; oxide_builtins supplies natives via oxide_runtime_api)

Entry crates:
  oxide_cli -> oxide_engine -> oxide_compiler -> oxide_vm
  oxide_test262 -> oxide_engine -> oxide_compiler -> oxide_vm
```

## Dependency direction rules

Verified against the normal dependencies in all workspace manifests:

- `oxide_builtins`, its nested subcrates, `oxide_cfg`, `oxide_liveness`, `oxide_dce`, and `oxide_regalloc` have no normal dependency on `oxide_vm`.
- `oxide_props` has no normal dependency on `oxide_vm`.
- `oxide_async` has no normal dependency on `oxide_vm`.
- `oxide_async` also has no normal dependency on the `oxide_builtins` umbrella crate.
- `oxide_ir` has no normal dependency on `oxide_emit`.
- `oxide_types` stays foundational.
- Its only internal normal dependency is the layer-0 `oxide_log` crate.
- It depends on no parser, compiler, IR, emit, runtime, VM, or builtin crate.

No rule violations were found.
