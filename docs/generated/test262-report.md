# test262 Report

## Snapshot: 2026-12-21 (release, revision 57a842b9)

This page records one full supervised test262 run. The numbers describe the tested
revision and configuration above; they are not a guarantee for other revisions, build
profiles, or runner options. See [TESTING.md](../TESTING.md) for how to run the suite,
[COMPATIBILITY.md](../COMPATIBILITY.md) for what compatibility means, and
[architecture/oxide_test262.md](../architecture/oxide_test262.md) for runner internals.

### Run configuration

| Setting | Value |
|---|---|
| Measurement date | 2026-12-21 |
| Tested revision | 57a842b9 |
| Build profile | release |
| Supervisors | 16 |
| Window size | 3300 |
| Per-test timeout | 10 s |
| Wall time | about 14 min 22 s (13:40:14 to 13:54:36 UTC) |

Command:

```bash
OXIDE_TEST262_SUPERVISORS=16 OXIDE_TEST262_WINDOW=3300 \
  target/release/test262-runner --supervise tests/test262/test
```

### Totals

| Metric | Count |
|---|---:|
| Discovered test files | 53,598 |
| Aggregate total | 53,599 |
| Pass | 45,150 |
| Fail | 2,062 |
| Skip | 6,387 |
| Pass rate | 84.24% |

The aggregate total is one higher than the discovered file count because the known crash
case `built-ins/TypedArray/prototype/set/target-grow-mid-iteration.js` produces one
duplicate skip count during supervisor recovery; counting unique files gives 53,598.
Pass rate is pass divided by the aggregate total.

### Failure categories

| Category | Count |
|---|---:|
| vm: other | 1,463 |
| other | 371 |
| vm: not callable | 183 |
| vm: IC_GET_PROP on non-object | 31 |
| vm: not defined | 7 |
| compile: other | 6 |
| expected runtime error | 1 |
| **Total** | **2,062** |

### Top failing directories

| Directory | Failures |
|---|---:|
| statements/class/elements | 96 |
| built-ins/Array/fromAsync | 95 |
| expressions/class/elements | 83 |
| ZonedDateTime/prototype/equals | 55 |

### Timeouts and crashes

| Test | Result |
|---|---|
| built-ins/Iterator/zip/basic-longest.js | Timeout, 10,004 ms |
| built-ins/TypedArray/prototype/copyWithin/coerced-values-end-detached-prototype.js | Timeout, 10,004 ms |
| built-ins/TypedArray/prototype/copyWithin/coerced-values-start-detached.js | Timeout, 10,003 ms |
| built-ins/TypedArray/prototype/set/target-grow-mid-iteration.js | Crash, 1 occurrence; also recorded as one supervised skip |

The timeout and crash list has five records across these four tests; the crash case
accounts for two records (the crash and the recovery skip).
