# Security and Sandbox Boundaries

OxideJS executes JavaScript in the same process as its host when embedded, and in a local
server process when using `oxide server`. Treat JavaScript source, module files, and network
frames as untrusted input unless your deployment explicitly trusts them.

## Trust model

- **Trusted:** the Rust host application, repository code, engine binaries, configuration
  files, and local CLI arguments chosen by the operator.
- **Untrusted by default:** JavaScript source evaluated through `eval`, `run`, `Engine`, or
  the server protocol; test262 corpus inputs; module files loaded from disk; and external
  clients connecting to the server.
- **Not a security boundary:** the `oxide` CLI process, the persistent server process, and an
  embedding application share the operating-system permissions of their user. Logical
  isolation between VMs is not an OS sandbox or a multi-tenant security boundary.

## Runtime limits

`KernelConfig` provides execution controls enforced by the VM:

- `max_steps` limits executed instructions per run;
- `max_alloc_bytes` bounds session allocation;
- `max_call_depth` limits recursive call depth;
- session GC thresholds and allocation accounting bound heap growth;
- the server's `eval` request can supply a per-request `max_steps`.

These limits prevent common accidental runaway scripts and resource exhaustion. They do not
prevent a host or OS-level attack by code with access to unsafe native bugs, and they do not
restrict filesystem or network access unless the host removes those capabilities.

## Capability boundaries

- **Modules and files.** `Engine::compile_module_source` uses `FileModuleLoader`, which reads
  local files relative to the importing module or from stripped leading-slash paths. Do not
  expose module loading to untrusted users without restricting the process's filesystem
  permissions or running in an OS sandbox.
- **Host objects.** The engine exposes the standard built-ins plus the minimal `$262` test
  host object. Browser DOM and Node.js host APIs are not provided. Built-in `EventTarget`,
  messaging, and worker features run within the process and its VM/thread infrastructure.
- **Persistent server.** The server defaults to loopback TCP (`127.0.0.1:4242`) and requires
  the sidecar shared token on every connection. There is no TLS, user authentication, or
  per-client authorization. Binding to a non-loopback host exposes a local evaluation service
  to that network; use OS firewall, isolation, or a reverse proxy with authentication if
  remote access is required.
- **Sidecar and logs.** Sidecar identity files contain the shared token and are created with
  owner-only permissions. Protect the temporary directory and avoid copying sidecars to
  untrusted locations. The server log can contain source or error text; treat it as sensitive
  operational data.
- **Independent `--rm` mode.** It uses a process-unique endpoint and no sidecar; access
  depends on the endpoint's filesystem permissions (Unix socket) or TCP host binding. It still
  uses the same shared-token authentication on connections.

## Known limitations

- The engine is not a hardened browser sandbox. Vulnerabilities in parsing, bytecode
  execution, GC, unsafe pointer handling, or native built-ins could escape the interpreter's
  logical isolation and affect the host process.
- Execution limits are configured per VM/engine; a host must choose values appropriate for
  its workload and monitor failures. The CLI defaults are convenience settings, not a
  universal untrusted-code policy.
- The persistent server protocol is intended for local control and evaluation. Run each
  untrusted tenant or workload in a separate OS process/container with restricted
  capabilities and resources when isolation is required.
- There is no built-in telemetry or remote attestation. Operators own process supervision,
  filesystem permissions, network controls, and log retention.

## Reporting vulnerabilities

If you find a security issue, avoid publishing exploit details in a public issue before the
maintainers have had a chance to respond. Report it through the repository's private security
contact or a private maintainer channel, and include the affected revision, build profile,
reproduction steps, and impact. For ordinary correctness or crash bugs without a security
impact, use the normal issue tracker.

## Deployment checklist

- Run untrusted workloads under a dedicated OS user or container with minimal filesystem and
  network access.
- Set explicit `max_steps`, `max_alloc_bytes`, and `max_call_depth` for untrusted input.
- Keep the server bound to loopback unless remote access is required and protected.
- Restrict permissions on sidecars, logs, and temporary directories; remove stale files with
  `oxide server cleanup`.
- Review changes touching `unsafe`, GC roots, native payload boxes, and server framing with
  focused tests and the ASan gate.
