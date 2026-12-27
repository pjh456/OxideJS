# oxide_ecma_ops — pure ECMA-262 coercion and comparison operations

`crates/oxide_ecma_ops` contains host-free coercions and comparisons that depend only on the `oxide_types` value model. See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities

- Provide primitive conversion helpers in `crates/oxide_ecma_ops/src/coercion.rs`: `to_number`, `to_string`, `push_to_string`, `push_units_to`, `to_boolean`, `to_uint32`, `to_int32`, `to_integer_or_infinity`, and `to_length`.
- Provide equality and comparison helpers: `strict_equality`, `same_value`, `same_value_zero`, `abstract_eq_primitives`, `relational_compare`, and `string_value_eq`.
- Provide number formatting with `js_number_to_string` and `write_number_into`, plus `parse_js_number` for JavaScript `StringNumericLiteral` syntax.
- Provide BigInt helpers including `bigint_data`, `bigint_to_f64`, and `bigint_to_string`.

## Contracts and invariants

- Functions take `JsValue`/`JsType` and do not require a `VmHost` or an exception channel.
- Full object coercion (`to_object`, `to_primitive`, and the `*_full` family) needs `VmHost` and remains in `oxide_runtime_api`.
- `string_data` borrows lossy string text for immediate use; do not hold it across an allocation point.
- Downstream crates consume the re-exports through `oxide_runtime_api`; direct dependents only use the pure subset.
- Verify changes with `cargo nextest run -p oxide_ecma_ops` and runtime API tests.
