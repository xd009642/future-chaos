# Policy cookbook

Concrete policy snippets for reuse. All assume `future-chaos` is in scope.

## ExtraYields

```rust
#[cfg_attr(
    feature = "future-chaos",
    future_chaos::chaos(policy = future_chaos::ExtraYields::default())
)]
async fn acquire(...) { ... }
```

Use when you want every await to potentially yield once before making progress.
Good for finding assumptions that a future completes in a single poll.

## DelayedFuture

```rust
use std::time::Duration;

#[cfg_attr(
    feature = "future-chaos",
    future_chaos::chaos(policy = future_chaos::DelayedFutureBuilder::default()
        .delay(Duration::from_millis(1)..Duration::from_millis(5))
        .build()
        .expect("delay range configured"))
)]
async fn hold_lock(...) { ... }
```

Use to open the race window between acquiring a resource and releasing it.
Longer delays give other tasks time to queue; 20–30 ms is a useful default for
sub-second watchdogs.

## StallAfterPolls

```rust
#[cfg_attr(
    feature = "future-chaos",
    future_chaos::chaos(policy = future_chaos::StallAfterPollsBuilder::default()
        .successful_polls(1..2)
        .build()
        .expect("poll range supplied"))
)]
async fn publish_message(...) { ... }
```

Use to simulate cancellation after the first await, e.g., after a resource
has been reserved but before it is released.

## SpuriousPolls

```rust
use future_chaos::{ChaosInstrument, SpuriousPolls};

let _ = decoder_read.chaos(SpuriousPolls::new(32)).await;
```

Use when the bug is triggered by repeated `Poll::Pending` rather than by a
single yield ("no progress" budgets, lazy re-initialisation, codec poisoning).
A real executor can re-poll a pending future many times while data is awaited;
this replays that. This is the policy that models the async-compression zstd
failure class.

## StallAtPoll (deterministic)

```rust
use future_chaos::{ChaosInstrument, StallAtPoll};

// Yield exactly once, on the second poll of the wrapped future.
let _ = registration.chaos(StallAtPoll::new(2)).await;
```

Use to widen one chosen poll deterministically, without the random range of
`StallAfterPolls` or `DelayedFuture`. `StallAtPoll::new(1)` is equivalent to
`ExtraYields`; `2` stalls the second poll, and so on. Combine with a forcing
technique when the branch also needs a state precondition.

## Error injection

```rust
use future_chaos::{ChaosResult, FailAtPoll, InjectError};

// Fail on the first poll.
let res = client.request().chaos_result(FailAtPoll::new(1), MyError::Timeout).await;

// Fail on the second poll (after the first attempt had a chance to run).
let res = client.request().chaos_result(FailAtPoll::new(2), MyError::Timeout).await;

// Fail with 30% probability per poll, at most once.
let res = client.request().chaos_result(InjectError::new(0.3), MyError::Timeout).await;
```

Use for the error-classification class: an operation (or a wrapped SDK retry)
that fails while the caller cannot tell whether an earlier attempt applied.
Unlike the poll-perturbation policies, this changes the future's `Result`
output. `ChaosResultFuture::new(fut, policy, error)` is the explicit form.

## Gate (deterministic pause/resume)

```rust
use future_chaos::{ChaosInstrument, Gate};
use futures::FutureExt;

let (gate, handle) = Gate::new();
let mut parked = Box::pin(hold_lock().chaos(gate));

// Park the holder with no random delay, run the competing task, then release.
assert!(parked.as_mut().now_or_never().is_none());
other_task().await;
handle.open();
let _ = parked.await;
```

Use when you need to control *when* an await proceeds (an exact interleaving)
rather than relying on a delay. The parked future registers the test's waker and
resumes on `handle.open()`, which wakes every future parked on that gate. Use
`Gate::with_handle(existing)` to share one gate across call sites (or between
the test and instrumented code), and `handle.parks()` to wait until the desired
interleaving has been reached before opening it. **Delay the call, not the
poll**: wrap `async { thing.listen().await }`, not the already-constructed
future, when the primitive snapshots or registers at construction.

## NeverPoll

```rust
#[cfg_attr(
    feature = "future-chaos",
    future_chaos::chaos(policy = future_chaos::NeverPoll)
)]
async fn connect(...) { ... }
```

Use to verify that every open-ended await has an outer deadline and that the
caller reports a timeout instead of waiting forever.

## MergedPolicy with Combine

```rust
use future_chaos::{ExtraYields, DelayedFutureBuilder, MergedPolicyBuilder, Strategy};
use std::time::Duration;

fn make_policy() -> MergedPolicy {
    let delay = DelayedFutureBuilder::default()
        .delay(Duration::from_millis(1)..Duration::from_millis(5))
        .build()
        .expect("delay range configured");

    MergedPolicyBuilder::default()
        .policies(vec![Box::new(ExtraYields::default()), Box::new(delay)])
        .strategy(Strategy::Combine)
        .build()
        .expect("policies and strategy configured")
}
```

Use to layer a yield on top of a delay before each inner poll. `Combine` runs
policies in order and stops at the first `Pending`.

## MergedPolicy with SelectRandom

```rust
use future_chaos::{ExtraYields, MergedPolicyBuilder, NeverPoll, Strategy};

fn noisy_policy() -> MergedPolicy {
    MergedPolicyBuilder::default()
        .policies(vec![
            Box::new(ExtraYields::default()),
            Box::new(NeverPoll),
        ])
        .strategy(Strategy::SelectRandom)
        .build()
        .expect("policies configured")
}
```

Use to vary the perturbation across calls. `SelectRandom` picks one child per
poll, so failures may need more runs to reproduce. Keep policy runs bounded by
an outer test timeout.

## WithholdResult

```rust
use future_chaos::{ChaosInstrument, WithholdResult};

let _ = backend_request.chaos(WithholdResult).await;
```

Use when the caller retries or proceeds after a result; verify that the retry
does not duplicate side effects.

## CanPanic

```rust
use future_chaos::{ChaosInstrument, CanPanicBuilder};

background_task
    .chaos(CanPanicBuilder::default().probability(0.5).build().unwrap())
    .await;
```

Use to verify cleanup and supervisor behavior. Requires unwinding enabled;
abort-on-panic configurations terminate the test process.

## Forcing the precondition

A policy only perturbs a future that is polled. If the failing branch needs a
rare state, combine the policy with a forcing technique and prove the state was
reached (counter/log/assertion). See `reachability-and-forcing.md`. Example:

```rust
// Force a bounded channel full, then perturb the writer that parks on it.
let (tx, rx) = async_channel::bounded(1);
tx.send(1).await.unwrap();            // channel now full
let pending = tx.send(2);             // the send future that will park
let _ = pending.chaos(ExtraYields::default()).now_or_never();
```

## BlockingFuture

```rust
use future_chaos::{BlockingFutureBuilder, ChaosInstrument};
use std::time::Duration;

let policy = BlockingFutureBuilder::default()
    .block(Duration::from_millis(1)..Duration::from_millis(10))
    .build()
    .unwrap();

timer.chaos(policy).await;
```

Use to expose starvation and delayed timer handling. Not appropriate for
single-threaded executors that must remain responsive.
