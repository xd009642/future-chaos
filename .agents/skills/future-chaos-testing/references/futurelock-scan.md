# Futurelock scan

A futurelock is a deadlock where the resource is held by a future that has
stopped being polled. It is the failure class this project is named for, and it
is cheap to scan for because the shape is static: **acquire a resource, then
`await` before releasing it.**

## Static scan

```sh
# Async mutexes / semaphores held across an await.
grep -rn --include=*.rs 'lock()\.await\|acquire()\.await' <src> \
  | grep -v '/tests/\|/target/\|/examples/'

# Sync guards held across an await (clippy catches most).
cargo clippy -- -W clippy::await_holding_lock
```

Then for each hit, read the enclosing function and check whether another
`await` happens before the guard drops. Common shapes:

```rust
// async mutex
let mut guard = self.state.lock().await;
let value = self.load().await?;      // <-- held across a network await
*guard = Some(value);

// single-flight / cache init
let mut slot = self.cell.lock().await;
if slot.is_none() { *slot = Some(fetch().await?); }   // <-- futurelock window

// select! / join! where a branch holds the resource
tokio::select! {
    _ = &mut holder => {},           // holder owns the lock
    _ = other => {},
}
```

## Is it actually a futurelock?

A lock across an await is only a futurelock if the **holding future can be left
unpolled while another task awaits the same resource.** Ask:

- Is the holder spawned/owned by a task that always drives it to completion? If
  yes, serialization is intentional and safe.
- Can caller code poll the holder partially and then await something else on the
  same executor? Then it is a bug.
- Does `select!`/`join!`/`try_join!` borrow a branch by reference and not drop
  it in the losing arm? Then the queued request can stay alive unpolled.

Single background driver tasks that serialize work are **not** bugs; note them
as intentional.

## Dynamic confirmation

1. Vendor the crate (see `dependency-instrumentation.md`), add a
   `future-chaos` feature, and wrap the first await while the resource is held
   with `DelayedFuture` (or `StallAfterPolls { successful_polls: 1..2 }`).
2. Spawn an independent task that acquires the same resource and does work.
3. A real observer thread or watchdog asserts the second task completes within
   a bound, and that the resource is re-acquirable after cancellation.

The AWS SDK lazy identity cache (`ExpiringCache::get_or_load`) is the canonical
example: a `RwLock` read guard is held across the credential-load future, and a
request whose future is unpolled wedges every other request on the client.

## Candidate surfaces

- credential/identity caches, single-flight initializers, lazy `OnceCell`
- pools that serialize `create` under a lock
- SDKs that hold a mutex across token refresh
- `select!` loops where a branch owns a permit/connection

## Record the result either way

If the scan finds nothing, say which surfaces you checked and why they are
intentional. A negative futurelock scan is strong evidence about a crate's
concurrency design.
