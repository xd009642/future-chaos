# Reachability and forcing preconditions

The most common reason a chaos campaign finds nothing is **not** a weak
oracle or a wrong policy. It is that the failing path is never executed. A
policy only perturbs a future that is actually polled; if the interesting
branch needs a state precondition (a full channel, an exhausted pool, a cold
cache, a stalled peer), poll perturbation cannot create it.

Work this checklist **before** instrumenting.

## 1. Confirm the await is on the path

Add a counter or log at the suspect await (under the chaos feature) and run the
oracle once. If it is 0, the policy can do nothing.

```rust
#[cfg(feature = "future-chaos")]
eprintln!("HIT:{}", file!());   // or an AtomicUsize you assert on
```

This one step rules out most false negatives. The moka lost-wakeup is the
cautionary example: the `listen()` point is only reached when the write-op
channel stays full across five consecutive `try_send`s, which a single burst
almost never does. Instrumenting `listen()` therefore changed nothing.

## 2. Name the precondition

Write down the boolean that gates the bug, e.g. "write-op channel length >= 384
for 5 retries", "pool has no free permit", "cache entry is absent", "the server
has not replied", "this is the 3rd attempt".

If you cannot name it, you cannot force it; go back to reading the code.

## 3. Force it

| Precondition | Symptom | Forcing technique |
| --- | --- | --- |
| Bounded channel / queue full | `send` blocks or a writer parks | spawn more concurrent producers than the capacity; hold a receiver; use a `buffer(1)`; make the consumer slow |
| Pool / semaphore exhausted | `acquire` waits | set `max_connections = 1` / `Semaphore::new(1)` and hold the only permit |
| Cold cache / first load | init/refresh path taken | build a fresh instance per iteration; release N tasks together with a `tokio::sync::Barrier` so they all miss |
| Hot cache / stale value | refresh/reload path | warm the entry, then delay the reload |
| One future stops being polled | futurelock | drive the pair with `select!`/`join!` where one branch holds the resource; or poll a future once by hand and then drive the other |
| Peer accepts and never answers | hang / missing deadline | mock server that accepts and holds the socket open (see the sentry/prometheus findings) |
| Peer closes immediately | error/EOF path | mock that closes after `accept` or after N bytes |
| Failure/`Pending` on the Nth call | retry/backoff path | a fake dependency that errors or returns `Pending` on call N |
| Deadline already passed | stale deadline | paused clock + `advance` (see `time-control.md`), or a long real sleep, then a second call |
| Notification registered too late | lost wakeup | delay the registration (`DelayedFuture` on the await) and drive the notifier from another task during the gap |
| Lock held across await | futurelock | instrument the holder with `DelayedFuture`; a second task queues on the lock (see `futurelock-scan.md`) |

For deterministic control of a single future, pin it and poll it by hand with a
custom `Waker`; on a current-thread runtime you decide exactly when it and the
competing tasks run.

### Gate the right instant

When you park a future with `Gate` (or any policy), make sure you delay the
right thing. Some primitives snapshot state at *construction*, not at first
poll. `event_listener::Event::listen()` is the example: a listener created
before `notify` still sees the notification when it is first polled, while one
created after does not. To reproduce a lost notification you must delay the
`listen()` **call**, e.g.

```rust
async { event.listen().await }.chaos(gate).await;   // delays creation: correct
// event.listen().chaos(gate).await;                 // only delays first poll
```

The same applies to futures that register, lease, or snapshot on construction.
Get this wrong and a "forcing" gate will silently make the test pass because the
notification was never actually missed.

### Worked example: two gates for moka's lost wakeup

`mre/moka-future-lost-wakeup/tests/two_gate.rs`:

1. gate the maintenance task (`try_run_pending_tasks`) closed — it parks while
   holding `current_task`, so the write-op channel fills;
2. wait for the burst to settle: every writer is done or parked at `listen()`,
   so no later maintenance run can rescue them;
3. open the maintenance gate — it drains the channel and notifies with no
   listener created;
4. open the `listen()` gate (which wraps an async block that *calls* `listen()`)
   — the writers create and register their listeners and miss the
   notification.

Result: deterministic (3/3) versus a prior `DelayedFuture`-only attempt that
never reproduced it.

## 4. Verify the precondition was hit

Instrument the precondition itself, not just the await: count how many times the
channel was full, the pool was empty, the Nth call occurred. If the forcing did
not happen, the test proves nothing even if it passes.

## Determinism ladder

Prefer the top of this list; only fall back when forced.

1. **Deterministic repro** — no chaos needed (a logic/state bug). Record it
   normally; do not dress it up as a chaos find.
2. **Chaos-forced deterministic** — policy plus a forced precondition, fails on
   every run. This is the goal.
3. **Bounded stress with a measured rate** — run N iterations, record the
   failure rate, and keep the seed/case. Acceptable but weaker; state the rate
   in the write-up.

If you land on rung 3, say so. A timing-based reproducer that only fails 1 in
500 runs is still useful, but it must not be described as "the policy triggers
the bug".
