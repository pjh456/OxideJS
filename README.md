<div align="center">
  <img src="docs/assets/oxidejs-logo.svg" width="250" alt="OxideJS logo" />

  <h1>OxideJS</h1>

  <p><strong>A lightweight Rust JavaScript engine for short-lived, high-frequency execution.</strong></p>

  <p>
    <img alt="Rust" src="https://img.shields.io/badge/Rust-1.80%2B-orange?style=for-the-badge&logo=rust" />
    <img alt="Platform" src="https://img.shields.io/badge/Platform-Linux%20first-blue?style=for-the-badge" />
    <img alt="Engine" src="https://img.shields.io/badge/Engine-Rust%20bytecode%20VM-success?style=for-the-badge" />
    <img alt="License" src="https://img.shields.io/badge/License-MITNC--1.0-lightgrey?style=for-the-badge" />
  </p>
</div>

[中文](docs/README-zh.md)

OxideJS is a self-contained JavaScript engine written in Rust for workloads that start quickly, run briefly, and repeat often: agent tool calls, script sandboxes, data transformation pipelines, and embedded runtimes. It implements a practical ECMAScript subset with its own bytecode, register-based virtual machine, object model, shared runtime kernel, native built-ins, CLI, persistent server, and test262 runner.

## Status

Active development, pre-1.0. The Rust workspace provides the parser, compiler pipeline, virtual machine, built-ins, CLI with persistent server, and conformance runner. Execution is interpreted from bytecode; there is no JIT tier. Compatibility is measured with the bundled test262 runner, and the latest recorded snapshot lives in [docs/generated/test262-report.md](docs/generated/test262-report.md) as a measurement tied to its command, build profile, and revision, not a permanent guarantee.

## Features

- **Rust workspace**: 21 crates covering parsing, compilation, runtime execution, built-ins, command-line tooling, and conformance testing.
- **Custom engine**: bytecode built in-house, a 256-slot register VM, NaN-boxed 64-bit `JsValue`, shape-based hidden classes, and inline caches for property access.
- **Multi-pass compiler**: an `oxc`-based parser, AST-to-IR emission, constant folding, CFG construction, liveness analysis, dead-code elimination, register allocation, call-window encoding, and module flattening.
- **Shared kernel, isolated sessions**: a process-wide `KernelCore` shares interned keys, shapes, compiled modules, and property templates. Each VM owns a `KernelSession` with its built-in world and global state, plus a non-moving mark-sweep session GC, so warmed VMs can be reused safely.
- **Practical ECMAScript surface**: standard built-ins, modules, closures, classes, generators and async functions, promises and top-level await, `eval`, `with`, `Temporal`, typed arrays, `Atomics`, `Proxy`/`Reflect`, and `DisposableStack`.
- **Tooling**: the `oxide` binary offers `eval`, `run`, `compile`, `bench`, REPL, and persistent server management; `test262-runner` executes the compatibility suite.

## Quick start

Install Rust 1.80 or newer, `cargo-nextest`, and Python 3. On x86_64 Linux the workspace configuration also expects `sccache` and `mold`. Run `bash scripts/setup_dev.sh` once after cloning to configure hooks and check local tools.

```bash
# Build the workspace
cargo build --workspace

# Run unit and integration tests for a crate
cargo nextest run -p oxide_vm

# Evaluate an inline expression
cargo run --release -p oxide_cli -- eval "1 + 2"

# Run a JavaScript file
cargo run --release -p oxide_cli -- run tests/stress/arith_ops.js
```

See [DEVELOPMENT.md](docs/DEVELOPMENT.md) for setup and quality checks, [TESTING.md](docs/TESTING.md) for crate tests and test262 modes, and [BENCHMARKING.md](docs/BENCHMARKING.md) for benchmark and baseline rules.

## Architecture

```text
JavaScript source
      |
      v
oxide_parser (oxc AST) -> oxide_emit (IR) -> oxide_fold
      |
      v
optional DCE -> CFG/liveness -> precise DCE -> register allocation -> call windows
      |
      v
lower to bytecode -> flatten submodules -> CodeForge cache
      |
      v
VmPool -> Vm (registers, call frames, session GC) -> JsValue
```

The workspace separates shared foundations, compiler passes, runtime components, and entry points into layers with explicit dependency direction. `KernelCore` is shared across VMs through `Arc`, while each `Vm` keeps thread-affine session state. The crate index and cross-crate contracts are documented in [docs/architecture/README.md](docs/architecture/README.md) and [docs/architecture/overview.md](docs/architecture/overview.md).

## Persistent server

`oxide server start` launches a detached daemon on loopback TCP port `4242` that reuses warmed VM pools, authenticated by a local sidecar token. `oxide server start --rm` runs an independent process with a unique socket path and an idle timeout. Status, health, logs, forge inspection, restart, cleanup, and watchdog commands are covered in [SERVER.md](docs/SERVER.md), with the frame contract in [docs/spec/server-protocol.md](docs/spec/server-protocol.md).

## Documentation

- [Architecture](docs/architecture/README.md) and [architecture overview](docs/architecture/overview.md)
- [Glossary](docs/GLOSSARY.md)
- [Onboarding](docs/ONBOARDING.md)
- [Development](docs/DEVELOPMENT.md)
- [Testing](docs/TESTING.md) and [Compatibility](docs/COMPATIBILITY.md)
- [Benchmarking](docs/BENCHMARKING.md)
- [CLI reference](docs/CLI.md)
- [Embedding in Rust](docs/EMBEDDING.md)
- [Persistent server](docs/SERVER.md)
- [Security and sandbox boundaries](docs/SECURITY.md)
- [Deployment](docs/DEPLOYMENT.md)
- [Roadmap](docs/ROADMAP.md)
- [Contributing](CONTRIBUTING.md) and [commit style](docs/commit-style.md)
- [Architecture decision records](docs/adr/)

## License

OxideJS is released under the MIT + NO CLAUDE License (MITNC-1.0): MIT-style permissions apply to everyone except Anthropic, PBC, its affiliates, and parties or automated systems acting on their behalf, with text and data mining rights reserved. See [LICENSE](LICENSE).
