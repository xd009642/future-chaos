# Future Chaos

Aiming for chaos testing of futures in order to make sure your software is robust to such things.
Currently, I don't see a way to do this without manually instrumenting every future. I'm expecting
something similar to:


```rust
#[chaos(allow(yielding, delay, panic), strategy = Strategy::Combine)]
async fn foo() {

}
```

For library code wrapping will have to be done at the callsites most likely.

The workspace contains the runtime library at the root and the
`future-chaos-macros` proc-macro crate. Its `chaos` attribute currently parses
`allow(...)` and an optional `strategy = ...` path and requires an async function,
but leaves the function unchanged.
Policy lookup and wrapping are not implemented yet; the runtime library does
not re-export the macro yet.

The intended strategies are `Strategy::Combine` to apply all allowed policies
and `Strategy::Select` to choose one randomly for each wrapped future.
