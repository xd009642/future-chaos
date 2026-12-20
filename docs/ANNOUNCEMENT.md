# Announcing future-chaos - Chaos Testing Futures

Chaos testing is most famously known from Netflix's Chaos Monkey tool which will 
randomly terminate production instances to make sure that services are designed to
withstand instance failures. Chaos testing in general can be summed up as:

> Injecting failures into a system so we can be confident of it's behaviours under adverse conditions.

Most approaches like Chaos Monkey have worked on a higher level looking at hardware,
network and application failures and how they impact a whole product. My idea was fairly
simple in comparison. By wrapping Rust futures we can modify the behaviours of the future
in ways that shouldn't impact how our code runs if we've designed it correctly.

Take [futurelock](https://rfd.shared.oxide.computer/rfd/0609) for example. If we can make
some futures run slower or interleave events we should be able to trigger it reliably.
Of course what behaviours make sense often depends on the system you're testing and what
it's expected to be resilient against. But some examples of things that I've implemented
in future-chaos to try and trigger these issues cause futures to:

1. Delay between first poll from the runtime and first poll the future receives
2. Extra yields
3. Increasing duration of blocking
4. Delaying result being ready
5. Stalling
6. Never completing
7. Panics
8. Completing but not returning a `Poll::Ready(T)` only `Poll::Pending`
9. Combined policies allowing you to take a number of the above and sample from them randomly or apply them all

The last two are slightly more dubious as they change the behaviour of your program in a
way that may not be possible to actually hit. But chaos policies are opt-in so they can be
ignored.

Also, some policies like extra yields may actually help obscure certain issues. For instance, if there are
sender and receiver tasks running concurrently adding an extra yield might change interleavings of
events in such a way they prevent some deadlocks.

Currently, the majority of the policies are essentially delay-additive. The type of delay that is
impacts systems and with randomisation and enough things instrumented this should be enough to force
the system into weird places. As well as making sure things like timeout handling code is exercised fully.

## The Code

Enough jibber jabber, here's some code. An example using future-chaos on a server endpoint:

```rust
use future_chaos::{chao, DelayedFutureBuilder};

#[chaos(policy = DelayedFutureBuilder::default()
    .delay(Duration::from_millis(10)..Duration::from_millis(100))
    .build()
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?)]
async fn load_message() -> Result<&'static str, StatusCode> {
    tokio::time::sleep(Duration::from_millis(20)).await;
    Ok("work complete\n")
}
```

Here the `policy` field accepts an Rust expression that returns a chaos policy. This one
delays the time until the inner future is polled.

When the attribute is applied to a future it will instrument all the await points inside as
well as arguments to `tokio::join!` and branches in `tokio::select!` and `futures::select!`.

## Future Work

This project is still very new so the future work will mainly be around finding how to apply
it in a maximally efficient way. I've already started with seeking to create reproductions for
issues missed in testing that are already known and had some successes. The real test will be if
it can be used proactively and find issues that we don't yet know about and how effective it is
at that versus other methods. Selecting the right policies is likely going to be a challenge as
the policies directly relate to the issues that they can reveal.

One other route I'm interested in is increasing the determinism of the chaos policies. Generating
traces of what's applied and when and being able to replay chaos runs where issues occurred guaranteeing
some of the same task interleavings and policies are applied. 
