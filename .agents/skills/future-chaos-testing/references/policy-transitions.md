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
