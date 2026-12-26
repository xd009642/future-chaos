use derive_builder::Builder;
use futures::future::FusedFuture;
use pin_project_lite::pin_project;
use rand::seq::IndexedMutRandom;
use std::future::Future;
use std::ops::Range;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

#[cfg(feature = "attributes")]
pub use future_chaos_macros::chaos;

/// Extension trait to make it easier to attach chaos policies to futures.
pub trait ChaosInstrument<P>: Sized + Future {
    fn chaos(self, policy: P) -> ChaosFuture<Self, P> {
        ChaosFuture {
            inner: Chaos::new(self, policy),
        }
    }
}

impl<T: Sized + Future, P> ChaosInstrument<P> for T {}

pin_project! {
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

/// When creating a (`MergedPolicy`)[future_chaos::MergedPolicy] specify the algorithm used to
/// combine the policies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    /// Run policies in order, resuming at the child that returned pending.
    Combine,
    /// Select a random policy to run
    SelectRandom,
}

// Cancellation at different stages (drop the future at a random wake point) (this only makes sense
// for futures that might be cancelled... hmm needs more thought)
// Extra yields (more Poll::Pending)
// Delayed completion (after Poll::Ready delay delivering the Ready higher up)
// Permanent Stalls (never Ready)
// Wakeup Pertburbation - extra wakeups, batch wakeups together
// Injecting errors to Future<Output=Result<T, E>>
// Correlated failures - make groups of futures slow together
// Completion-order variation (trying to shift the time between things)

/// A policy is an approach to apply "chaos" to the given future.
pub trait Policy {
    /// Before choosing to poll the future decide if we're ready for the future to poll or if we'll
    /// without the poll.
    fn before_poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        Poll::Ready(())
    }

    /// Actions to be applied after polling the future
    fn after_poll(&mut self) {}

    /// Actions to apply after the future has returned `Poll::Pending`
    fn after_pending(&mut self, _cx: &mut Context<'_>) {}

    /// After the future has completed deciding if we're ready to return the future or not.
    fn after_ready(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        Poll::Ready(())
    }
}

pin_project! {
    /// Wrapper around a future which applies some amount of chaos to the future when polling.
    pub struct Chaos<Fut: Future, Policy> {
        #[pin]
        inner: Fut,
        policy: Policy,
        output: Option<Fut::Output>,
        terminated: bool,
    }
}

impl<F: Future, P> Chaos<F, P> {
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

#[derive(Builder)]
#[builder(pattern = "owned")]
pub struct MergedPolicy {
    policies: Vec<Box<dyn Policy + Send>>,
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

#[derive(Clone, Builder)]
#[builder(build_fn(validate = "Self::validate"))]
pub struct BlockingFuture {
    /// The range of blocking durations must be nonempty (`start < end`).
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

#[derive(Clone)]
pub struct NeverPoll;

impl Policy for NeverPoll {
    fn before_poll(&mut self, _cx: &mut Context<'_>) -> Poll<()> {
        Poll::Pending
    }
}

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

#[derive(Clone, Builder)]
pub struct CanPanic {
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

#[derive(Builder)]
#[builder(build_fn(validate = "Self::validate"))]
pub struct DelayedFuture {
    /// The range of delays must be nonempty (`start < end`).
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

/// Causes the future to wake after so many pending calls.
pub struct SpuriousPolls {
    remaining: usize,
}

impl SpuriousPolls {
    /// Create a new policy which triggers `budget` spurious polls.
    pub fn new(budget: usize) -> Self {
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
}
