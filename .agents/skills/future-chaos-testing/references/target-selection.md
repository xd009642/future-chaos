# Target selection: where hits actually come from

Hits are concentrated in a few code shapes. Ranking targets by these signals is
more effective than scanning every async crate.

## High-yield signals

- **Hand-written futures** — `impl Future`, `poll_fn`, manual `Poll` state
  machines, `pin_project`. There is no async fn to wrap, so a policy must be
  placed at the poll boundary, and the state machine is where ordering bugs
  live.
- **Sibling implementations** — the same feature implemented twice: `sync` vs
  `future`, "dedicated thread" vs "async runtime", `futures` vs `tokio` IO.
  Compare them. Divergence is a bug magnet (the moka lost-wakeup was only on
  the `future` path; the `sync` path slept-and-retried correctly).
- **Bounded resources** — channels with a small `buffer`, pools with
  `max_size`, semaphores, a single permit. These produce the "full/exhausted"
  preconditions that make rare branches reachable.
- **Retry/backoff loops** and **single-flight / `OnceCell` init** — locks held
  across awaits, stale deadlines, lost notifications.
- **`select!` / `join!` / `try_join!`** — borrowed branches, unpolled
  futures, cancellation of partially-done work.
- **Docs that promise** "released on drop", "within `timeout`", "exactly once",
  "cancellation safe", "at most `max_size`". Each promise is an oracle.
- **Recent feature/refactor commits** — new code paths have the least field
  testing. `git log --since=...` the suspect module.

## Finding weak spots with tools

- **Coverage** (`cargo-tarpaulin`, `cargo-llvm-cov`): list uncovered branches in
  async modules; uncoverable error/cancel paths are candidates.
- **Mutation testing** (`cargo-mutants`, `mutants.toml` filtering): a mutant that
  survives means no test distinguishes it; if it is in an async state machine,
  that is a target. See the `rust-reliability-testing` skill.
- **CRAP score**: high complexity + low coverage = high priority.
- **Static greps**: `lock()\.await`, `select!`, `poll_fn`, `impl Future`,
  `RecvFuture`/`SendFuture`, `Notify`, `OnceCell`, `Semaphore`.

## Issue trackers as hypotheses

Issue reports are excellent **hypotheses**, not results. Use them to pick a
module and a precondition, then verify on `main` with your own reproducer.
Record the issue link, the revision, and whether your MRE still fails. Never
report a bug without reproducing it (or at least confirming the offending code
on the pinned revision).

## Reachability filter

After picking a target, apply `reachability-and-forcing.md`: if you cannot force
the precondition, the campaign will likely end in a negative. Prefer targets
where a small amount of scaffolding (a container, a mock peer, a barrier, a
paused clock) makes the required state reachable in a test.

## Scoring

Keep the `project-evaluation.md` rubric: `impact^0.40 × async_risk^0.35 ×
fixability^0.25`. For a chaos campaign, weight `async_risk` by whether you can
force the precondition, and `fixability` by whether the failing await is
reachable without an external service.
