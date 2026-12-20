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

/// Both qualified and imported joins wrap every branch, including nested joins,
/// while retaining tuple order and Tokio's optional biased prefix.
#[tokio::test]
async fn join_instruments_nested_branches() {
    use tokio::join;

    #[chaos(policy = {
        created.set(created.get() + 1);
        ExtraYields::default()
    })]
    async fn work(created: &Cell<usize>) -> (usize, (usize, usize)) {
        tokio::join!(biased; ready(20), async {
            let value = ready(10).await;
            join!(ready(value), ready(12),)
        })
    }

    let created = Cell::new(0);
    let mut future = Box::pin(work(&created));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert_eq!(created.get(), 2);
    for _ in 0..16 {
        if let Poll::Ready(result) = future.as_mut().poll(&mut cx) {
            assert_eq!(result, (20, (10, 12)));
            assert_eq!(created.get(), 5);
            return;
        }
    }
    panic!("joined ready futures must complete despite the injected yields");
}

/// Select rewriting preserves pattern rejection, guard evaluation, comma-less
/// block handlers and else, while instrumenting awaits in guards and handlers.
#[tokio::test]
async fn select_instruments_branches_guards_and_handlers() {
    #[chaos(policy = {
        created.set(created.get() + 1);
        ExtraYields::default()
    })]
    async fn work(created: &Cell<usize>, enabled: bool) -> usize {
        tokio::select! {
            biased;
            Some(value) = ready(None::<usize>) => { value }
            value = ready(20), if ready(enabled).await => {
                ready(value + 22).await
            }
            else => ready(7).await,
        }
    }

    for (enabled, expected) in [(true, 42), (false, 7)] {
        let created = Cell::new(0);
        let mut future = Box::pin(work(&created, enabled));
        let mut cx = Context::from_waker(Waker::noop());
        // Guard expressions run before any branch futures are constructed.
        assert!(future.as_mut().poll(&mut cx).is_pending());
        assert_eq!(created.get(), 1);
        let result = (0..16).find_map(|_| match future.as_mut().poll(&mut cx) {
            Poll::Ready(result) => Some(result),
            Poll::Pending => None,
        });
        assert_eq!(result, Some(expected));
        // Tokio constructs disabled branch futures too; only the chosen handler
        // or else expression constructs its additional await policy.
        assert_eq!(created.get(), 4);
    }
}

/// Tuple and slice patterns after comma-less blocks start new select branches.
#[tokio::test]
async fn select_accepts_tuple_and_slice_patterns_after_blocks() {
    #[chaos(policy = ExtraYields::default())]
    async fn work(first: bool, second: bool) -> i32 {
        tokio::select! {
            biased;
            v = ready(1), if first => { v }
            (a, b) = ready((2, 3)), if second => { a + b }
            [x] = ready([7]) => { x }
        }
    }

    assert_eq!(work(true, true).await, 1);
    assert_eq!(work(false, true).await, 5);
    assert_eq!(work(false, false).await, 7);
}

/// A wrapper must borrow the selected future rather than move it, and imported
/// select calls must retain the default (unbiased) syntax.
#[tokio::test]
async fn select_preserves_borrowed_futures() {
    use tokio::select;

    #[chaos(policy = ExtraYields::default())]
    async fn work() -> usize {
        let mut primary = Box::pin(ready(40));
        let result = select! {
            value = &mut primary => value + 2,
            _ = std::future::pending::<()>() => 0,
        };
        drop(primary);
        result
    }

    let mut future = Box::pin(work());
    let mut cx = Context::from_waker(Waker::noop());
    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(42));
}

/// Empty joins and else-only selects are valid Tokio calls. With no branch
/// futures, only the explicit await in the else handler should be instrumented.
#[tokio::test]
async fn empty_concurrency_macros_preserve_their_results() {
    #[chaos(policy = ExtraYields::default())]
    async fn work() -> usize {
        let () = tokio::join!();
        let () = tokio::join!(biased;);
        tokio::select! { biased; else => ready(42).await }
    }

    let mut future = Box::pin(work());
    let mut cx = Context::from_waker(Waker::noop());
    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(42));
}

/// A qualified macro from another module may have unrelated syntax and must
/// remain opaque even if its final path segment happens to be `join`.
#[test]
fn unrelated_qualified_macros_are_untouched() {
    mod unrelated {
        macro_rules! join {
            ($value:expr) => {
                $value
            };
        }
        pub(super) use join;
    }

    #[chaos(policy = panic!("unrelated macros must remain opaque"))]
    async fn work() -> usize {
        unrelated::join!(ready(42).await)
    }

    let mut future = Box::pin(work());
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(42));
}
