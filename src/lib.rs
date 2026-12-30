#![doc = include_str!("../README.md")]
use derive_builder::Builder;
use futures::future::FusedFuture;
use pin_project_lite::pin_project;
use rand::seq::IndexedMutRandom;
use std::future::Future;
use std::ops::Range;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker, ready};
use std::time::Duration;

/// Attribute macro that wraps every `.await` (and recognized
/// `select!`/`join!` branch) in an async function with the given chaos policy.
/// Requires the `attributes` feature, which is enabled by default.
#[cfg(feature = "attributes")]
pub use future_chaos_macros::chaos;

/// Extension trait to make it easier to attach chaos policies to futures. This trait acts as a
/// wrapper around a future and as such inherits the inner futures `Self::Output`.
pub trait ChaosInstrument<P>: Sized + Future {
    /// Wrap this future so `policy` perturbs its polls, returning a
    /// [`ChaosFuture`]. Consumes both the future and the policy.
    fn chaos(self, policy: P) -> ChaosFuture<Self, P> {
        ChaosFuture {
            inner: Chaos::new(self, policy),
        }
    }
}

impl<T: Sized + Future, P> ChaosInstrument<P> for T {}

pin_project! {
    /// The future returned by [`ChaosInstrument::chaos`]. It owns the
    /// wrapped future and its [`Policy`] and implements [`Future`] and
    /// [`futures::future::FusedFuture`].
    #[must_use = "futures do nothing unless you `.await` or poll them"]
    pub struct ChaosFuture<T: Future, P> {
        #[pin]
        inner: Chaos<T, P>,
    }
}

impl<T: Future, P: Policy + Unpin> FusedFuture for ChaosFuture<T, P> {
    fn is_terminated(&self) -> bool {
        self.inner.is_terminated()
    }
}

impl<T: Future, P: Policy + Unpin> Future for ChaosFuture<T, P> {
    type Output = T::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.project().inner.poll(cx)
    }
}

/// When creating a `[MergedPolicy]` specify the algorithm used to
/// combine the policies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    /// Run policies in order, resuming at the child that returned pending.
    /// When one returns pending yield and then at the next poll resume from that policy.
    Combine,
    /// Select a random policy to take effect on each poll. 
    SelectRandom,
}

/// A policy is an approach to apply "chaos" to the given future.
///
/// # Poll protocol
///
/// We can see how the methods of this trait are called when the `[ChaosFuture]` wrapper is
/// called in the diagram below:
///
/// ```text
/// poll()
///  |
///  +-- output withheld? --yes--> after_ready(cx)
///  |                              |
///  |                              +-- Ready --> return Ready(value)
///  |                              +-- Pending -> return Pending
///  |
///  +-- no --> before_poll(cx)
///               |
///               +-- Pending -------------------------------> return Pending
///               |                                          (inner not polled)
///               +-- Ready --> inner.poll(cx)
///                               |
///                     +---------+---------+
///                     |                   |
///                  Pending              Ready
///                     |                   |
///               after_pending(cx)         |
///                     |                   |
///                     +---------+---------+
///                               |
///                          after_poll()
///                               |
///                     +---------+---------+
///               inner Pending       inner Ready
///                     |                   |
///                     v                   v
///               return Pending     after_ready(cx)
///                                      |
///                            +---------+---------+
///                         Ready               Pending
///                            |                   |
///                            v                   v
///                  return Ready(value)    store value; return Pending
/// ```
pub trait Policy {
    /// Before choosing to poll the future decide if we're ready for the future to poll or if we'll
    /// yield without polling.
    fn before_poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        Poll::Ready(())
    }

    /// Actions to be applied after polling the future
    fn after_poll(&mut self) {}

    /// Actions to apply after the future has returned `Poll::Pending`, can be used to schedule
    /// the next poll.
    fn after_pending(&mut self, _cx: &mut Context<'_>) {}

    /// After the future has completed decide if we're ready to return the future or not. The
    /// wrapper type will store the value while we return `Poll::Pending` until we're ready to
    /// yield.
    fn after_ready(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        Poll::Ready(())
    }
}

pin_project! {
    /// Wrapper around a future which applies some amount of chaos to the future when polling.
    /// This can be built using the `#[chaos]` attribute and [`ChaosInstrument::chaos`].
    pub struct Chaos<Fut: Future, Policy> {
        #[pin]
        inner: Fut,
        policy: Policy,
        output: Option<Fut::Output>,
        terminated: bool,
    }
}

impl<F: Future, P> Chaos<F, P> {
    /// Wrap `future` with `policy`. Prefer [`ChaosInstrument::chaos`] or
    /// the `#[chaos]` attribute over calling this directly.
    #[must_use = "futures do nothing unless you `.await` or poll them"]
    pub fn new(future: F, policy: P) -> Self {
        Self {
            inner: future,
            policy,
            output: None,
            terminated: false,
        }
    }
}

impl<F: Future, P: Policy + Unpin> FusedFuture for Chaos<F, P> {
    fn is_terminated(&self) -> bool {
        self.terminated
    }
}

impl<F: Future, P: Policy + Unpin> Future for Chaos<F, P> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        if this.output.is_some() {
            if this.policy.after_ready(cx).is_ready() {
                *this.terminated = true;
                Poll::Ready(this.output.take().unwrap())
            } else {
                Poll::Pending
            }
        } else {
            match this.policy.before_poll(cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(()) => {
                    let res = this.inner.poll(cx);
                    if res.is_pending() {
                        this.policy.after_pending(cx);
                    }
                    this.policy.after_poll();
                    if res.is_ready() {
                        if this.policy.after_ready(cx).is_ready() {
                            *this.terminated = res.is_ready();
                            res
                        } else {
                            *this.output = match res {
                                Poll::Ready(v) => Some(v),
                                Poll::Pending => unreachable!(),
                            };
                            Poll::Pending
                        }
                    } else {
                        Poll::Pending
                    }
                }
            }
        }
    }
}

/// A [`Policy`] that combines several child policies using a
/// [`Strategy`]. Constructed with [`MergedPolicyBuilder`].
#[derive(Builder)]
#[builder(pattern = "owned")]
pub struct MergedPolicy {
    /// Child policies to combine. Should be non-empty when using
    /// [`Strategy::SelectRandom`].
    policies: Vec<Box<dyn Policy + Send>>,
    /// How the child policies are combined.
    strategy: Strategy,
    #[builder(setter(skip))]
    selected_policy: Option<usize>,
    // A SelectRandom parent can switch children between polling and completion,
    // so an unfinished before_poll must not skip any after_ready hooks.
    #[builder(setter(skip))]
    next_before_poll: usize,
    #[builder(setter(skip))]
    next_after_ready: usize,
}

impl MergedPolicy {
    fn poll_combined(
        policies: &mut [Box<dyn Policy + Send>],
        next: &mut usize,
        mut poll: impl FnMut(&mut dyn Policy) -> Poll<()>,
    ) -> Poll<()> {
        for policy in &mut policies[*next..] {
            ready!(poll(policy.as_mut()));
            *next += 1;
        }
        *next = 0;
        Poll::Ready(())
    }

    fn notify_poll_participants(&mut self, mut notify: impl FnMut(&mut dyn Policy)) {
        match self.strategy {
            Strategy::Combine => {
                for policy in &mut self.policies {
                    notify(policy.as_mut());
                }
            }
            Strategy::SelectRandom => {
                if let Some(index) = self.selected_policy {
                    notify(self.policies[index].as_mut());
                }
            }
        }
    }
}

impl Policy for MergedPolicy {
    fn before_poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        self.selected_policy = None;
        match self.strategy {
            Strategy::Combine => {
                Self::poll_combined(&mut self.policies, &mut self.next_before_poll, |policy| {
                    policy.before_poll(cx)
                })
            }
            Strategy::SelectRandom => {
                if self.policies.is_empty() {
                    return Poll::Ready(());
                }
                let index = rand::random_range(0..self.policies.len());
                // Both after_pending and after_poll belong to the same selection.
                self.selected_policy = Some(index);
                self.policies[index].before_poll(cx)
            }
        }
    }

    fn after_pending(&mut self, cx: &mut Context<'_>) {
        self.notify_poll_participants(|policy| policy.after_pending(cx));
    }

    fn after_poll(&mut self) {
        self.notify_poll_participants(|policy| policy.after_poll());
        self.selected_policy = None;
    }

    fn after_ready(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        match self.strategy {
            Strategy::Combine => {
                Self::poll_combined(&mut self.policies, &mut self.next_after_ready, |policy| {
                    policy.after_ready(cx)
                })
            }
            Strategy::SelectRandom => {
                if let Some(policy) = self.policies.choose_mut(&mut rand::rng()) {
                    policy.after_ready(cx)
                } else {
                    Poll::Ready(())
                }
            }
        }
    }
}

/// Adds in an extra yield at every poll. This may obscure errors where the extra yields cause
/// things like cooperative scheduling to kick in earlier. However, in cases where it's assumed
/// that the result is ready after the first poll this could reveal errors (including cases like
/// future lock).
///
/// As this polls once per poll, if your future doesn't poll but is instantly called and returns
/// a value it won't trigger.
#[derive(Default)]
pub struct ExtraYields {
    yielded: bool,
}

impl Policy for ExtraYields {
    fn before_poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if self.yielded {
            self.yielded = false;
            Poll::Ready(())
        } else {
            self.yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

// derive_builder checks for missing fields after validation. Check supplied
// ranges here because rand panics on an empty range during polling.
fn validate_range<T: Ord>(field: &str, range: Option<&Range<T>>) -> Result<(), String> {
    if range.is_some_and(Range::is_empty) {
        return Err(format!("{field} range start must be less than its end"));
    }
    Ok(())
}

/// A [`Policy`] that blocks the current thread for a random duration
/// before each poll. Built with [`BlockingFutureBuilder`]. Not suitable for a
/// single-threaded executor that must stay responsive.
#[derive(Clone, Builder)]
#[builder(build_fn(validate = "Self::validate"))]
pub struct BlockingFuture {
    /// The range of blocking durations must be nonempty (`start < end`). This is sampled
    /// on every poll and empty ranges are rejected.
    block: Range<Duration>,
}

impl BlockingFutureBuilder {
    fn validate(&self) -> Result<(), String> {
        validate_range("block", self.block.as_ref())
    }
}

impl Policy for BlockingFuture {
    fn before_poll(&mut self, _cx: &mut Context<'_>) -> Poll<()> {
        let delay = rand::random_range(self.block.clone());
        std::thread::sleep(delay);
        Poll::Ready(())
    }
}

/// A [`Policy`] that never polls the wrapped future, so it stays
/// `Pending` forever. Use it to check that a caller applies an outer deadline.
#[derive(Clone)]
pub struct NeverPoll;

impl Policy for NeverPoll {
    fn before_poll(&mut self, _cx: &mut Context<'_>) -> Poll<()> {
        Poll::Pending
    }
}

/// A [`Policy`] that polls the inner future for a random number of
/// successful polls, then returns `Pending` forever. Built with
/// [`StallAfterPollsBuilder`].
#[derive(Clone, Builder)]
#[builder(build_fn(validate = "Self::validate"))]
pub struct StallAfterPolls {
    /// The range of poll budgets must be nonempty (`start < end`).
    successful_polls: Range<usize>,
    #[builder(setter(skip))]
    polls_left: Option<usize>,
}

impl StallAfterPollsBuilder {
    fn validate(&self) -> Result<(), String> {
        validate_range("successful_polls", self.successful_polls.as_ref())
    }
}

impl Policy for StallAfterPolls {
    fn before_poll(&mut self, _cx: &mut Context<'_>) -> Poll<()> {
        let polls_left = self.polls_left.get_or_insert_with(|| {
            let polls = rand::random_range(self.successful_polls.clone());
            polls
        });
        if *polls_left == 0 {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    }

    fn after_poll(&mut self) {
        self.polls_left = self.polls_left.map(|x| x.saturating_sub(1));
    }
}

/// Polls a future but withholds a result. This might actually introduce errors into otherwise sound
/// code by a resource being consumed or released and the caller then becoming unaware of this.
pub struct WithholdResult;

impl Policy for WithholdResult {
    fn after_ready(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        Poll::Pending
    }
}

/// A [`Policy`] that panics with probability `probability` before a poll.
/// Built with [`CanPanicBuilder`]. Requires unwinding to be enabled.
#[derive(Clone, Builder)]
pub struct CanPanic {
    /// Probability in `[0, 1]` that a given poll panics.
    probability: f32,
}

impl Policy for CanPanic {
    fn before_poll(&mut self, _cx: &mut Context<'_>) -> Poll<()> {
        if rand::random::<f32>() < self.probability {
            panic!("CanPanic chaos future panicked");
        }
        Poll::Ready(())
    }
}

/// A [`Policy`] that delays the first poll of the inner future by a random
/// duration, then polls normally. Built with [`DelayedFutureBuilder`]. Uses a
/// real timer (`futures-timer`), not Tokio's paused clock.
#[derive(Builder)]
#[builder(build_fn(validate = "Self::validate"))]
pub struct DelayedFuture {
    /// The range of delays must be nonempty (`start < end`). Uses a real timer so
    /// doesn't yet respond to `tokio::time::pause` as might be expected.
    delay: Range<Duration>,
    #[builder(setter(skip))]
    sleep: Option<futures_timer::Delay>,
}

impl DelayedFutureBuilder {
    fn validate(&self) -> Result<(), String> {
        validate_range("delay", self.delay.as_ref())
    }
}

impl Policy for DelayedFuture {
    fn before_poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let sleep = self.sleep.get_or_insert_with(|| {
            let delay = rand::random_range(self.delay.clone());
            futures_timer::Delay::new(delay)
        });
        ready!(Pin::new(sleep).poll(cx));
        self.sleep = None;
        Poll::Ready(())
    }
}

/// Causes the future to wake after `budget` pending calls.
pub struct SpuriousPolls {
    remaining: usize,
}

impl SpuriousPolls {
    /// Create a new policy which triggers `budget` spurious polls. 
    ///
    ///# Panics 
    ///
    /// Panics if budget is 0.
    pub fn new(budget: usize) -> Self {
        assert!(budget > 0, "Buget should be >0");
        Self { remaining: budget }
    }
}

impl Policy for SpuriousPolls {
    fn after_pending(&mut self, cx: &mut Context<'_>) {
        if self.remaining > 0 {
            self.remaining -= 1;
            cx.waker().wake_by_ref();
        }
    }
}

/// Deterministically yields exactly once, on the `at`-th poll of the
/// wrapped future (1-indexed).
///
/// Unlike [`ExtraYields`] (which yields on the first poll) and
/// [`StallAfterPolls`] (a random number of successful polls, then a permanent
/// stall), this pauses one chosen poll and then proceeds. Use it to widen a
/// specific window deterministically without a random delay.
#[derive(Clone)]
pub struct StallAtPoll {
    at: usize,
    polls: usize,
}

impl StallAtPoll {
    /// Yield once on the `at`-th poll. `at == 1` is equivalent to
    /// [`ExtraYields`].
    pub fn new(at: usize) -> Self {
        Self { at, polls: 0 }
    }
}

impl Policy for StallAtPoll {
    fn before_poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        self.polls += 1;
        if self.polls == self.at {
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    }
}

/// A policy for injecting an error into a `Future<Output = Result<T, E>>`.
///
/// This is separate from [`Policy`] because it changes the future's *output*,
/// which the poll-perturbation policies cannot do. Use it with
/// [`ChaosResultFuture`] or the [`ChaosResult`] extension trait.
///
/// This models the error-classification bug class: an operation that fails, or
/// whose wrapped library retried and failed, while the caller cannot tell which
/// attempt (if any) applied.
pub trait ErrorPolicy {
    /// Called before each poll. Return `true` to replace the future's
    /// output with the injected error instead of polling the inner future.
    fn inject(&mut self, cx: &mut Context<'_>) -> bool;
}

/// An [`ErrorPolicy`] that injects the error on the `at`-th poll
/// (1-indexed), once.
#[derive(Clone)]
pub struct FailAtPoll {
    at: usize,
    polls: usize,
}

impl FailAtPoll {
    /// Fail on the `n`-th poll (1-indexed). `n == 1` fails before the inner
    /// future is first polled.
    pub fn new(n: usize) -> Self {
        Self { at: n, polls: 0 }
    }
}

impl ErrorPolicy for FailAtPoll {
    fn inject(&mut self, _cx: &mut Context<'_>) -> bool {
        self.polls += 1;
        self.polls == self.at
    }
}

/// An [`ErrorPolicy`] that injects the error with probability
/// `probability` on each poll, at most once. Built with [`InjectErrorBuilder`]
/// or [`InjectError::new`].
#[derive(Clone, Builder)]
#[builder(pattern = "owned")]
pub struct InjectError {
    /// Probability in `[0, 1]` of injecting the error on a given poll.
    probability: f64,
    #[builder(setter(skip))]
    injected: bool,
}

impl InjectError {
    /// Inject the error with the given per-poll probability.
    ///
    /// # Panics
    ///
    /// Panics if probability is not within the 0..=1.0 range
    pub fn new(probability: f64) -> Self {
        assert!((0.0..=1.0).contains(&probability));
        Self { probability, injected: false }
    }
}

impl ErrorPolicy for InjectError {
    fn inject(&mut self, _cx: &mut Context<'_>) -> bool {
        if !self.injected && rand::random::<f64>() < self.probability {
            self.injected = true;
            true
        } else {
            false
        }
    }
}

pin_project! {
    /// Wraps a `Future<Output = Result<T, E>>` so that an [`ErrorPolicy`]
    /// can replace its result with an injected error. Prefer the
    /// [`ChaosResult`] extension trait.
    #[must_use = "futures do nothing unless you `.await` or poll them"]
    pub struct ChaosResultFuture<F, P, E> {
        #[pin]
        inner: F,
        policy: P,
        error: Option<E>,
        done: bool,
    }
}

impl<F, P, E> ChaosResultFuture<F, P, E> {
    /// Wrap a `Result`-returning future with an error policy and the error
    /// to inject.
    pub fn new(inner: F, policy: P, error: E) -> Self {
        Self {
            inner,
            policy,
            error: Some(error),
            done: false,
        }
    }
}

impl<F, T, E, P> Future for ChaosResultFuture<F, P, E>
where
    F: Future<Output = Result<T, E>>,
    P: ErrorPolicy + Unpin,
{
    type Output = Result<T, E>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        debug_assert!(!*this.done, "ChaosResultFuture polled after completion");
        if this.policy.inject(cx) {
            *this.done = true;
            return Poll::Ready(Err(this.error.take().expect("injected error available")));
        }
        let res = this.inner.poll(cx);
        if res.is_ready() {
            *this.done = true;
        }
        res
    }
}

/// Extension trait to inject an error into a `Result`-returning future
/// without naming [`ChaosResultFuture`].
///
/// ```
/// use future_chaos::{ChaosResult, FailAtPoll};
///
/// # futures::executor::block_on(async {
/// let res = async { Ok::<_, &str>(1) }
///     .chaos_result(FailAtPoll::new(1), "injected")
///     .await;
/// assert_eq!(res, Err("injected"));
/// # });
/// ```
pub trait ChaosResult<T, E, P>: Future<Output = Result<T, E>> + Sized {
    /// Wrap this future so `policy` can replace its output with the
    /// injected `error`.
    fn chaos_result(self, policy: P, error: E) -> ChaosResultFuture<Self, P, E> {
        ChaosResultFuture::new(self, policy, error)
    }
}

impl<T, E, P, F> ChaosResult<T, E, P> for F where F: Future<Output = Result<T, E>> {}

/// Control handle for a [`Gate`]. Cheap to clone; every clone shares the
/// same state, so a test can open a gate that lives inside a future it no
/// longer owns.
#[derive(Clone, Default)]
pub struct GateHandle {
    open: Arc<AtomicBool>,
    parks: Arc<AtomicUsize>,
    wakers: Arc<Mutex<Vec<Waker>>>,
}

impl GateHandle {
    /// Create a closed handle. [`Gate::new`] also returns one.
    pub fn new() -> Self {
        Self::default()
    }

    /// Open the gate and wake every future parked on it.
    pub fn open(&self) {
        self.open.store(true, Ordering::SeqCst);
        let wakers = std::mem::take(&mut *self.wakers.lock().expect("gate waker mutex"));
        for waker in wakers {
            waker.wake();
        }
    }

    /// Close the gate again, so subsequent polls park.
    pub fn close(&self) {
        self.open.store(false, Ordering::SeqCst);
    }

    /// Number of times a future has parked on this gate (monotonic).
    /// Useful for a test to wait until the interleaving it wants has been
    /// reached.
    pub fn parks(&self) -> usize {
        self.parks.load(Ordering::SeqCst)
    }
}

/// A [`Policy`] that parks the wrapped future until its [`GateHandle`] is
/// opened, giving a test exact control over when an await proceeds instead of a
/// random delay. Combine with a second task that exercises the resource the
/// parked future holds.
#[derive(Clone)]
pub struct Gate {
    handle: GateHandle,
}

impl Gate {
    /// Create a closed gate and its control handle. 
    pub fn new() -> (Gate, GateHandle) {
        let handle = GateHandle::new();
        (Gate { handle: handle.clone() }, handle)
    }

    /// Build a gate that shares an existing handle, so several call sites
    /// or a test and the instrumented code can control one gate.
    pub fn with_handle(handle: GateHandle) -> Self {
        Self { handle }
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self::new().0
    }
}

impl Policy for Gate {
    fn before_poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if self.handle.open.load(Ordering::SeqCst) {
            Poll::Ready(())
        } else {
            self.handle.parks.fetch_add(1, Ordering::SeqCst);
            let mut wakers = self.handle.wakers.lock().expect("gate waker mutex");
            if !wakers.iter().any(|w| w.will_wake(cx.waker())) {
                wakers.push(cx.waker().clone());
            }
            Poll::Pending
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::{Arc, Mutex};
    use std::task::Waker;

    /// Both duration policies must reject empty ranges before the first poll.
    #[test]
    fn duration_policies_reject_empty_ranges() {
        for (start, end) in [(0, 0), (5, 5), (6, 5)] {
            let range = Duration::from_millis(start)..Duration::from_millis(end);
            let blocking = BlockingFutureBuilder::default()
                .block(range.clone())
                .build();
            let delayed = DelayedFutureBuilder::default().delay(range.clone()).build();
            assert!(blocking.is_err(), "block accepted {range:?}");
            assert!(delayed.is_err(), "delay accepted {range:?}");
        }
    }

    /// An empty range cannot supply a poll budget, even when both bounds are zero.
    #[test]
    fn stall_rejects_empty_poll_ranges() {
        for (start, end) in [(0, 0), (5, 5), (6, 5)] {
            let result = StallAfterPollsBuilder::default()
                .successful_polls(start..end)
                .build();
            assert!(result.is_err(), "accepted {start}..{end}");
        }
    }

    /// A half-open range containing only zero is valid.
    #[test]
    fn duration_policies_allow_zero_duration() {
        use futures::executor::block_on;
        use std::future::ready;

        let range = Duration::ZERO..Duration::from_nanos(1);
        let blocking = BlockingFutureBuilder::default()
            .block(range.clone())
            .build()
            .expect("range contains one duration");
        let delayed = DelayedFutureBuilder::default()
            .delay(range)
            .build()
            .expect("range contains one duration");
        assert_eq!(block_on(ready(42).chaos(blocking)), 42);
        assert_eq!(block_on(ready(42).chaos(delayed)), 42);
    }

    /// A budget of zero stalls even a ready future on its first poll.
    #[test]
    fn stall_allows_zero_poll_budget() {
        let policy = StallAfterPollsBuilder::default()
            .successful_polls(0..1)
            .build()
            .expect("range contains one poll budget");
        let mut future = Box::pin(std::future::ready(42).chaos(policy));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut cx).is_pending());
    }

    fn combine(policies: Vec<Box<dyn Policy + Send>>) -> MergedPolicy {
        MergedPolicyBuilder::default()
            .policies(policies)
            .strategy(Strategy::Combine)
            .build()
            .expect("all combiner fields supplied")
    }

    /// Each child adds one yield before each actual poll of the inner future.
    #[test]
    fn combined_yields_are_additive_per_inner_poll() {
        let children = 4;
        let policies = (0..children)
            .map(|_| Box::new(ExtraYields::default()) as Box<dyn Policy + Send>)
            .collect();
        let polls = Cell::new(0);
        let inner = std::future::poll_fn(|cx| {
            polls.set(polls.get() + 1);
            if polls.get() == 1 {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(42)
            }
        });
        let mut future = Box::pin(inner.chaos(combine(policies)));
        let mut cx = Context::from_waker(Waker::noop());

        for (previous_polls, expected) in [(0, Poll::Pending), (1, Poll::Ready(42))] {
            for _ in 0..children {
                assert!(future.as_mut().poll(&mut cx).is_pending());
                assert_eq!(polls.get(), previous_polls);
            }
            assert_eq!(future.as_mut().poll(&mut cx), expected);
            assert_eq!(polls.get(), previous_polls + 1);
        }
    }

    /// Withholding a completed result must not restart earlier children's delays.
    #[test]
    fn combined_yields_after_ready_are_additive() {
        struct YieldAfterReady(ExtraYields);

        impl Policy for YieldAfterReady {
            fn after_ready(&mut self, cx: &mut Context<'_>) -> Poll<()> {
                self.0.before_poll(cx)
            }
        }

        let policy = combine(vec![
            Box::new(YieldAfterReady(ExtraYields::default())),
            Box::new(YieldAfterReady(ExtraYields::default())),
        ]);
        let mut future = Box::pin(std::future::ready(42).chaos(policy));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut cx).is_pending());
        assert!(future.as_mut().poll(&mut cx).is_pending());
        assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(42));
    }

    /// A random parent can let a sibling poll the future, then select this
    /// combiner to handle completion while its own before_poll is suspended.
    #[test]
    fn combined_completion_starts_at_the_first_child() {
        let mut policy = combine(vec![
            Box::new(WithholdResult),
            Box::new(ExtraYields::default()),
        ]);
        let mut cx = Context::from_waker(Waker::noop());
        assert!(policy.before_poll(&mut cx).is_pending());
        assert!(policy.after_ready(&mut cx).is_pending());
    }

    /// A sibling's injected yields must not consume the inner future's poll budget.
    #[test]
    fn combined_stall_counts_only_inner_polls() {
        let polls = Cell::new(0);
        let inner = std::future::poll_fn(|cx| {
            polls.set(polls.get() + 1);
            cx.waker().wake_by_ref();
            Poll::<()>::Pending
        });
        let stall = StallAfterPollsBuilder::default()
            .successful_polls(2..3)
            .build()
            .expect("poll range supplied");
        let policy = combine(vec![Box::new(stall), Box::new(ExtraYields::default())]);
        let mut future = Box::pin(Chaos::new(inner, policy));
        let mut cx = Context::from_waker(Waker::noop());

        for _ in 0..10 {
            assert!(future.as_mut().poll(&mut cx).is_pending());
        }
        assert_eq!(polls.get(), 2);
    }

    /// Each participating SpuriousPolls child should spend its own wake budget.
    #[test]
    fn merged_policies_forward_spurious_wakes() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::Wake;

        struct WakeCount(AtomicUsize);

        impl Wake for WakeCount {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        fn count_wakes(policy: impl Policy + Unpin) -> usize {
            let count = Arc::new(WakeCount(AtomicUsize::new(0)));
            let waker = Waker::from(Arc::clone(&count));
            let mut cx = Context::from_waker(&waker);
            let mut future = std::future::pending::<()>().chaos(policy);
            for _ in 0..5 {
                assert!(Pin::new(&mut future).poll(&mut cx).is_pending());
            }
            count.0.load(Ordering::Relaxed)
        }

        assert_eq!(count_wakes(SpuriousPolls::new(3)), 3);
        for strategy in [Strategy::Combine, Strategy::SelectRandom] {
            let policy = MergedPolicyBuilder::default()
                .policies(vec![Box::new(SpuriousPolls::new(3))])
                .strategy(strategy)
                .build()
                .expect("all combiner fields supplied");
            assert_eq!(count_wakes(policy), 3, "{strategy:?}");
        }

        let combined = combine(vec![
            Box::new(SpuriousPolls::new(1)),
            Box::new(SpuriousPolls::new(2)),
        ]);
        assert_eq!(count_wakes(combined), 3);
    }

    #[derive(Debug, PartialEq, Eq)]
    enum PollEvent {
        Before(usize),
        Pending(usize),
        After(usize),
    }

    struct RecordPolls {
        id: usize,
        events: Arc<Mutex<Vec<PollEvent>>>,
    }

    impl Policy for RecordPolls {
        fn before_poll(&mut self, _cx: &mut Context<'_>) -> Poll<()> {
            self.events
                .lock()
                .expect("poll event mutex poisoned")
                .push(PollEvent::Before(self.id));
            Poll::Ready(())
        }

        fn after_pending(&mut self, _cx: &mut Context<'_>) {
            self.events
                .lock()
                .expect("poll event mutex poisoned")
                .push(PollEvent::Pending(self.id));
        }

        fn after_poll(&mut self) {
            self.events
                .lock()
                .expect("poll event mutex poisoned")
                .push(PollEvent::After(self.id));
        }
    }

    /// Every random selection must receive its own notification, with no siblings notified.
    #[test]
    fn random_selection_notifies_the_child_that_permitted_the_poll() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let policies: Vec<Box<dyn Policy + Send>> = (0..3)
            .map(|id| {
                Box::new(RecordPolls {
                    id,
                    events: Arc::clone(&events),
                }) as Box<dyn Policy + Send>
            })
            .collect();
        let policy = MergedPolicyBuilder::default()
            .policies(policies)
            .strategy(Strategy::SelectRandom)
            .build()
            .expect("all combiner fields supplied");
        let mut future = Box::pin(Chaos::new(std::future::pending::<()>(), policy));
        let mut cx = Context::from_waker(Waker::noop());

        for _ in 0..64 {
            assert!(future.as_mut().poll(&mut cx).is_pending());
            let mut events = events.lock().expect("poll event mutex poisoned");
            assert!(matches!(
                events.as_slice(),
                [PollEvent::Before(selected), PollEvent::Pending(pending), PollEvent::After(notified)]
                    if selected == pending && selected == notified
            ));
            events.clear();
        }
    }

    /// An empty combiner permits polling without requiring a selected child.
    #[test]
    fn empty_combiners_allow_completion() {
        for strategy in [Strategy::Combine, Strategy::SelectRandom] {
            let policy = MergedPolicyBuilder::default()
                .policies(Vec::new())
                .strategy(strategy)
                .build()
                .expect("all combiner fields supplied");
            let mut future = Box::pin(Chaos::new(std::future::ready(42), policy));
            let mut cx = Context::from_waker(Waker::noop());

            assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(42));
        }
    }

    #[test]
    fn stall_at_poll_yields_on_the_chosen_poll() {
        let polls = Cell::new(0);
        let inner = std::future::poll_fn(|cx| -> Poll<()> {
            polls.set(polls.get() + 1);
            cx.waker().wake_by_ref();
            Poll::Pending
        });
        let mut future = Box::pin(inner.chaos(StallAtPoll::new(2)));
        let mut cx = Context::from_waker(Waker::noop());

        // Poll 1: the inner future is polled.
        assert!(future.as_mut().poll(&mut cx).is_pending());
        assert_eq!(polls.get(), 1);
        // Poll 2: the policy stalls, so the inner future is not polled.
        assert!(future.as_mut().poll(&mut cx).is_pending());
        assert_eq!(polls.get(), 1);
        // Poll 3: the policy lets the inner future through again.
        assert!(future.as_mut().poll(&mut cx).is_pending());
        assert_eq!(polls.get(), 2);
    }

    #[test]
    fn fail_at_poll_injects_the_error() {
        let res = futures::executor::block_on(
            std::future::ready(Ok::<i32, &str>(7)).chaos_result(FailAtPoll::new(1), "boom"),
        );
        assert_eq!(res, Err("boom"));
    }

    #[test]
    fn fail_at_poll_lets_earlier_polls_through() {
        let calls = Cell::new(0);
        let inner = std::future::poll_fn(|cx| {
            if calls.get() == 0 {
                calls.set(1);
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(Ok::<i32, &str>(7))
            }
        });
        let res = futures::executor::block_on(inner.chaos_result(FailAtPoll::new(2), "boom"));
        assert_eq!(res, Err("boom"));
    }

    #[test]
    fn inject_error_policy_fires() {
        let res = futures::executor::block_on(
            std::future::ready(Ok::<i32, &str>(7)).chaos_result(InjectError::new(1.0), "boom"),
        );
        assert_eq!(res, Err("boom"));
    }

    #[test]
    fn gate_parks_until_opened() {
        let (gate, handle) = Gate::new();
        let mut future = Box::pin(std::future::ready(5).chaos(gate));
        let mut cx = Context::from_waker(Waker::noop());

        assert!(future.as_mut().poll(&mut cx).is_pending());
        handle.open();
        assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(5));
    }
}
