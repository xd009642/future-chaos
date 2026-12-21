---
name: future-chaos-testing
description: >
  Find concurrency and robustness bugs in Rust async code using the future-chaos
  harness. Use when asked to test an async library or service for races,
  deadlocks, futurelocks, cancellation leaks, missing timeouts, stale results,
  or incorrect assumptions about poll ordering.
compatibility: >
  Requires a Rust project using async/await (Tokio, async-std, futures, etc.)
  and the future-chaos crate as a dev-dependency. Some policies require
  unwinding (CanPanic) or a multi-thread runtime/executor (BlockingFuture).
metadata:
  author: future-chaos contributors
  version: "0.1.0"
---

# Async chaos hunt with future-chaos

Hunt for async bugs by perturbing poll boundaries. Future-chaos wraps await
points in policies that inject yields, delays, stalls, withheld results, and
other scheduling perturbations, turning rare timing races into reproducible
test failures.

This skill targets Rust projects. It expects the project uses `async/await`
with an executor such as Tokio, `async-std`, or the `futures` crate.

## Quick workflow

1. **Scope the target.** Identify the async public API or internal driver you
   want to test. Read its doc comments, examples, and any issue or PR context.
2. **Find vulnerable await points.** Look for:
   - helpers that hold a lock or permit across an await
   - `tokio::select!` / `join!` branches borrowed across arms
   - channel `send`/`recv` followed by other awaits
   - background tasks whose handles are awaited after client calls
   - cancellation-safety claims, lease/timeout validity checks, retry loops
3. **Add future-chaos.** Add the crate as a dev-dependency gated by a feature.
4. **Instrument strategically.** Wrap one function at a time, then narrow to a
   single await point if the first pass is too noisy.
5. **Write an oracle test.** The test must assert a caller-visible property
   (deadline respected, progress made, resource released, value still valid),
   not merely finish without panicking.
6. **Compare with and without chaos.** A bug is convincing when the test fails
   reliably with the policy and passes without it.
7. **Minimize and report.** Strip the failing case to the smallest seed,
   policy, and sequence of events. Keep the failing test as a regression.

## Add future-chaos to the target crate

Make instrumentation toggleable with a feature so the same code builds and runs
without it:

```toml
[features]
future-chaos = ["dep:future-chaos"]

[dependencies]
future-chaos = { version = "0.1", optional = true }
```

Then wrap the target function so it is only instrumented when the feature is
enabled:

```rust
#[cfg_attr(
    feature = "future-chaos",
    future_chaos::chaos(policy = future_chaos::ExtraYields::default())
)]
pub async fn acquire(...) -> ... { ... }
```

For per-callsite wrapping without an attribute:

```rust
use future_chaos::{ChaosInstrument, ExtraYields};

some_future.chaos(ExtraYields::default()).await;
```

## Choose a policy for the bug class

| Suspected bug class | Starting policy | Why |
|---|---|---|
| Immediate completion assumed; value checked before next yield | `ExtraYields` | Inserts a self-waking `Pending` before each inner poll, letting time and other tasks advance between the work and the check. |
| Deadline or lease validity ignored when starved | `ExtraYields` or `DelayedFuture` | Parks the future so wall/executor time passes before it resumes. |
| Lock, permit, or connection held across an await; futurelock | `DelayedFuture` with a short random delay | Gives other tasks time to queue behind the held resource while the holder is parked. |
| Cancellation drops a future that already reserved state | `StallAfterPolls` with a small budget | Simulates cancellation partway through an operation by stalling after the reserve step. |
| Missing timeout on an indefinite wait | `NeverPoll` | Verifies that every open-ended await has an outer deadline and that the caller degrades gracefully. |
| Stale result used after a delayed return | `WithholdResult` | Keeps the completed output while the caller retries or proceeds, revealing duplicate side effects. |
| Panic cleanup, task supervision, poisoned locks | `CanPanic` | Forces unwinding at poll boundaries to check cleanup. |
| Combinations of the above | `MergedPolicy` with `Strategy::SelectRandom` | Varies the perturbation across calls and polls. |

See `references/bug-classes.md` and `references/policy-transitions.md` for
cookbook-level mappings.

## Write an oracle test

A chaos policy only exposes a bug if the test checks the right property.
Write the test **alongside** the instrumentation; the policy perturbs the
future, and the oracle asserts the caller-visible consequence.

Include assertions for at least one of:

- **Deadlines:** the operation returns or reports failure before a firm upper
  bound.
- **Resource cleanup:** after cancellation, timeout, or error, the resource is
  released, the count drops back to baseline, and no task is leaked.
- **Lease/time validity:** a returned token or lease is still valid by the
  caller's clock.
- **Progress:** a waiter does not restart its timer, a retried operation does
  not lose accumulated state, or a queue drains under load.
- **Ordering:** an event that must happen before another actually does.

For benchmark targets that provide a scaffold patch (only adding the
`future-chaos` dependency and feature gate), apply the scaffold, then add the
instrumentation and the oracle test yourself. Do not read
`benchmarks/_answer-corpus/` for the expected test or policy.

Always wrap instrumented operations in an outer test timeout so a hang becomes
a test failure rather than a CI timeout. For Tokio:

```rust
let result = tokio::time::timeout(Duration::from_secs(2), lease.release()).await;
assert!(result.is_ok(), "release must not hang");
```

## Run and compare

Run the same test without the feature to establish the baseline, then with the
feature:

```sh
cargo test --test my_async_test
cargo test --features future-chaos --test my_async_test
```

A promising finding:

- passes or mostly passes without chaos, and
- fails reproducibly with chaos.

If it fails without chaos too, the test may already be flaky or the bug may be
deterministic; capture that separately. If it fails only with a specific seed,
record the seed.

## Narrow the search

If the first instrumented function is too noisy:

1. Switch from the function attribute to per-callsite wrapping around the
   specific await you suspect.
2. Combine `ExtraYields` with `StallAfterPolls` only at that callsite.
3. Reduce the delay range until the failure rate drops to near zero, then
   increase it just enough to make the bug common.
4. Add logging or state snapshots at each await so the failing interleaving is
   visible.

## Avoid false positives

- Do not treat an injected panic or timeout as the bug; assert on the
  caller-visible consequence.
- Verify that the failure is conditional on the instrumentation. Some races are
  inside a single `await` (e.g., inside an `mpsc::send`); extra yields can
  actually mask them by changing internal poll timing. If disabling chaos makes
  the bug reappear, note the limitation.
- Check release builds and `cargo test` on the target without the feature to
  confirm no permanent code change was introduced.
- Prefer deterministic regression tests over requiring a policy and randomness
  in CI.

## Report a finding

Include:

1. The instrumented function and the await point(s) wrapped.
2. The policy expression (or seed if reproducibility matters).
3. The test assertion that fails and the baseline result.
4. A minimal reproducer that can be run with `cargo test --features future-chaos`.
5. An assessment of severity: hang, incorrect result, leaked resource, or safety
   concern.

## Running the project's benchmark suite

When asked to run the async-chaos benchmark suite and record results, use the
runners in the project's `benchmarks/` directory. Do not read
`benchmarks/_answer-corpus/` before running; those files are for evaluators
comparing results after the fact.

Runners have three modes:

- `--scaffold` creates the broken and fixed worktrees and wires the
  `future-chaos` dependency. The agent adds the instrumentation and oracle
  test.
- `--validate` applies the evaluator answer patch and runs the known tests.
- `--agent-test DIR` applies the agent's patches and runs the agent's test
  commands.

Scaffold-only runners (no answer yet):

```sh
./benchmarks/flume/run.sh --scaffold
```

Validation runners with known broken/fixed pairs:

```sh
./benchmarks/lease-client/run.sh --validate --runs 10 all
./benchmarks/bb8/run.sh --validate --runs 10
./benchmarks/bb8/run-notify.sh --validate --runs 10
./benchmarks/async-channel/run.sh --validate --runs 10
./benchmarks/async-lock/run.sh --validate --runs 10
./benchmarks/tower/run.sh --validate --runs 10
```

The agent produces a directory with `broken.patch`, optional `fixed.patch`, and
`test.txt`. The patches must be self-contained: if they use `future-chaos`
instrumentation, they should also add the optional dependency to `Cargo.toml`.
Evaluate it with:

```sh
./benchmarks/bb8/run.sh --agent-test /tmp/agent-bb8 --runs 10
```

The runner applies the agent's patches to clean worktrees (not to scaffolded
ones), so the patches must include any dependency changes they need. The
`--scaffold` mode is only a convenience for manual exploration.

Record the results in `benchmarks/RESULTS.md` using the existing format:
suite, broken/fixed revisions, policy or deterministic label, runs, failures
per mode, and a short interpretation. If a runner hangs or fails because of a
stale worktree registration, run `git worktree prune` in the corresponding
external checkout (e.g., `../lease-client`, `../async-bug-zoo/bb8`) and
retry.