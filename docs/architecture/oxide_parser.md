# oxide_parser — AST parsing entry point over oxc

`crates/oxide_parser` — layer 0; no internal normal dependencies.

## Responsibilities and boundaries

`oxide_parser` is the thin frontend boundary between source text and the rest of the engine.
It keeps parsing concerns in one crate and exposes the shared oxc AST vocabulary to consumers.

- It turns JavaScript source into an `oxc_ast::ast::Program` allocated in a caller-supplied `Allocator`.
- It provides `parse`, which lets syntax select script or module grammar and applies the sloppy call-LHS rewrite.
- It provides `parse_module`, which forces module grammar even when the source contains no `import` or `export`.
- It re-exports `oxc_ast::ast::*`, `Allocator`, `Span`, and `OxideError` so downstream crates name AST types through one path.
- It normalizes oxc diagnostics into `OxideError` values with a message and byte range, collecting the full error list in source order.
- It runs oxc semantic early-error checks after a syntactically clean parse.
- It removes only confirmed false-positive redeclaration diagnostics through `redeclaration_filter`.
- It provides `with_parse_allocator`, a reusable thread-local allocator scope for callers that parse and compile in one closure.
- It does not emit IR, compile, lower bytecode, cache compiled modules, or execute JavaScript, and it keeps no parse results across calls.

## Key entry points and types

- `parse(allocator: &'a Allocator, source: &'a str) -> Result<Program<'a>, Vec<OxideError>>`:
  applies `call_lhs_rewrite::rewrite_call_lhs` to the source, then parses with `SourceType::unambiguous()`.
- `parse_module(allocator: &'a Allocator, source: &'a str) -> Result<Program<'a>, Vec<OxideError>>`:
  parses with `SourceType::mjs()` forced and does not run the call-LHS rewrite.
- `with_parse_allocator<R, F>(f: F) -> R`: runs `f` with the thread-local `Allocator`, resetting it only at the outermost entry and restoring nesting depth on every exit.
- `OxideError { message: String, span: (usize, usize) }`: parse diagnostic type implementing `Display`, `Error`, and `From<OxcDiagnostic>`.
- `Allocator`, `Program` and other `oxc_ast::ast` nodes, and `Span`: re-exported AST types used by compiler, emitter, engine, CLI, and test runner code.
- `rewrite_call_lhs(source: &str) -> Cow<'_, str>` (internal, `src/call_lhs_rewrite.rs`): lexical source-to-source rewrite for sloppy bare-call assignment targets.
- `filter_semantic_diagnostics` (internal, `src/redeclaration_filter.rs`): read-only AST-backed adjudication of redeclaration diagnostics.
- `parse_with_source_type` (private, `src/lib.rs`): shared orchestrator for parser, panic handling, semantic checking, and filtering.

## Internal data flow

1. `parse` calls `call_lhs_rewrite::rewrite_call_lhs(source)`. A borrowed result is parsed in place; an owned result is copied into the caller's `Allocator` with `alloc_str`, and the resulting `&str` goes to `parse_with_source_type`. `parse_module` skips this step.
2. `parse_with_source_type` invokes `oxc_parser::Parser::new(allocator, source, source_type).parse()`.
3. If `ret.panicked` is set, any collected parser errors are converted and returned; when none exist, a single generic error with span `(0, 0)` is returned.
4. Otherwise, a non-empty `ret.errors` list is converted in order and returned as `Err`; parsing stops before semantic checking.
5. After a syntax-clean parse, `oxc_semantic::SemanticBuilder` runs with `with_check_syntax_error(true)` and pre-sized `Stats` bounded by `source.len() + 1` clamped to `u32::MAX`.
6. If semantic errors exist, `filter_semantic_diagnostics` runs before conversion to `OxideError`. If filtering leaves an empty list, the function returns `Ok(program)`; otherwise it converts the remaining errors and returns `Err`.
7. The filter first checks whether any diagnostic has the exact redeclaration message form ``Identifier `<name>` has already been declared``. If none matches, it returns the original error list unchanged without traversing the AST.
8. When a match exists, a read-only `Collector` traversal records function-declaration statement-list ownership and declaration chains for var, lexical, and class bindings.
9. Per-diagnostic verdicts require two label anchors and matching names. Confirmed false positives are removed; non-matching messages, missing labels, module programs, unmatched AST nodes, and true collisions keep the diagnostic.
10. The successful path returns `Ok(program)` with all AST nodes allocated in the supplied `Allocator`.

## Contracts and invariants

- **Mode split.** `parse` uses `SourceType::unambiguous()`: oxc classifies script versus module from syntax. `parse_module` always uses `SourceType::mjs()`, so module-only grammar and restrictions apply even without `import` or `export`. Module parsing never applies the call-LHS rewrite.
- **AST lifetime.** `Program<'a>` borrows both the supplied allocator and the caller's source text (`'a` spans both). When rewritten, the AST borrows the rewritten copy stored in that allocator. Downstream code must not retain AST nodes after the allocator is dropped or reset, and must not mix nodes from different allocators.
- **Rewritten source ownership.** If `rewrite_call_lhs` returns `Cow::Owned`, the rewritten text is allocated in the caller's allocator; `Program<'a>` then borrows that allocation for `'a` along with the allocator.
- **Thread-local reset rule.** `with_parse_allocator` resets the thread-local bump allocator only at depth zero before invoking `f`. Nested calls share the same allocator and do not reset, so ASTs from nested parses stay valid until the outer scope exits.
- **Panic-safe depth.** `DepthGuard` decrements the thread-local depth on normal return and during unwinding, so a panicking closure cannot leak depth and block a later root reset.
- **No AST escape.** The closure signature `for<'a> FnOnce(&'a Allocator) -> R` prevents returning an AST that borrows the allocator. Copying values or source text out of the scope is the caller's responsibility.
- **Diagnostic completeness.** Parse and semantic error vectors preserve collected order. `OxideError::from(OxcDiagnostic)` reads the first label as `(offset, offset + len)` and falls back to `(0, 0)` when labels are absent.
- **Filter ordering.** The semantic filter must run before `OxideError` conversion because conversion keeps only the first label and would discard the labels used for adjudication.
- **Rewrite gating.** The rewrite runs only for `parse` and only on scripts. It skips source with top-level `import` or `export`, strict top-level scripts, strict function, method, and arrow bodies identified by a leading `"use strict"` directive, and any source whose lexical scan fails.
- **Rewrite output.** Matched statement-start bare call-expression assignment targets, update targets, and `for (call() in/of ...)` heads are rewritten into a call statement followed by a `ReferenceError` throw.
- **Conservative rejection.** Parenthesized call targets, member calls, logical assignments, and forms the lexical scanner does not recognize are left untouched, so oxc still rejects them.
- **False-positive safety.** Filtering is narrow: only the exact redeclaration message shape is eligible, modules preserve every diagnostic, and any missing label or unmatched AST node retains the diagnostic. If oxc changes the wording, matching stops and the diagnostics are returned unchanged rather than accepting invalid programs.
- **No AST mutation.** The filter visitor is read-only and never rewrites the parsed `Program`.

## Module relationships

- [generated/deps.md](./generated/deps.md) records `oxide_parser` at layer 0 with no internal normal dependencies; its only dependencies are oxc crates.
- Its normal dependents are `oxide_compiler`, `oxide_emit`, `oxide_engine`, `oxide_cli`, and `oxide_test262`.
- Other crates use `oxide_parser` only as a dev-dependency in tests, including `oxide_cfg`, `oxide_dce`, `oxide_liveness`, `oxide_regalloc`, `oxide_builtins`, `oxide_vm`, and `oxide_code_cache`.
- `oxide_compiler::DefaultCompilerService` uses `parse`, `parse_module`, and `with_parse_allocator` for dynamic script, eval, and module compilation.
- `oxide_engine` uses the same helpers for `compile_with` and `compile_module_source`.
- `oxide_cli` server eval and the test262 module arm enter `with_parse_allocator` before parsing and compiling within their closures.
- [overview.md](./overview.md) places the parser at the start of the compilation pipeline; definitions for Parser, Program, and AST nodes are in [GLOSSARY.md](../GLOSSARY.md).

## Change points and verification

- Run `cargo nextest run -p oxide_parser` for the crate tests.
- Integration tests live in `tests/parse_smoke.rs` and `tests/redeclaration_tests.rs`; call-LHS rewrite unit tests are embedded in `src/call_lhs_rewrite.rs`.
- Changing `SourceType` selection, rewrite gating, or allocator reset behavior requires checking `parse`, `parse_module`, `with_parse_allocator`, and every caller that compiles inside the allocator closure.
- Changing semantic error handling requires preserving the filter-before-normalization order and the two-label assumption in `verdict`.
- Upstream oxc wording changes require revisiting `MSG_PREFIX` and `MSG_SUFFIX` in `src/redeclaration_filter.rs` and the expected messages in `tests/redeclaration_tests.rs`.
- Changes to diagnostic conversion must preserve the first-label span rule and `(0, 0)` fallback for label-less diagnostics.
- Keep the public re-exports stable or update downstream imports; downstream crates name AST types through `oxide_parser` paths.
- Update [overview.md](./overview.md) if the parse entry contract, source-type split, or pipeline order changes.

## Known gaps

- The call-LHS rewrite is a lexical scanner, not a full parser: unrecognized or ambiguous forms fall back to normal oxc rejection, so only the explicitly matched statement-start shapes are accepted under sloppy script semantics.
- Redeclaration false-positive filtering recognizes one fixed diagnostic message shape; other semantic diagnostics are preserved without AST adjudication.
