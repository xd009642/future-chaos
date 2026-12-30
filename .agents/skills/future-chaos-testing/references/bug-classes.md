# Async bug classes and where to instrument

This maps common async correctness bugs to await points or control-flow
boundaries most likely to expose them under future-chaos. Not every bug in
async code is a scheduling bug, but many can still be exercised from an async
boundary — a fake store, a wrapper, or a `tokio::select!` branch. Don't discard
an issue just because it needs a small amount of scaffolding outside the raw
poll loop.

**Reachability first.** A policy only perturbs a future that is polled. If the
failing branch needs a rare state (full channel, exhausted pool, cold cache,
stalled peer), force it and prove you hit it before trusting a pass. See
[`reachability-and-forcing.md`](reachability-and-forcing.md). Classes A–J below
name the anchor point; the forcing technique is often the harder half.

## A. Dead lease / stale token

**Symptom.** A caller receives a lease, guard, token, or timestamp that was
valid when produced but is already invalid when observed.

**Why it happens.** Time passes between the last internal check and the return
of the future, especially when the future is starved or the executor is paused.

**Anchor points.**
- The moment before the function constructs and returns the lease/token.
- Any `await` after the authority check.
- Loops that keep retrying after the deadline has long passed.

**Instrument.**
- `ExtraYields` on the acquiring function.
- `DelayedFuture` at the last await before returning.

**Oracle assertion.**
- `lease.is_valid()` is true immediately after `acquire().await` succeeds.
- A timestamp returned by a helper is still within its advertised expiry.

**Lease-client example.** A starved acquire hands back an already-expired lease.

## B. Futurelock

**Symptom.** Two tasks owned by the same executor each need a resource, but
neither can make progress because the resource is held by a task that has
stopped being polled for the other side.

**Why it happens.** A future holds a lock/permit/connection across an await
while another future that could release it waits in queue. The task has borrowed
the first future, so it polls only the second; the second waits for the held
resource.

**Anchor points.**
- Functions that acquire an async mutex, semaphore permit, or connection.
- Code patterns `let guard = lock.lock().await; ... await ...; drop(guard)`.
- `tokio::select!` branches that await one future while borrowing another.

**Instrument.**
- `DelayedFuture` on the function that holds the resource across the await.
- `ExtraYields` on the waiting function to let it race into the queue first.

**Oracle assertion.**
- An outer watchdog does not fire.
- After cancellation, the resource can be re-acquired.

**Lease-client example.** A DSQL fenced write waits forever for a connection held
by an unpolled sibling future.
**Local example.** `examples/futurelock` reproduces a Tokio-mutex futurelock via
`select!` branch borrowing.

## C. Hanging release / cleanup

**Symptom.** Calling `release()`, `close()`, or `drop()` waits forever because
it awaits a reply from a background task that has already exited.

**Why it happens.** Channel send can report success even after the receiver
closed; the reply sender is dropped only when the task finishes its current
poll. A caller that `await`s the reply can wait indefinitely.

**Anchor points.**
- The `await` after sending a request to a background task.
- Any cleanup future that waits on a `oneshot` or `mpsc` reply.

**Instrument.**
- `ExtraYields` before and after the send await.
- `CanPanic` to verify cleanup after a panic.

**Oracle assertion.**
- `release()` returns or errors within the outer watchdog.
- No leaked task remains after the lease/client is dropped.

**Lease-client example.** `Lease::release` waits on a reply that never comes
because the holder task ended first.

## D. Missing timeout

**Symptom.** A connection, transaction, or handshake never returns.

**Why it happens.** A network or async resource helper awaits a step that can
block forever without an explicit timeout.

**Anchor points.**
- Raw awaits on connection objects: `connect().await`.
- Transaction start without `timeout(...)`.
- Lock acquisition without a deadline.

**Instrument.**
- `NeverPoll` to make the hung call always pending.
- `DelayedFuture` to model a slow handshake.

**Oracle assertion.**
- The operation returns an error or is cancelled within the test timeout.
- No resource is leaked after the operation is abandoned.

**Lease-client examples.** A DSQL connect or fenced transaction lacks a timeout.

## E. Cancellation leak

**Symptom.** Dropping a future leaves behind reserved capacity, half-done side
effects, or a leaked background task.

**Why it happens.** A future reserves state (increments a counter, acquires a
permit, starts a background task) before an await, then is cancelled between
the reserve and the matching release.

**Anchor points.**
- The first await inside an operation after resource reservation.
- `tokio::select!` with a borrowed branch and a fallback that never cancels it.
- A connection pool where dropping a checkout future leaves behind an approval.

**Instrument.**
- `StallAfterPolls { successful_polls: 1..2 }` to park between reserve and
  release.
- Manual `drop()` of the future and then check state.
- `ExtraYields` on a wrapper around `pool.get()` to race the drop notification
  against the next checkout.

**Oracle assertion.**
- The counter drops back to its baseline after dropping the future.
- Repeating the operation does not exhaust capacity.
- A pool does not grow past `max_size` after drop/re-checkout sequences.

**Lease-client / local example.** `examples/chaos-server` capacity leak.
**Ecosystem example.** A connection pool leaks a connection after a
drop/re-checkout sequence.

## F. Retry / wait timer restart

**Symptom.** A waiter or retry loop loses progress because resolving one
attempt re-sets the observation timestamp or retry counter.

**Why it happens.** A state machine records the resolution time rather than
the original event time, so an early failure or unknown outcome makes the caller
start over.

**Anchor points.**
- Loops that wait on a condition and retry on `Unknown`.
- State transitions after `Event::ReadDone` or a similar resolution event.

**Instrument.**
- `DelayedFuture` on the store `cas`/`read` call to trigger the internal
  `rpc_timeout` and report `Unknown`.
- Watch the timer/observation field before and after resolution.

**Oracle assertion.**
- The total elapsed time is bounded by `wait`, not `2 * wait`.
- The state machine does not regress to an earlier observation time.

**Lease-client example.** An `Unknown` takeover write restarts the waiter's
timer so the total wait exceeds the caller's budget.

## G. `tokio::select!` / borrowed-branch cancellation

**Symptom.** A future is borrowed across a `select!` arm and the chosen
fallback never drops it, leaving the future (and its queued resource request)
alive in a way the task no longer polls.

**Why it happens.** `select!` borrows a branch future by reference so it can
be polled in place. If the branch is not selected, and the future is neither
awaited to completion nor explicitly dropped in the handler, its internal
waiter can stay registered while the task moves on.

**Anchor points.**
- `tokio::select! { _ = &mut future => { ... } }` where `future` is not used
  again and not dropped in the handler.
- Code that relies on a branch future being cancelled by scope.

**Instrument.**
- `DelayedFuture` on the future that is supposed to lose the race, so the
  fallback has time to become ready first.
- Check state after the `select!` returns.

**Oracle assertion.**
- A resource held by the dropped/losing branch is eventually released; a
  later acquisition succeeds.
- The task does not exit while the branch still owns a queue entry.

**Local example.** `examples/futurelock` (background task holds a mutex while
`select!` polls a borrowed branch).

## H. Async SDK / third-party error classification

**Symptom.** A wrapper reports `Fatal` or `Retry` for an operation when an
earlier attempt may actually have applied.

**Why it happens.** The wrapper sees only the final answer from the third-party
library. After an internal retry, the last error may describe a later attempt
while an earlier one succeeded.

**Anchor points.**
- The function that classifies an SDK result.
- Any async boundary where retries are hidden from the caller.

**Instrument.**
- Pure poll-boundary chaos may only make retries *more likely*; it rarely
  fabricates the exact inter-attempt outcome needed. Build a shim at the same
  async boundary: a fake store or middleware that performs two attempts and
  returns "error" for the second even though the first applied.
- Combine the shim with `DelayedFuture` or `ExtraYields` on the wrapper's await
  to widen the window between attempts.

**Oracle assertion.**
- The wrapper reports `Unknown` whenever more than one attempt may have been
  made and the final answer is negative.
- An idempotency check (e.g., writer nonce, version) resolves ambiguity.

**Lease-client examples.** A wrapper that classifies an SDK's final `Fatal`
/`Retry` answer without knowing whether an earlier SDK retry applied. Not
automatic under poll-boundary chaos, but in-scope if the agent builds an async
shim that simulates SDK-level retries.

## I. Lost notification on cancelled waiter

**Symptom.** A future is polled once, registers itself as a waiter, and is
 then dropped. A later waiter or sender/receiver never wakes up.

**Why it happens.** The notification count is overwritten (`notify(1)` instead
of `notify_additional(1)`), or the waiter entry is not removed on drop, so the
wake intended for the cancelled future is consumed and lost.

**Anchor points.**
- Channel `Send`/`Recv` futures.
- Lock/semaphore `Acquire` futures.
- Any queue where a dropped waiter is removed lazily.

**Instrument.**
- `StallAfterPolls { successful_polls: 1..2 }` to park the waiter after it has
  registered, then drop it.
- `ExtraYields` on the sibling that would have been woken.

**Oracle assertion.**
- After the dropped waiter is gone, a remaining sender/receiver/acquirer
  completes within its timeout.
- No message or request is permanently lost.

**Ecosystem example.** A dropped blocked channel waiter consumes a notification
that a later waiter never receives.

## J. Notification delivered before the waiter registers

**Symptom.** A waiter parks "just after" a notification and never wakes, even
though the resource it waits on is free. A single later action (a maintenance
run, another operation) releases it, or nothing does.

**Why it happens.** The waiter does a final `try_send`/`try_lock`, fails, and
only *then* registers a listener. `Event::notify` wakes only already-registered
listeners, so a notification sent in the gap is lost. With a bounded queue this
is easiest when the resource stays full across the retry budget.

**Anchor points.**
- The gap between a failed `try_send`/`try_lock`/`try_recv` and the
  `event.listen()`/`Notify::notified()` registration.
- Maintenance/notifier code that runs `notify(n)` after draining a queue.

**Instrument.**
- `DelayedFuture` on the registration await, to widen the gap.
- `ExtraYields` on the same await if the gap is short.

**Oracle assertion.**
- After a burst that fills the queue and then goes quiet, every writer/waiter
  completes; `run_pending_tasks()`-style calls release any parked task.
- The `.await` that registers is actually reached (counter); if it is not,
  force the queue full first — the policy alone cannot help.

**Ecosystem example.** moka `future::Cache`: `schedule_write_op` registers its
ready-event listener after the last failed `try_send`, so a maintenance run that
drains and notifies in the gap is lost. Unlike class I this is not a *cancelled*
waiter; the waiter is alive and simply missed the wake. Reproducing it needs the
write-op channel to stay full (a forcing problem, not a policy problem).

## Out of scope

Only a small number of bug families are genuinely unsuitable for this skill:

- **Memory-safety / UB fixes** that need `miri` or `loom`.
- **Internal runtime scheduler races** invisible at the public async API.
- **Non-async logic errors** (pure protocol, serialization, cryptography).
- **OS-level behavior** (RNG fork-safety, filesystem quirks).

Almost everything else can be benchmarked with some amount of async-boundary
scaffolding. The default assumption should be "in-scope until proven
otherwise."
