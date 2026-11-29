# Future Chaos

Aiming for chaos testing of futures in order to make sure your software is robust to such things.
Currently, I don't see a way to do this without manually instrumenting every future. 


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
