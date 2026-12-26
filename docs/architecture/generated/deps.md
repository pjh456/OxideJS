# Workspace Crate Dependencies

Derived from `Cargo.toml` and `crates/*/Cargo.toml` plus the nested `crates/oxide_builtins/*/Cargo.toml` manifests. This page must be regenerated whenever workspace dependencies change.

The table covers all 36 workspace crates. The layer is the 0-based longest path over internal normal dependencies. Only internal normal dependencies are shown; internal dev-dependencies are listed separately below and are not part of the layer calculation.

| Crate | Path | Layer | Direct internal normal dependencies | Reverse normal dependencies |
|---|---|---:|---|---|
| [oxide_bytecode](../oxide_bytecode.md) | `crates/oxide_bytecode` | 0 | - | `oxide_async`, `oxide_cfg`, `oxide_cli`, `oxide_code_cache`, `oxide_compiler`, `oxide_dce`, `oxide_emit`, `oxide_engine`, `oxide_fold`, `oxide_host`, `oxide_ir`, `oxide_kernel`, `oxide_regalloc`, `oxide_runtime_api`, `oxide_test262` |
| [oxide_log](../oxide_log.md) | `crates/oxide_log` | 0 | - | `oxide_async`, `oxide_builtins`, `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_string`, `oxide_cfg`, `oxide_cli`, `oxide_code_cache`, `oxide_compiler`, `oxide_dce`, `oxide_emit`, `oxide_fold`, `oxide_host`, `oxide_ir`, `oxide_kernel`, `oxide_liveness`, `oxide_regalloc`, `oxide_runtime_api`, `oxide_test262`, `oxide_types` |
| [oxide_net](../oxide_net.md) | `crates/oxide_net` | 0 | - | `oxide_cli`, `oxide_test262` |
| [oxide_parser](../oxide_parser.md) | `crates/oxide_parser` | 0 | - | `oxide_cli`, `oxide_compiler`, `oxide_emit`, `oxide_engine`, `oxide_test262` |
| [oxide_code_cache](../oxide_code_cache.md) | `crates/oxide_code_cache` | 1 | `oxide_bytecode`, `oxide_log` | `oxide_cli`, `oxide_kernel` |
| [oxide_ir](../oxide_ir.md) | `crates/oxide_ir` | 1 | `oxide_bytecode`, `oxide_log` | `oxide_cfg`, `oxide_compiler`, `oxide_dce`, `oxide_emit`, `oxide_fold`, `oxide_liveness`, `oxide_regalloc` |
| [oxide_types](../oxide_types.md) | `crates/oxide_types` | 1 | `oxide_log` | `oxide_async`, `oxide_builtins`, `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_intl`, `oxide_builtins_iterators`, `oxide_builtins_json`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_builtins_string`, `oxide_builtins_temporal`, `oxide_builtins_typed_arrays`, `oxide_cli`, `oxide_emit`, `oxide_engine`, `oxide_fold`, `oxide_host`, `oxide_kernel`, `oxide_props`, `oxide_runtime_api`, `oxide_test262` |
| [oxide_cfg](../oxide_cfg.md) | `crates/oxide_cfg` | 2 | `oxide_bytecode`, `oxide_ir`, `oxide_log` | `oxide_compiler`, `oxide_dce`, `oxide_liveness`, `oxide_regalloc` |
| [oxide_kernel](../oxide_kernel.md) | `crates/oxide_kernel` | 2 | `oxide_bytecode`, `oxide_code_cache`, `oxide_log`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_intl`, `oxide_builtins_iterators`, `oxide_builtins_json`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_builtins_string`, `oxide_builtins_temporal`, `oxide_builtins_typed_arrays`, `oxide_cli`, `oxide_engine`, `oxide_host`, `oxide_props`, `oxide_runtime_api`, `oxide_test262` |
| [oxide_liveness](../oxide_liveness.md) | `crates/oxide_liveness` | 3 | `oxide_cfg`, `oxide_ir`, `oxide_log` | `oxide_compiler`, `oxide_dce`, `oxide_regalloc` |
| [oxide_runtime_api](../oxide_runtime_api.md) | `crates/oxide_runtime_api` | 3 | `oxide_bytecode`, `oxide_kernel`, `oxide_log`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_intl`, `oxide_builtins_iterators`, `oxide_builtins_json`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_builtins_string`, `oxide_builtins_temporal`, `oxide_builtins_typed_arrays`, `oxide_cli`, `oxide_compiler`, `oxide_emit`, `oxide_engine`, `oxide_fold`, `oxide_host`, `oxide_test262` |
| [oxide_builtins_core](../oxide_builtins.md) | `crates/oxide_builtins/core` | 4 | `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_array`, `oxide_builtins_host`, `oxide_builtins_json`, `oxide_builtins_module`, `oxide_builtins_primitives` |
| [oxide_builtins_iterators](../oxide_builtins.md) | `crates/oxide_builtins/iterators` | 4 | `oxide_kernel`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_host`, `oxide_builtins_primitives`, `oxide_builtins_string`, `oxide_builtins_typed_arrays` |
| [oxide_builtins_temporal](../oxide_builtins.md) | `crates/oxide_builtins/temporal` | 4 | `oxide_kernel`, `oxide_runtime_api`, `oxide_types` | `oxide_builtins`, `oxide_builtins_intl`, `oxide_builtins_primitives` |
| [oxide_dce](../oxide_dce.md) | `crates/oxide_dce` | 4 | `oxide_bytecode`, `oxide_cfg`, `oxide_ir`, `oxide_liveness`, `oxide_log` | `oxide_compiler` |
| [oxide_emit](../oxide_emit.md) | `crates/oxide_emit` | 4 | `oxide_bytecode`, `oxide_ir`, `oxide_log`, `oxide_parser`, `oxide_runtime_api`, `oxide_types` | `oxide_compiler`, `oxide_engine`, `oxide_test262` |
| [oxide_fold](../oxide_fold.md) | `crates/oxide_fold` | 4 | `oxide_bytecode`, `oxide_ir`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_compiler` |
| [oxide_regalloc](../oxide_regalloc.md) | `crates/oxide_regalloc` | 4 | `oxide_bytecode`, `oxide_cfg`, `oxide_ir`, `oxide_liveness`, `oxide_log` | `oxide_compiler` |
| [oxide_builtins_array](../oxide_builtins.md) | `crates/oxide_builtins/array` | 5 | `oxide_builtins_core`, `oxide_builtins_iterators`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_primitives`, `oxide_builtins_typed_arrays` |
| [oxide_builtins_collections](../oxide_builtins.md) | `crates/oxide_builtins/collections` | 5 | `oxide_builtins_iterators`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_primitives` |
| [oxide_builtins_intl](../oxide_builtins.md) | `crates/oxide_builtins/intl` | 5 | `oxide_builtins_temporal`, `oxide_kernel`, `oxide_runtime_api`, `oxide_types` | `oxide_builtins`, `oxide_builtins_primitives` |
| [oxide_builtins_json](../oxide_builtins.md) | `crates/oxide_builtins/json` | 5 | `oxide_builtins_core`, `oxide_kernel`, `oxide_runtime_api`, `oxide_types` | `oxide_builtins`, `oxide_builtins_primitives` |
| [oxide_builtins_module](../oxide_builtins.md) | `crates/oxide_builtins/module` | 5 | `oxide_builtins_core`, `oxide_kernel`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_primitives`, `oxide_test262` |
| [oxide_builtins_string](../oxide_builtins.md) | `crates/oxide_builtins/string` | 5 | `oxide_builtins_iterators`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_primitives` |
| [oxide_compiler](../oxide_compiler.md) | `crates/oxide_compiler` | 5 | `oxide_bytecode`, `oxide_cfg`, `oxide_dce`, `oxide_emit`, `oxide_fold`, `oxide_ir`, `oxide_liveness`, `oxide_log`, `oxide_parser`, `oxide_regalloc`, `oxide_runtime_api` | `oxide_cli`, `oxide_engine`, `oxide_test262` |
| [oxide_builtins_typed_arrays](../oxide_builtins.md) | `crates/oxide_builtins/typed_arrays` | 6 | `oxide_builtins_array`, `oxide_builtins_iterators`, `oxide_kernel`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_host`, `oxide_builtins_primitives`, `oxide_test262` |
| [oxide_builtins_host](../oxide_builtins.md) | `crates/oxide_builtins/host` | 7 | `oxide_builtins_core`, `oxide_builtins_iterators`, `oxide_builtins_typed_arrays`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_builtins_primitives`, `oxide_cli`, `oxide_host` |
| [oxide_builtins_primitives](../oxide_builtins.md) | `crates/oxide_builtins/primitives` | 8 | `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_intl`, `oxide_builtins_iterators`, `oxide_builtins_json`, `oxide_builtins_module`, `oxide_builtins_string`, `oxide_builtins_temporal`, `oxide_builtins_typed_arrays`, `oxide_kernel`, `oxide_runtime_api`, `oxide_types` | `oxide_async`, `oxide_builtins`, `oxide_engine`, `oxide_host` |
| [oxide_async](../oxide_async.md) | `crates/oxide_async` | 9 | `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_iterators`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_builtins_string`, `oxide_builtins_typed_arrays`, `oxide_bytecode`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_cli`, `oxide_props`, `oxide_vm` |
| [oxide_builtins](../oxide_builtins.md) | `crates/oxide_builtins` | 9 | `oxide_builtins_array`, `oxide_builtins_collections`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_intl`, `oxide_builtins_iterators`, `oxide_builtins_json`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_builtins_string`, `oxide_builtins_temporal`, `oxide_builtins_typed_arrays`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types` | `oxide_engine` |
| [oxide_props](../oxide_props.md) | `crates/oxide_props` | 10 | `oxide_async`, `oxide_kernel`, `oxide_types` | `oxide_vm` |
| [oxide_vm](../oxide_vm.md) | `crates/oxide_vm` | 11 | `oxide_async`, `oxide_props` | `oxide_cli`, `oxide_engine`, `oxide_host`, `oxide_test262` |
| [oxide_host](../oxide_host.md) | `crates/oxide_host` | 12 | `oxide_builtins_host`, `oxide_builtins_primitives`, `oxide_bytecode`, `oxide_kernel`, `oxide_log`, `oxide_runtime_api`, `oxide_types`, `oxide_vm` | `oxide_engine` |
| [oxide_engine](../oxide_engine.md) | `crates/oxide_engine` | 13 | `oxide_builtins`, `oxide_builtins_primitives`, `oxide_bytecode`, `oxide_compiler`, `oxide_emit`, `oxide_host`, `oxide_kernel`, `oxide_parser`, `oxide_runtime_api`, `oxide_types`, `oxide_vm` | `oxide_cli`, `oxide_test262` |
| [oxide_cli](../oxide_cli.md) | `crates/oxide_cli` | 14 | `oxide_async`, `oxide_builtins_host`, `oxide_bytecode`, `oxide_code_cache`, `oxide_compiler`, `oxide_engine`, `oxide_kernel`, `oxide_log`, `oxide_net`, `oxide_parser`, `oxide_runtime_api`, `oxide_types`, `oxide_vm` | - |
| [oxide_test262](../oxide_test262.md) | `crates/oxide_test262` | 14 | `oxide_builtins_module`, `oxide_builtins_typed_arrays`, `oxide_bytecode`, `oxide_compiler`, `oxide_emit`, `oxide_engine`, `oxide_kernel`, `oxide_log`, `oxide_net`, `oxide_parser`, `oxide_runtime_api`, `oxide_types`, `oxide_vm` | - |

## Internal dev-dependencies

These edges are test-only and do not affect layers or the normal dependency rules:

- `oxide_async`: `oxide_builtins`, `oxide_builtins_primitives`, `oxide_compiler`, `oxide_emit`, `oxide_host`, `oxide_ir`, `oxide_parser`, `oxide_test262`, `oxide_vm`
- `oxide_builtins`: `oxide_compiler`, `oxide_parser`, `oxide_vm`
- `oxide_cfg`: `oxide_emit`, `oxide_parser`
- `oxide_code_cache`: `oxide_compiler`, `oxide_parser`
- `oxide_compiler`: `oxide_code_cache`
- `oxide_dce`: `oxide_emit`, `oxide_parser`, `oxide_vm`
- `oxide_host`: `oxide_compiler`, `oxide_parser`
- `oxide_liveness`: `oxide_bytecode`, `oxide_emit`, `oxide_parser`
- `oxide_regalloc`: `oxide_compiler`, `oxide_dce`, `oxide_emit`, `oxide_parser`, `oxide_vm`
- `oxide_runtime_api`: `oxide_engine`
- `oxide_vm`: `oxide_builtins`, `oxide_builtins_core`, `oxide_builtins_host`, `oxide_builtins_module`, `oxide_builtins_primitives`, `oxide_builtins_typed_arrays`, `oxide_bytecode`, `oxide_compiler`, `oxide_emit`, `oxide_host`, `oxide_ir`, `oxide_kernel`, `oxide_parser`, `oxide_runtime_api`, `oxide_test262`, `oxide_types`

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
- `oxide_props` and `oxide_async` have no normal dependency on `oxide_vm`; `oxide_async` also has no normal dependency on the `oxide_builtins` umbrella crate.
- `oxide_ir` has no normal dependency on `oxide_emit`.
- `oxide_types` stays foundational: its only internal normal dependency is the layer-0 `oxide_log` crate. It does not depend on any parser, compiler, IR, emit, runtime, VM, or builtin crate.

No rule violations were found.
