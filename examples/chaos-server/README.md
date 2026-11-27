# Chaos server

Run from the workspace root:

```sh
cargo run -p chaos-server
```

In another terminal:

```sh
curl http://127.0.0.1:3000/health
curl http://127.0.0.1:3000/work
curl -i http://127.0.0.1:3000/never-finish
```

`/health` returns `ok` without chaos. `/work` returns `work complete` after a
simulated backend call. Its handler uses `ExtraYields`, and the backend future
uses `DelayedFuture` with a random delay from 10 ms up to, but excluding, 100 ms
before each poll. These delays can accumulate across polls; the range is not a
total request latency bound.

`/never-finish` uses a shared reqwest client to call this server's `/health`
endpoint. The client function uses `#[chaos(policy = backend_policy()?)]` with a
`MergedPolicy` configured with `Strategy::SelectRandom`. Each poll randomly
selects one of three policies:

- `NeverFinish` returns pending without scheduling a wakeup.
- `BlockingFuture` blocks the executor thread for 1 ms up to, but excluding, 10 ms.
- `DelayedFuture` asynchronously delays polling for 10 ms up to, but excluding,
  100 ms.

The request can succeed or stall. Selecting `NeverFinish` does not latch the
whole combiner permanently: an outstanding wakeup from the client or delay
policy can cause another poll and another random selection. An outer one-second
Tokio timeout cancels stalled calls and returns HTTP 504 Gateway Timeout. Blocking
polls can postpone observing that timeout. The timeout sits outside the chaos
wrapper because a reqwest timeout cannot progress when its future is never
polled. Reqwest's default features are disabled because this example only needs
local HTTP.

The attributes use `policy = ...` to sketch instrumentation at handler and
backend boundaries using the current macro API. Each invocation constructs its
own policy. The `policies(...)` shorthand remains unfinished.
