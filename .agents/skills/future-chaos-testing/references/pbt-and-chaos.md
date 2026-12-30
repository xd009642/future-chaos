# Property-based testing plus chaos

Poll perturbation explores *when* a future is polled. Property-based testing
explores *what* operations happen. Combining them covers interleavings that a
hand-written happy-path oracle never reaches, and shrinking turns a failure into
a minimal sequence.

Use together with the `hegel` skill for generator/shrinker API details.

## The split

- **PBT generates** the operation sequence and the concurrency knobs: number of
  producers/consumers, which keys, acquire/release/cancel order, payload sizes,
  which call returns `Pending`/errors.
- **Chaos perturbs** each generated execution: `ExtraYields`/`DelayedFuture`/
  `StallAfterPolls` on the internal awaits, so the same sequence can take many
  scheduling paths.

Assert a **model property** over the whole run, not a single return value:

- conservation: sent == received, acquired == released, deposits == withdrawals
- non-duplication: exactly one consumer sees each item
- monotonicity: versions/offsets never go backwards per key
- bounds: pool size never exceeds `max_size`; waiters never exceed capacity
- liveness: every spawned task finishes within the watchdog
- idempotence: replaying a status/response does not double-apply

## Shape

```rust
#[test]
fn model_survives_chaos() {
    hegel::check(|(ops, producers): (Vec<Op>, u8)| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4).enable_all().build().unwrap();
        rt.block_on(async {
            let subject = make_subject();          // maybe chaos-instrumented
            let result = run(ops, producers, subject).await;   // bounded by a watchdog
            assert_invariants(result);
        });
    });
}
```

Run the same property twice: once with the chaos feature off (baseline) and once
with it on. A property that only fails with chaos is the finding; one that fails
in both is a deterministic bug and should be reported as such.

## State-machine / linearizability tests

For lock-free structures and caches, generate a sequence of operations and
compare against a simple model (`HashMap`, a counter, a queue). Run the sequence
concurrently and check the final state and the per-operation return values. The
`dashmap` model check in `work/verify-hunt` is the pattern.

## Practical notes

- Chunk generated sequences so each case is bounded; put a real timeout on the
  whole case so a chaos-induced hang is a shrinkable failure, not a stuck run.
- Seed the chaos policy deterministically per case (`rand` seed) so the failure
  reproduces from the shrunk sequence.
- Keep the invariant check cheap; it runs on every case.
- If the property needs an external server, containerize it and gate on an env
  var so the suite skips cleanly without one.
