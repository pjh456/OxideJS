# Embedding OxideJS in Rust

OxideJS is usable as a Rust library through `oxide_engine`, `oxide_kernel`, `oxide_compiler`,
`oxide_vm`, and `oxide_types`. The stable high-level surface is `oxide_engine::Engine`; lower
crates expose compilation and VM details for callers that need custom execution control.

## Minimal example

Add the workspace crates as path dependencies in a local project:

```toml
[dependencies]
oxide_compiler = { path = "../OxideJs/crates/oxide_compiler" }
oxide_engine = { path = "../OxideJs/crates/oxide_engine" }
oxide_kernel = { path = "../OxideJs/crates/oxide_kernel" }
oxide_types = { path = "../OxideJs/crates/oxide_types" }
oxide_vm = { path = "../OxideJs/crates/oxide_vm" }
```

Create an engine and evaluate source:

```rust
use oxide_engine::Engine;
use oxide_kernel::kernel::KernelConfig;

fn main() -> Result<(), String> {
    let engine = Engine::new(KernelConfig::standard());
    let value = engine.eval("1 + 2")?;
    println!("{value}");
    Ok(())
}
```

`Engine::new` creates a `KernelCore` and a `VmPool` with the configured minimum and maximum
pool sizes. `Engine::eval` parses, compiles through `CodeForge`, borrows a VM from the pool,
runs the module, and returns the completion `JsValue` or an error string.

## Compile and execute separately

Use `compile` or `compile_with` to reuse an `Arc<CompiledModule>` across executions:

```rust
use oxide_compiler::Compiler;
use oxide_engine::Engine;
use oxide_kernel::kernel::KernelConfig;

let engine = Engine::new(KernelConfig::standard());
let module = engine.compile("function add(a, b) { return a + b; } add(1, 2)")?;

let mut guard = engine.spawn();
let value = guard.vm_mut().run(&module)?;
```

`Engine::compile_with` accepts a caller-built `Compiler`, allowing flags such as
`with_dce(false)`, `with_regalloc(false)`, or `with_repl_persist(true)`. Compiled script
modules are cached by source-text hash in `KernelCore::code_forge`. Do not share one cache
key across different compiler flag configurations for identical source.

For a VM that is not borrowed from the pool, call `engine.new_vm()`. It receives the same
shared kernel and an injected `DefaultCompilerService`, so dynamic `eval` and `Function`
construction work. The caller owns the VM and must keep it on its creating thread.

## Modules

Compile an ES module with a file path when imports are relative to disk:

```rust
let engine = oxide_engine::Engine::new(oxide_kernel::kernel::KernelConfig::standard());
let module = engine.compile_module_source(
    "export const answer = 42;",
    "/tmp/project/entry.mjs",
)?;
```

`Engine::compile_module_source` uses `FileModuleLoader`, which resolves relative specifiers
against the importing module directory, strips a leading `/` for absolute source paths, and
maps `type` import attributes for JSON, text, and bytes modules. Module compilation bypasses
`CodeForge` because the result depends on paths and the module loader as well as source text.

## Runtime configuration and limits

`KernelConfig` controls pool bounds, step and allocation limits, call depth, session GC
threshold, code-cache capacity, interner rebuild threshold, and subsystem log levels. Use
`KernelConfig::minimal()` for tests or small tools and `KernelConfig::standard()` for a
long-running service. Limits are enforced by the VM at runtime; execution failures return
error strings from `Vm::run` and `Engine::eval`.

For sandboxing, treat JavaScript source as untrusted input: configure limits, avoid exposing
host capabilities, and run the process under OS isolation when stronger guarantees are needed.
See [SECURITY.md](SECURITY.md).

## Threading and lifecycle

- `Vm` and its `Realm` contain thread-affine session state and are not `Send`. Create, use,
  and drop a VM on one thread.
- `KernelCore` is shared through `Arc` across VMs and threads; shared forges are thread-safe.
- A pool should be created and used on the owning thread of its VMs. The server's worker
  threads each create their own `VmPool` while sharing one `KernelCore`.
- Borrowed VMs must be returned through `VmGuard`; dropping the guard resets a clean VM and
  discards a dirty one.
- A `KernelCore` has a fixed realm-id budget of 512 and cannot be rebuilt while VMs are live.
  Long-running hosts that create many engines or workers must rebuild the kernel at a safe
  boundary.

## API stability

The workspace is pre-1.0. `Engine` is the recommended embedding entry point; lower crates
(`oxide_vm`, `oxide_compiler`, `oxide_emit`, `oxide_bytecode`) expose internal structures that
may change as the engine evolves. Pin the repository revision you build against and update
call sites when upgrading.

## Related documentation

- [architecture/oxide_engine.md](architecture/oxide_engine.md): engine ownership and methods
- [architecture/oxide_vm.md](architecture/oxide_vm.md): VM, pool, realm, and GC contracts
- [architecture/oxide_runtime_api.md](architecture/oxide_runtime_api.md): `VmHost` and
  `CompilerService` boundaries
- [SECURITY.md](SECURITY.md): trust model and limits
- [SERVER.md](SERVER.md): persistent process host
