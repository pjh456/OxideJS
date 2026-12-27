# oxide_concurrency — cross-thread queues and shared byte buffers

`crates/oxide_concurrency` provides the low-level concurrency primitives shared by the kernel and VM. It has no internal crate dependencies and uses `crossbeam-channel` and `parking_lot`. See [overview.md](./overview.md), [generated/deps.md](./generated/deps.md), and [GLOSSARY.md](../GLOSSARY.md).

## Responsibilities

- `message_queue` (`crates/oxide_concurrency/src/message_queue.rs`) wraps `crossbeam_channel` with named `Sender`/`Receiver` types and a `channel` entry point. Multiple consumers, FIFO ordering, and disconnect when all senders drop match `std::sync::mpsc` semantics.
- `shared_buffer` (`crates/oxide_concurrency/src/shared_buffer.rs`) implements `SharedBuffer` for cross-thread `SharedArrayBuffer` storage and `SharedBufferLedger` for accounting.
- `SharedBuffer` preallocates the byte region to its true capacity with zero initialization, tracks the live length with atomics, and grows monotonically without reallocating.

## Key entry points

- `SharedBuffer::new` and `SharedBuffer::new_growable` take an `Arc<SharedBufferLedger>`.
- `SharedBuffer::write_range` writes bytes through `&self`; the byte region is owned exclusively by the buffer and no `&mut [u8]` accessor is exposed.
- `SharedBufferLedger` counts the sum of preallocated true capacities of live buffers and is shared with `KernelCore`.

## Contracts and invariants

- Buffers add their preallocated capacity to the ledger on construction and subtract the same value on `Drop`; missing the removal path makes `shared_buffer_bytes` grow without bound.
- `grow` never shrinks a buffer and rejects lengths beyond the preallocated capacity.
- Byte storage is never reallocated while the buffer is live.
- Atomic operations use `SeqCst` ordering across the four access widths.
- Verify changes with `cargo nextest run -p oxide_concurrency` and kernel/buffer tests.
