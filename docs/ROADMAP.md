# Roadmap

This roadmap describes the delivery order for OxideJS. It uses the terms defined in
[GLOSSARY.md](GLOSSARY.md) and follows [architecture/overview.md](architecture/overview.md).
Milestones are ordered by dependency rather than dates; a milestone is complete when every
exit criterion is met. Status is Done, In progress or Planned.

## Current status

M0 core engine and tooling is done. M1 conformance and language completeness is in progress:
the engine parses and executes a broad ECMAScript subset, while `Intl` remains an initial
skeleton and `WeakSet`, `WeakRef` and `FinalizationRegistry` are stubs that throw `TypeError`.
M2 runtime, embedding and operational hardening and M3 distribution and ecosystem readiness
are planned.

Compatibility numbers are measurements for a specific revision, build profile and runner
configuration. The test262 snapshot in
[docs/generated/test262-report.md](generated/test262-report.md) is one measurement, not a
roadmap guarantee. See [COMPATIBILITY.md](COMPATIBILITY.md) for what is not promised.

## Scope guard

OxideJS is a Rust JavaScript engine workspace embedded in a host process or local server.
The following are non-goals for this roadmap:

- Browser DOM APIs, Node.js compatibility layers, and Node-style package management or
  filesystem and network standard libraries exposed to JavaScript.
- A multi-tenant hosted server, OS-level sandbox, or remote REPL security boundary.
- A general JIT compiler or native-code cache; execution stays interpreted from bytecode,
  and no JIT is claimed as delivered.
- Guaranteed dates, percentages, or full conformance to any ECMAScript edition or host
  environment, and non-Linux support beyond best-effort portability for now.

## M0 Core engine and tooling

Status: Done

Goal: build the parser, compiler, bytecode VM, built-ins, CLI and conformance runner with
stable crate boundaries.

Deliverables:

- Workspace crates covering parsing, IR, passes, bytecode, kernel, built-ins, VM, engine and CLI.
- Register-based bytecode VM with closures, classes, generators, async functions, Promises,
  modules, exceptions, `eval`, `with`, and non-moving session GC.
- Native ECMAScript built-ins, event and messaging features, `Temporal`, an `Intl` skeleton.
- `oxide` CLI with REPL, persistent local server and benchmarks; `test262-runner` with
  parallel, supervised, safe and remote modes.
- Architecture, compatibility, security, deployment, embedding and testing docs.

Exit criteria:

- Scripts, modules and the REPL run through one compile-and-execute pipeline.
- Crate boundaries keep built-ins independent of the VM and pass crates independent of both.
- The documented CLI, server and runner commands work on Linux.

## M1 Conformance and language completeness

Status: In progress

Goal: close remaining ECMAScript semantic gaps and reduce known test262 failure clusters
without promising a fixed coverage figure.

Deliverables:

- Focused fixes for parser, compiler and VM semantics, guided by grouped test262 failure
  categories rather than one headline number.
- A real `Intl` implementation with locale data and formatting behavior.
- `WeakSet`, `WeakRef` and `FinalizationRegistry` integrated with session GC.
- Test262 reporting that states the revision, build profile, command and runner settings.

Exit criteria:

- Known failure clusters are fixed or documented in [COMPATIBILITY.md](COMPATIBILITY.md).
- `Intl`, `WeakSet`, `WeakRef` and `FinalizationRegistry` no longer appear as stubs.
- Any published compatibility figure links to a reproducible command and configuration.

## M2 Runtime, embedding and operational hardening

Status: Planned

Goal: make the engine predictable to embed and operate as a local evaluation service.

Deliverables:

- Resource-limit and security validation across `max_steps`, `max_alloc_bytes`,
  `max_call_depth`, allocation accounting and server per-request limits.
- A documented public embedding API for `Engine` covering compilation, execution, modules,
  errors and configuration, with clear stability expectations.
- GC and memory-safety confidence through focused GC tests, payload tracing checks and the
  ASan gate on `unsafe` and GC-sensitive paths.
- A stable local server protocol with explicit versioning, bounded framing, and documented
  sidecar and watchdog behavior in [SERVER.md](SERVER.md).

Exit criteria:

- Limits prevent common runaway scripts and have tests showing enforcement.
- Embedding examples compile against the documented API without internal crate details.
- GC tests and the ASan gate pass, with known limits documented in [SECURITY.md](SECURITY.md).
- Protocol changes follow a compatibility rule, and malformed frames return errors.

## M3 Distribution and ecosystem readiness

Status: Planned

Goal: make releases reproducible to build, install and evaluate without a development checkout.

Deliverables:

- Reproducible release artifacts for `oxide` and `test262-runner` from a pinned revision.
- Install and deployment packaging guidance, with a service unit example and upgrade and
  rollback steps aligned with [DEPLOYMENT.md](DEPLOYMENT.md).
- Documentation and tooling polish: onboarding, CLI reference, testing instructions and
  generated docs kept consistent with the code.

Exit criteria:

- A clean Linux host can build or install release binaries using only documented steps.
- Upgrade and rollback procedures are verified against the packaged binaries.
- Documentation links resolve and describe shipped behavior without development-only state.
