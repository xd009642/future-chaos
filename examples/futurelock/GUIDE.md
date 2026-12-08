# Futurelock example

Run the first command several times to see both outcomes. The second command
enables the chaos policy that makes the futurelock reproducible.

```sh
cargo run -p futurelock
cargo run -p futurelock --features future-chaos
```

As in [Oxide RFD 609](https://rfd.shared.oxide.computer/rfd/0609), a background
task takes a Tokio mutex and signals that it holds the lock. It yields once
before releasing the guard. Meanwhile, `do_stuff` races a borrowed future
(`op1`) against a single yield. That yield gives `op1` a chance to queue for
the mutex before the fallback is ready.

In the ordinary run, if the background task has released the lock when
`select!` polls again, both branches can be ready. Tokio can pick `op1` and
finish, or it can enter the fallback and await `op2`. In the latter case,
`op1` keeps its place at the front of the mutex queue because `select!`
borrowed it. The task now polls only `op2`, which waits behind `op1`.

Enabling `future-chaos` applies a delay of 20–30 ms before each poll of the
background task's yield via the attribute on `hold_lock`. This gives the
fallback time to win while `op1` is queued and the guard is still held.
Releasing the guard then wakes a task that has stopped polling `op1`.

A 500 ms watchdog bounds the run. Either outcome is expected in the ordinary
build. The chaos build expects the watchdog to expire after the background
task has finished. If cancelling `op1` is acceptable, inserting
`drop(future1);` at the start of the fallback lets `op2` acquire the mutex.
