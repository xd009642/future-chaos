# Instrumenting a dependency (not just call sites)

Per-callsite wrapping (`some_future.chaos(policy).await`) is cheap but only
perturbs the **outer** future. Internal state machines (a codec, a connection
driver, a cache's notification path) never see the policy. To reach those, add
the instrumentation inside the target and pull it in as a path dependency.

## When call-site wrapping is enough

- The bug is in the caller's ordering (`select!`, `join!`, scope).
- The API returns a single future whose interleaving with siblings is the
  variable (pool checkout, retry loop, `OnceCell` init).
- You only need scheduling pressure, not a specific internal branch.

## Recipe

1. **Pin a revision.** `git clone --depth 1 <repo>` (or `cargo vendor`), and
   record the commit. Strip `.git/` and `target/`.
2. **Add the optional dependency and feature** in the target's `Cargo.toml`:

   ```toml
   [features]
   future-chaos = ["dep:future-chaos"]

   [dependencies]
   future-chaos = { path = "../../../..", optional = true }
   ```

3. **Wrap the one suspect await**, feature-gated, with a non-chaos fallback:

   ```rust
   #[cfg(feature = "future-chaos")]
   {
       use future_chaos::ChaosInstrument;
       self.ready_event()
           .listen()
           .chaos(future_chaos::DelayedFutureBuilder::default()
               .delay(Duration::from_millis(1)..Duration::from_millis(5))
               .build()
               .unwrap())
           .await;
   }
   #[cfg(not(feature = "future-chaos"))]
   self.ready_event().listen().await;
   ```

4. **Point the oracle at the path dependency** and expose a feature:

   ```toml
   [features]
   future-chaos = ["target/future-chaos"]

   [dependencies]
   target = { path = "../../work/upstream/target", features = ["the-feature"] }
   ```

5. **Keep two modes runnable**: `cargo test` (baseline) and
   `cargo test --features future-chaos` (perturbed).

6. **For a transitive dependency**, use `[patch.crates-io]` or
   `[patch."<git-url>"]` in the oracle instead of a direct path dependency.

## Keep the patch honest

- Instrument **one** await; a policy on a whole function changes too much and
  hides the causal link.
- Do not alter control flow in the non-chaos branch — it must be byte-for-byte
  the upstream behaviour, so the baseline is meaningful.
- Record the upstream revision and the exact diff in the write-up, and re-check
  it against `main` before reporting.
- If the instrumentation itself cannot be reached (see
  `reachability-and-forcing.md`), say so; it is a negative on the tooling, not a
  find.

## Example

`ecosystem-review/work/upstream/moka` wraps `ch_ready_event.listen()` behind a
`future-chaos` feature; the MRE at
`ecosystem-review/mre/moka-future-lost-wakeup` uses it. The attempt is recorded
as a negative because the rare precondition is upstream of the await.
