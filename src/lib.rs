use derive_builder::Builder;
use rand::seq::IndexedMutRandom;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    /// Will iterate over the policies until one returns pending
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

pub trait Policy {
    // May panic. Returning Pending must arrange a wakeup,
    // unless deliberately injecting a permanent stall.
    fn before_poll(&mut self, cx: &mut Context<'_>) -> Poll<()>;
}

pub struct Chaos<Fut, Policy> {
    inner: Pin<Box<Fut>>,
    policy: Policy,
}

impl<F, P> Chaos<F, P> {
    pub fn new(future: F, policy: P) -> Self {
        Self {
            inner: Box::pin(future),
            policy,
        }
    }
}

impl<F: Future, P: Policy + Unpin> Future for Chaos<F, P> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();

        match this.policy.before_poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(()) => this.inner.as_mut().poll(cx),
        }
    }
}

#[derive(Builder)]
#[builder(pattern = "owned")]
pub struct MergedPolicy {
    policies: Vec<Box<dyn Policy>>,
    strategy: Strategy,
}

impl Policy for MergedPolicy {
    fn before_poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        match self.strategy {
            Strategy::Combine => {
                for policy in self.policies.iter_mut() {
                    if policy.before_poll(cx) == Poll::Pending {
                        return Poll::Pending;
                    }
                }
                Poll::Ready(())
            }
            Strategy::SelectRandom => {
                if let Some(policy) = self.policies.choose_mut(&mut rand::rng()) {
                    policy.before_poll(cx)
                } else {
                    Poll::Ready(())
                }
            }
        }
    }
}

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

#[derive(Clone, Builder)]
pub struct BlockingFuture {
    max_block: Duration,
}

impl Policy for BlockingFuture {
    fn before_poll(&mut self, _cx: &mut Context<'_>) -> Poll<()> {
        let delay = rand::random_range(Duration::default()..=self.max_block);
        std::thread::sleep(delay);
        Poll::Ready(())
    }
}

#[derive(Clone)]
pub struct NeverFinish;

impl Policy for NeverFinish {
    fn before_poll(&mut self, _cx: &mut Context<'_>) -> Poll<()> {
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
pub struct DelayedFuture {
    max_delay: Duration,
    #[builder(setter(skip))]
    sleep: Option<futures_timer::Delay>,
}

impl Policy for DelayedFuture {
    fn before_poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let sleep = self.sleep.get_or_insert_with(|| {
            let delay = rand::random_range(Duration::default()..=self.max_delay);
            futures_timer::Delay::new(delay)
        });
        ready!(Pin::new(sleep).poll(cx));
        self.sleep = None;
        Poll::Ready(())
    }
}
