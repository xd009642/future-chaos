# Future Chaos

Aiming for chaos testing of futures in order to make sure your software is robust to such things.
Currently, I don't see a way to do this without manually instrumenting every future. I'm expecting
something similar to:


```rust
#[chaos(policies(yielding, delay, panic), strategy = Strategy::Combine)]
async fn foo() {

}
```

Alternatively, supply an expression that constructs the complete policy:

```rust
#[chaos(policy = make_policy())]
async fn foo() {

}
```

`policy = ...` cannot be combined with `policies(...)` or `strategy`.

For library code wrapping will have to be done at the callsites most likely.

## Roadmap

* Seeded runs
* Replaying failures to reproduce things we find that are wrong
