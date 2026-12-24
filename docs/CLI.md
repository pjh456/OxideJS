# CLI

The `oxide` binary is built from `oxide_cli`. It provides one-shot execution, compilation,
benchmarks, an interactive REPL, and persistent server management. The binary version includes
the short Git commit injected at build time.

## Global options

```bash
oxide [OPTIONS] [COMMAND]
```

| Option | Effect |
|---|---|
| `-v`, `--verbose` | Set engine subsystem logs to info for this command |
| `-q`, `--quiet` | Disable engine subsystem logs for this command |
| `--profile` | Print counter snapshots (GC, IC, session heap, instructions) to stderr |
| `-V`, `--version` | Print version and injected commit hash |
| `-h`, `--help` | Print help |

When no subcommand is given, `oxide` starts the interactive REPL. Global logging flags apply
to engine commands; the server command path uses its own logging setup.

## Commands

### `eval`

Evaluate inline source with REPL semantics and print the completion value.

```bash
oxide eval "1 + 2"
oxide eval --trace "function f(){return 1}; f()"
```

`--trace` writes one line per executed instruction to stderr (`pc`, opcode, operands).

### `run`

Execute a file as a script. `.mjs` files always compile with module grammar; other extensions
use unambiguous script/module detection.

```bash
oxide run tests/stress/arith_ops.js
oxide run --repeat 5 script.js
oxide run --trace script.js
```

`--repeat N` executes the same file N times and stops on the first failure, returning the
failure exit code. `run` does not print the final completion value.

### `compile`

Compile source and print the resulting module representation.

```bash
oxide compile -e "1 + 2"
oxide compile script.js
oxide compile --no-dce -e "1 + 2"
oxide compile --no-regalloc script.js
```

Provide exactly one of `-e/--expr` or a file path. `--no-dce` disables conservative DCE;
`--no-regalloc` disables the liveness/precise-DCE/register-allocation chain for debugging.
Debug flags produce different bytecode and should not be used for benchmark comparisons.

### `bench`

Run benchmarks against `tests/stress/` or the allocated bench modes.

```bash
oxide bench js
oxide bench js --filter arith_ops
oxide bench js --warmup 2 --iterations 10
oxide bench js --update-baseline
oxide bench rust
oxide bench leak
oxide bench js --sample 4096 --sample-top 10
```

| Option | Default | Meaning |
|---|---:|---|
| `mode` | `js` | `js`, `rust`, or `leak` |
| `--filter <name>` | none | Run matching stress cases only |
| `--warmup <n>` | 2 | Warmup iterations |
| `--iterations <n>` | 10 | Measured iterations |
| `--update-baseline` | off | Rewrite `benchmark_baseline.json` with results |
| `--sample <period>` | 0 | Instruction-cycle sampling period; 0 off, otherwise power of two |
| `--sample-top <k>` | 10 | Histogram top-K size |

See [BENCHMARKING.md](BENCHMARKING.md) for deterministic columns, wall-time rules, and A/B
discipline.

### `test`

The `test` subcommand is a placeholder; it reports that the command is not implemented and
exits with failure. Use `oxide_test262` or crate tests instead.

### `server`

Manage the persistent server process.

```bash
oxide server start
oxide server start --workers 4 --host 127.0.0.1 --port 4242
oxide server start --rm --idle-timeout 30
oxide server status
oxide server health
oxide server info
oxide server version
oxide server stop
oxide server restart
oxide server cleanup
oxide server log --level warn --lines 100
oxide server log --follow
oxide server forge code --clear-cache
oxide server forge object
oxide server forge string --lookup foo
oxide server forge property --gc
oxide server watchdog --workers 4
```

`start` defaults to a detached persistent daemon on loopback TCP port 4242. `--rm` starts an
independent process with a unique socket path, no sidecar registration, and an idle timeout;
without `--port`, `--rm` uses a Unix socket. `--workers` overrides the worker thread count.
`--foreground` is an internal flag for the daemon child process.

`forge` targets are `code` (bytecode LRU), `object` (shape table), `string` (interner), and
`property` (property templates). `--gc`, `--clear-cache`, and `--lookup <key>` send the
corresponding query actions. `log` reads the well-known server log; `--level` accepts
`error`, `warn`, `info`, or `debug`.

Detailed lifecycle, well-known paths, and protocol behavior are in [SERVER.md](SERVER.md) and
[server-protocol.md](spec/server-protocol.md).

### REPL

Run `oxide` with no subcommand. The REPL uses line editing, bracket-balance multiline input,
and `.exit`/`.quit` to leave. It keeps a persistent VM and persistent top-level compilation
so `let`/`const` bindings remain observable across entries.

## Exit behavior

- Successful commands return status `0`.
- Argument validation, parse/compile errors, runtime failures, and failed server operations
  return a nonzero exit status with a diagnostic on stderr.
- `run --repeat` stops at the first failed iteration and returns that failure code.
- `server` control commands return nonzero when the server is missing, refuses the request,
  or returns an error frame.

## Related documentation

- [architecture/oxide_cli.md](architecture/oxide_cli.md): implementation structure
- [SERVER.md](SERVER.md): persistent server operations
- [BENCHMARKING.md](BENCHMARKING.md): benchmark and baseline rules
- [TESTING.md](TESTING.md): test262 runner usage
