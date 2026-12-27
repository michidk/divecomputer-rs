//! Executor and clocks shared by the crate's unit tests.
#![allow(dead_code, clippy::unused_async_trait_impl, clippy::panic)]
use crate::{
    Result,
    transport::{Clock, MonotonicClock},
};
use alloc::{rc::Rc, vec::Vec};
use core::{
    cell::{Cell, RefCell},
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};

/// Drives a future whose synthetic transports never wait for real I/O.
///
/// # Panics
/// If the future is still pending after a generous number of polls.
pub(crate) fn run<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    for _ in 0..100_000 {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
    panic!("synthetic transport blocked");
}

/// A clock frozen at zero whose sleeps return immediately.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NoDelay;
impl Clock for NoDelay {
    async fn sleep(&self, _: Duration) {}
}
impl MonotonicClock for NoDelay {
    fn now(&self) -> Result<Duration> {
        Ok(Duration::ZERO)
    }
}

/// A clock that advances by each requested sleep and records it.
#[derive(Clone, Debug, Default)]
pub(crate) struct VirtualClock {
    /// Total time slept; shared so fixtures can observe or advance it.
    pub(crate) elapsed: Rc<Cell<Duration>>,
    /// Every requested sleep, in order.
    pub(crate) sleeps: Rc<RefCell<Vec<Duration>>>,
}
impl Clock for VirtualClock {
    async fn sleep(&self, duration: Duration) {
        self.sleeps.borrow_mut().push(duration);
        self.elapsed
            .set(self.elapsed.get().saturating_add(duration));
    }
}
impl MonotonicClock for VirtualClock {
    fn now(&self) -> Result<Duration> {
        Ok(self.elapsed.get())
    }
}

/// A waker that unparks the current thread, for futures woken by real backend threads.
#[cfg(feature = "std")]
pub(crate) fn thread_waker() -> Waker {
    struct Unpark(std::thread::Thread);
    impl alloc::task::Wake for Unpark {
        fn wake(self: alloc::sync::Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &alloc::sync::Arc<Self>) {
            self.0.unpark();
        }
    }
    Waker::from(alloc::sync::Arc::new(Unpark(std::thread::current())))
}

/// Blocks the current thread on a future woken by real backend threads.
#[cfg(feature = "std")]
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    let waker = thread_waker();
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::park(),
        }
    }
}
