# Future Chaos

Chaos testing of futures in order to make sure your software is robust. This allows your 
futures to inject a bit of randomness or chaos into their execution such as extra yields,
lost wakeups, timing delays and more in order to try and trigger failures. Currently, it
requires instrumentation of your async functions so that the chaos policies can be applied
to all await points within the future.


```rust
use future_chaos::{DelayedFutureBuilder, chaos};
use std::time::Duration;

#[chaos(policy = DelayedFutureBuilder::default()
    .delay(Duration::from_millis(1)..Duration::from_millis(5))
    .build()
    .expect("delay range configured"))]
async fn foo() -> u32 {
    std::future::ready(42).await
}
```

To combine policies, pass a function that constructs a `MergedPolicy`.

```rust
use future_chaos::{DelayedFutureBuilder, ExtraYields, MergedPolicy, MergedPolicyBuilder, Strategy, chaos};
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

#[chaos(policy = make_policy())]
async fn foo() -> u32 {
    std::future::ready(42).await
}
```

More precise applications of policies needs to be done via individual instrumentation
calls at the callsite i.e.

```rust 
use future_chaos::{ChaosInstrument, DelayedFutureBuilder};
use std::time::Duration;

async fn foo() -> u32 {
    let policy = DelayedFutureBuilder::default()
        .delay(Duration::from_millis(1)..Duration::from_millis(5))
        .build()
        .expect("delay range configured");

    std::future::ready(42).chaos(policy).await
}
```

The way this macro works is to create the given policy around every
await point in the function. This is because if an awake point returns
ready and then the next one returns ready and not pending we won't yield
up to the functions poll implementation and the chaos policy might only
be applied on the first point the future is awaited and for none of the
futures in the body. This prevents having to instrument every await point
manually.

## Roadmap

* Seeded runs
* Replaying failures to reproduce things we find that are wrong
