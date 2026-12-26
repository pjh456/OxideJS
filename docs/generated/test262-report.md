# test262 Report

## Snapshot: 2026-12-26 (release, revision 1c72b30b)

This page records one full supervised test262 run. The numbers describe the tested
revision and configuration above; they are not a guarantee for other revisions, build
profiles, or runner options. See [TESTING.md](../TESTING.md) for how to run the suite,
[COMPATIBILITY.md](../COMPATIBILITY.md) for what compatibility means, and
[architecture/oxide_test262.md](../architecture/oxide_test262.md) for runner internals.

### Run configuration

| Setting | Value |
|---|---|
| Measurement date | 2026-12-26 |
| Tested revision | 1c72b30b |
| Build profile | release |
| Supervisors | 128 |
| Window size | 425 |
| Per-test timeout | 10 s (child watchdog 5 s) |
| Wall time | about 10 min |

Command:

```bash
OXIDE_TEST262_SUPERVISORS=128 OXIDE_TEST262_WINDOW=425 \
  target/release/test262-runner --supervise tests/test262/test
```

### Totals

| Metric | Count |
|---|---:|
| Discovered test files | 53,598 |
| Aggregate total | 53,599 |
| Pass | 45,850 |
| Fail | 2,439 |
| Skip | 5,310 |
| Pass rate | 85.54% |

The aggregate total is one higher than the discovered file count because the known crash
case `built-ins/TypedArray/prototype/set/target-grow-mid-iteration.js` produces one
duplicate skip count during supervisor recovery; counting unique files gives 53,598.
Pass rate is pass divided by the aggregate total.

### Failure categories

| Category | Count |
|---|---:|
| vm: other | 1,839 |
| other | 371 |
| vm: IC_GET_PROP on non-object | 125 |
| vm: not callable | 90 |
| remaining minor | 14 |
| **Total** | **2,439** |

### Top failing directories

| Directory | Failures |
|---|---:|
| statements/class/elements | 96 |
| built-ins/Array/fromAsync | 95 |
| expressions/class/elements | 83 |
| NumberFormat/prototype/format | 60 |
| ZonedDateTime/prototype/equals | 57 |

### Timeouts and crashes

| Test | Result |
|---|---|
| built-ins/Iterator/zip/basic-longest.js | Timeout, 10,004 ms |
| built-ins/TypedArray/prototype/copyWithin/coerced-values-end-detached-prototype.js | Timeout, 10,004 ms |
| built-ins/TypedArray/prototype/copyWithin/coerced-values-start-detached.js | Timeout, 10,003 ms |
| built-ins/TypedArray/prototype/set/target-grow-mid-iteration.js | Crash, 1 occurrence; also recorded as one supervised skip |

The timeout and crash list has five records across these four tests; the crash case
accounts for two records (the crash and the recovery skip).
