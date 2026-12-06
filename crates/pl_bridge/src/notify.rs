// SPDX-License-Identifier: AGPL-3.0-or-later
//! The one coalescing path from worker threads to a QObject (spec §5.5 "Results to the GUI are
//! coalesced"; research note R4 §3). Workers push messages into a bounded ready list and flip an
//! `AtomicBool`; only the push that flips it from false to true calls the waker, which queues one
//! closure on the Qt thread (`CxxQtThread::queue(..).ok()`). That closure calls
//! [`GuiNotifier::drain_into`], which clears the flag *before* taking the messages, so a message
//! pushed during a drain wakes the GUI again and nothing is lost.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crossbeam_channel::{Receiver, Sender, TrySendError};

/// Ready-list capacity per QObject. A full list drops the message and counts it. Every message
/// type in the bridge is either a hint whose state also lives in a snapshot or bounded by the work
/// that produced it, so the owner re-reads its snapshot on drain and no state is lost.
pub const READY_CAPACITY: usize = 4096;

/// Wakes the GUI thread once; returns `false` when the QObject is gone.
pub type Waker = Box<dyn Fn() -> bool + Send + Sync>;

struct Shared<M> {
    pending: AtomicBool,
    /// Set when the [`GuiNotifier`] (the only receiver) is dropped, so `poke` stops waking. A
    /// `send` learns the same from the channel; crossbeam-channel 0.5.17 has no public
    /// `Sender::is_disconnected` for the message-less `poke`.
    closed: AtomicBool,
    dropped: AtomicU64,
    tx: Sender<M>,
    waker: Waker,
}

/// The receiving side, owned by one QObject and drained on the GUI thread.
pub struct GuiNotifier<M> {
    shared: Arc<Shared<M>>,
    rx: Receiver<M>,
}

/// The sending side, cloned into workers.
pub struct GuiSender<M> {
    shared: Arc<Shared<M>>,
}

impl<M> Clone for GuiSender<M> {
    fn clone(&self) -> Self {
        GuiSender {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl<M> Drop for GuiNotifier<M> {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::SeqCst);
    }
}

impl<M: Send + 'static> GuiNotifier<M> {
    /// A notifier whose `waker` queues one drain on the GUI thread.
    pub fn new(waker: Waker) -> GuiNotifier<M> {
        let (tx, rx) = crossbeam_channel::bounded(READY_CAPACITY);
        let shared = Shared {
            pending: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            dropped: AtomicU64::new(0),
            tx,
            waker,
        };
        GuiNotifier {
            shared: Arc::new(shared),
            rx,
        }
    }

    /// A sender for worker threads.
    pub fn sender(&self) -> GuiSender<M> {
        GuiSender {
            shared: Arc::clone(&self.shared),
        }
    }

    /// On the GUI thread, from the queued closure: clears the wake flag, then appends every
    /// message that has arrived to `out`, in arrival order per sender.
    pub fn drain_into(&self, out: &mut Vec<M>) {
        // Clear first: a push that lands after this store wakes the GUI again (no lost wake-up).
        self.shared.pending.store(false, Ordering::SeqCst);
        out.extend(self.rx.try_iter());
    }

    /// Messages dropped because the ready list was full.
    pub fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }
}

impl<M: Send + 'static> GuiSender<M> {
    /// Pushes one message and wakes the GUI thread unless a wake is already pending. Never blocks.
    pub fn send(&self, msg: M) {
        match self.shared.tx.try_send(msg) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.shared.dropped.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => return,
        }
        self.wake();
    }

    /// Wakes the GUI thread without a message (the owner re-reads its snapshots).
    pub fn poke(&self) {
        if self.shared.closed.load(Ordering::SeqCst) {
            return;
        }
        self.wake();
    }

    fn wake(&self) {
        // Only the push that flips false -> true queues a drain. If the queue fails (the QObject is
        // gone), `pending` stays true, so a dead object is never woken again.
        if !self.shared.pending.swap(true, Ordering::SeqCst) {
            let _alive = (self.shared.waker)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn counting(alive: bool) -> (Arc<AtomicUsize>, Waker) {
        let wakes = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&wakes);
        (
            wakes,
            Box::new(move || {
                seen.fetch_add(1, Ordering::SeqCst);
                alive
            }),
        )
    }

    #[test]
    fn a_thousand_results_from_four_threads_queue_one_call() {
        let (wakes, waker) = counting(true);
        let notifier = GuiNotifier::<u32>::new(waker);
        std::thread::scope(|s| {
            for t in 0..4u32 {
                let tx = notifier.sender();
                s.spawn(move || {
                    for i in 0..250 {
                        tx.send(t * 1000 + i);
                    }
                });
            }
        });
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            1,
            "1,000 results, one queued call"
        );
        let mut out = Vec::new();
        notifier.drain_into(&mut out);
        assert_eq!(out.len(), 1000);
        for t in 0..4u32 {
            let mine: Vec<u32> = out.iter().copied().filter(|v| v / 1000 == t).collect();
            assert!(
                mine.windows(2).all(|w| w[0] < w[1]),
                "per-sender order is kept"
            );
        }
        notifier.sender().send(7);
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            2,
            "the first result after a drain wakes again"
        );
    }

    #[test]
    fn a_message_sent_during_a_drain_wakes_again_and_is_kept() {
        let (wakes, waker) = counting(true);
        let notifier = GuiNotifier::<u32>::new(waker);
        let tx = notifier.sender();
        tx.send(1);
        let mut out = Vec::new();
        notifier.drain_into(&mut out);
        tx.send(2); // arrives after the flag was cleared: a second wake is due
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
        notifier.drain_into(&mut out);
        assert_eq!(out, vec![1, 2]);
    }

    #[test]
    fn a_full_ready_list_counts_drops_and_still_wakes_once() {
        let (wakes, waker) = counting(true);
        let notifier = GuiNotifier::<usize>::new(waker);
        let tx = notifier.sender();
        for i in 0..READY_CAPACITY + 10 {
            tx.send(i);
        }
        assert_eq!(notifier.dropped(), 10);
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        let mut out = Vec::new();
        notifier.drain_into(&mut out);
        assert_eq!(out.len(), READY_CAPACITY);
    }

    #[test]
    fn a_dead_qobject_is_woken_once_and_never_again() {
        let (wakes, waker) = counting(false);
        let notifier = GuiNotifier::<u8>::new(waker);
        let tx = notifier.sender();
        tx.send(1);
        tx.send(2);
        tx.poke();
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            1,
            "after a failed queue the flag stays set"
        );
    }

    #[test]
    fn sending_after_the_notifier_is_gone_does_nothing() {
        let (wakes, waker) = counting(true);
        let notifier = GuiNotifier::<u8>::new(waker);
        let tx = notifier.sender();
        drop(notifier);
        tx.send(1);
        tx.poke();
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn poke_wakes_without_a_message() {
        let (wakes, waker) = counting(true);
        let notifier = GuiNotifier::<u8>::new(waker);
        notifier.sender().poke();
        notifier.sender().poke();
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        let mut out = Vec::new();
        notifier.drain_into(&mut out);
        assert!(out.is_empty());
    }
}
