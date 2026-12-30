# Controlling time

Deadline, lease, timeout, and backoff bugs need deterministic time. Poll
perturbation alone cannot make "200 ms passed" happen.

## Paused Tokio time

For code that uses `tokio::time` (`sleep`, `timeout`, `interval`):

```rust
#[tokio::test(start_paused = true)]
async fn deadline_is_enforced() {
    let op = slow_operation();          // uses tokio::time::sleep internally
    tokio::time::advance(Duration::from_secs(10)).await;
    assert!(op.now_or_never().is_none());   // still uninstrumented/internal
    // assert the caller-visible deadline behaviour, not that a sleep elapsed
}
```

`start_paused` makes all tokio timers fire under test control. Advance only up to
the deadline and assert the caller reports a timeout; advance past it and assert
it completes. This turns a boundary check into a one-poll deterministic test.

## Caveats

- **`future-chaos` delays do not use Tokio's clock.** `DelayedFuture` uses
  `futures_timer::Delay`, and `BlockingFuture` uses `std::thread::sleep`, so
  `tokio::time::pause/advance` does not move them. Do not mix a paused Tokio
  clock with `DelayedFuture` and expect the delay to advance. Either use real
  time (`#[tokio::test]` with a timeout) when a policy is in play, or keep the
  policy and the deadline under test on the same clock.
- Libraries that spawn their own timer thread or use `std::time` (a
  `recv_timeout`, a `timerfd`, a `quanta` clock) are not controlled by paused
  Tokio time.
- Do not assert on the injected delay. Assert the caller-visible property:
  "returns within `deadline`", "reports timeout", "the lease is invalid".

## Injected clocks

For crates with a clock abstraction (`Clock`, `TimeSource`, a `now()` trait),
inject a fake:

- A `FakeRelativeClock`/`ManualTimeSource` you advance explicitly, then call the
  API twice and assert the second result reflects the advanced time.
- A **jumping** clock (backwards, or a large forward jump) to expose
  monotonicity assumptions. This is how the `governor` `quanta`-not-monotonic
  report manifests: a TSC that goes backwards makes the rate limiter reject
  early. If the crate has no clock seam, wrap `Instant::now` behind your own
  trait in a shim and drive the code through it.

## Missing-timeout bugs

To model "the resource never becomes ready":

- `NeverPoll` on the internal connect/acquire await, then assert the *caller's*
  timeout fires. A pass here is a real negative (the deadline is enforced); a
  hang is the bug.
- If the crate uses its own `std` timeout, use a real outer watchdog and assert
  the operation returns within it.

## Watchdog discipline

- Always wrap the operation in an outer real timeout so a hang is a failure.
- Keep the injected delay well below the outer timeout, and the deadline under
  test well below both, so the three cannot be confused.
- When a test is slow, prefer advancing time to sleeping, but only when every
  timer involved is under your clock.
