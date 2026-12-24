# Commit Message Style Guide

All commits follow these rules. The `commit-msg` hook enforces the header and basic
body format. Write every message as public changelog text.

## Allowed types

Use exactly one of these 11 types:

| Type | Use when |
| --- | --- |
| `feat` | Adds a new user-visible capability. |
| `fix` | Corrects wrong behavior. |
| `docs` | Changes documentation or comments only. |
| `style` | Changes formatting only, with no behavior change. |
| `refactor` | Restructures code without changing behavior or speed. |
| `perf` | Makes code faster or use less memory. Requires `Numbers`. |
| `test` | Changes tests or test fixtures only. |
| `build` | Changes dependencies, build configuration, or versions. |
| `ci` | Changes pipeline configuration or scripts only. |
| `chore` | Performs housekeeping, bookkeeping, or benchmark baselines. |
| `revert` | Reverts an earlier commit. |

Pick the type by the commit's main purpose. Do not invent prefixes or put a file or
component name before the colon as a scope. Split unrelated changes into separate
commits instead of writing an umbrella message.

## Subject line

The first line must match `<type>: <subject>` or `<type>!: <subject>`. Use `!` only
for a breaking change, always with a `BREAKING CHANGE:` footer.

- The entire first line, including type, colon, and `!`, is at most 50 characters.
- Write the subject in English as an imperative: a concrete verb and object,
  optionally stating the result.
- Start the subject lowercase, except for proper nouns and code identifiers.
- Do not end the subject with a period.
- Do not use vague wording, including `update`, `improve`, `misc`, `wip`,
  `various changes`, `fix bug`, `address feedback`, `handle`, `clean up`, or
  `tweak`, in any common inflection. This applies even when a concrete object
  follows.

## Body

Every commit requires a non-empty body. Separate the subject from the body with one
blank line, and separate paragraphs or labeled sections with exactly one blank line.
Every body line is at most 72 columns. Write plain English explaining what changed
and why, not just restating the subject. Expand nonstandard abbreviations and
internal shorthand on first use; common acronyms and established domain terms may
stay.

### Type-specific structure

Required sections appear in the order shown; optional sections appear only when
useful.

- `feat`: `Motivation`, then `Design`. Optional: `Alternatives`.
- `fix`: `Problem`, then `Root cause`, then `Fix`. Optional: `Impact`.
- `refactor`: `Motivation`, then `Change`. Optional: `Numbers`.
- `perf`: `Motivation`, then `Change`, then `Numbers`. `Numbers` is required and
  gives measured before-and-after results.

Sections use a label, a colon, and complete sentences, such as
`Motivation: callers could not tell a missing path from a wrong-typed one.`

A trivial diff may use one short plain paragraph instead of labeled sections. A
trivial diff has a single hunk and one local change, with no public interface change
and no design trade-off. This exception applies only to `feat`, `fix`, and
`refactor`, never to `perf`.

Plain types (`docs`, `style`, `test`, `build`, `ci`, `chore`, and `revert`) always
use one plain paragraph with no labeled sections.

## Footers

Separate the footer block from the body by one blank line. Only these footers are
allowed, in this order:

1. `This reverts commit <full commit hash>.` on revert commits.
2. Issue references such as `Closes #123`, `Fixes #123`, or `Refs #123`, one per
   line, or comma-separated on one line.
3. `BREAKING CHANGE: <what breaks and how to migrate>`.
4. A `Signed-off-by` sign-off only when the repository or a required workflow
   mandates it.

Do not add attribution, co-author, generated-by, or tool trailers such as
`Co-Authored-By:` or `Generated-with:`. Only `BREAKING CHANGE:` may wrap onto
continuation lines. A breaking change requires both `!` in the subject and a
`BREAKING CHANGE:` footer on the commit that introduces it. Never add either marker
to a safe change or to a version bump commit.

### Reverts

Drop the original type prefix and keep the rest of the original subject, as in
`revert: <original subject>`. Write one plain paragraph explaining why the commit
is reverted and what behavior returns, then add `This reverts commit <full sha>.`
as the footer. Add issue references or `BREAKING CHANGE:` after it only when they
apply.

## Version bumps

Version bumps are standalone commits with the exact subject
`build: bump version to X.Y.Z`. The body lists the changes shipped in the release.
Do not mix a bump with code changes. Use semantic versioning: breaking changes bump
the major version, features the minor, and fixes and performance improvements the
patch. Before 1.0, follow repository convention or treat breaking changes and
features as minor and fixes and performance improvements as patch. Plain commits
(`docs`, `style`, `test`, `build`, `ci`, `chore`, and `revert`) do not bump versions
on their own.

## Examples

A valid full commit:

```
feat: add JSON path lookup with typed errors

Motivation: callers could not distinguish an absent path from a value
with the wrong type, so both cases silently fell back to defaults.

Design: find returns a Result carrying a lookup error that separates
missing paths from type mismatches. The existing get function remains as
an optional facade.
```

A valid breaking change:

```
feat!: require an explicit cache directory

Motivation: concurrent processes shared an implicit cache directory.

Design: read the cache directory from a command-line flag or environment
variable and fail at startup when neither is set.

BREAKING CHANGE: running without the flag or variable now exits with
status 2. Set the flag or variable to migrate.
```

An invalid message:

```
fix(kernel/vm): update handler to misc tweaks.
```

Why it fails: it adds a scope, uses banned vague words (`update`, `misc`, `tweaks`),
and ends with a period. It also lacks a body and names no concrete behavior change.

## Self-check

- [ ] Type is one of the 11 allowed values and matches the change.
- [ ] Subject has no scope, fits 50 characters, and is imperative English.
- [ ] Subject starts lowercase (except names), has no period, no vague words.
- [ ] Body exists, says what and why, wraps at 72 columns, one blank per break.
- [ ] Required sections are ordered; plain types use one plain paragraph.
- [ ] `perf` includes measured `Numbers`; trivial exception never `perf`.
- [ ] Footers are allowed, ordered, separated by a blank line, no attribution.
- [ ] Breaking changes have both `!` and `BREAKING CHANGE:`; reverts use full SHA.
- [ ] Version bumps are standalone `build: bump version to X.Y.Z` commits.
