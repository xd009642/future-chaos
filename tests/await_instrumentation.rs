#![cfg(feature = "attributes")]

use future_chaos::{ExtraYields, chaos};
use std::{
    cell::Cell,
    future::{Future, ready},
    task::{Context, Poll, Waker},
};

/// Each await must get independent policy state, after preceding work has run.
/// A policy factory may use `?` in the annotated function's result context.
#[test]
fn separate_awaits_yield_at_their_own_boundaries() {
    fn policy(created: &Cell<usize>) -> Result<ExtraYields, &'static str> {
        created.set(created.get() + 1);
        Ok(ExtraYields::default())
    }

    #[chaos(policy = policy(created)?)]
    async fn work(created: &Cell<usize>, stage: &Cell<usize>) -> Result<usize, &'static str> {
        stage.set(1);
        let first = ready(Ok::<_, &'static str>(20)).await?;
        stage.set(2);
        let second = ready(22).await;
        stage.set(3);
        Ok(first + second)
    }

    let created = Cell::new(0);
    let stage = Cell::new(0);
    let mut future = Box::pin(work(&created, &stage));
    let mut cx = Context::from_waker(Waker::noop());

    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert_eq!((stage.get(), created.get()), (1, 1));
    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert_eq!((stage.get(), created.get()), (2, 2));
    assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(Ok(42)));
    assert_eq!((stage.get(), created.get()), (3, 2));
}

/// Await rewriting descends through async blocks and closures, including
/// chained awaits, while local functions and macro inputs keep their own scope.
#[test]
fn nested_awaits_preserve_scope_and_error_propagation() {
    #[chaos(policy = {
        created.set(created.get() + 1);
        ExtraYields::default()
    })]
    async fn work(created: &Cell<usize>) -> Result<(), &'static str> {
        async fn local() -> u8 {
            ready(7).await
        }
        macro_rules! opaque {
            () => {
                ready(9).await
            };
        }
        let closure = async || {
            let local_result = local().await;
            assert_eq!(local_result, 7);
            assert_eq!(opaque!(), 9);
            ready(ready(Err("expected failure"))).await.await
        };
        async { closure().await }.await?;
        panic!("awaited error must return from the annotated function");
    }

    let created = Cell::new(0);
    let mut future = Box::pin(work(&created));
    let mut cx = Context::from_waker(Waker::noop());
    // Five explicit awaits are visible to the attribute. Nested wrappers can
    // each add a yield on every outer poll, so allow up to 2^5 polls rather than
    // assuming one top-level yield per await. Local and macro awaits are excluded.
    for _ in 0..(1 << 5) {
        if let Poll::Ready(result) = future.as_mut().poll(&mut cx) {
            assert_eq!(result, Err("expected failure"));
            assert_eq!(created.get(), 5);
            return;
        }
    }
    panic!("nested awaits must finish within the injected yields' poll bound");
}

/// With no explicit awaits there is no boundary at which to inject chaos.
#[test]
fn functions_without_awaits_do_not_evaluate_policy() {
    #[chaos(policy = panic!("no awaits means no policy construction"))]
    async fn work() -> usize {
        42
    }

    let mut future = Box::pin(work());
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(42));
}

/// Awaitable builders need not implement Future themselves; wrapping must
/// preserve the conversion that Rust normally performs for `.await`.
#[test]
fn into_future_operands_are_converted_once() {
    struct Request<'a>(&'a Cell<usize>);

    impl std::future::IntoFuture for Request<'_> {
        type Output = usize;
        type IntoFuture = std::future::Ready<usize>;

        fn into_future(self) -> Self::IntoFuture {
            self.0.set(self.0.get() + 1);
            ready(42)
        }
    }

    #[chaos(policy = ExtraYields::default())]
    async fn work(conversions: &Cell<usize>) -> usize {
        Request(conversions).await
    }

    let conversions = Cell::new(0);
    let mut future = Box::pin(work(&conversions));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert_eq!(conversions.get(), 1);
    assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(42));
    assert_eq!(conversions.get(), 1);
}
