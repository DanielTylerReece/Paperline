// SPDX-License-Identifier: AGPL-3.0-or-later
//! The one coalescing path from worker threads to a QObject (spec §5.5 "Results to the GUI are
//! coalesced"; research note R4 §3). Workers push messages into a bounded ready list and flip an
//! `AtomicBool`; only the push that flips it from false to true calls the waker, which queues one
//! closure on the Qt thread (`CxxQtThread::queue(..).ok()`). That closure calls
//! [`GuiNotifier::drain_into`], which clears the flag *before* taking the messages, so a message
//! pushed during a drain wakes the GUI again and nothing is lost.
//!
//! The ready list is a crossbeam *list* channel with an atomic length cap, not an array channel of
//! `READY_CAPACITY` slots: an array channel allocates and touches every slot up front (64 KiB for
//! `u32`, about 0.5-0.9 MiB for 100-200-byte message enums, per QObject and per document window),
//! while the list grows in blocks of 31 messages with what is actually waiting.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crossbeam_channel::{Receiver, Sender};

/// Ready-list bound per QObject (an upper bound only: nothing is allocated for it up front). A full
/// list drops the message and counts it. Every message type in the bridge is either a hint whose
/// state also lives in a snapshot or bounded by the work that produced it, so the owner re-reads its
/// snapshot on drain and no state is lost. 4096 leaves room for the largest burst a frame can see
/// (a thousand-document library's thumbnails or row diffs, E5) while bounding a stalled GUI thread.
pub const READY_CAPACITY: usize = 4096;

/// Wakes the GUI thread once; returns `false` when the QObject is gone.
pub type Waker = Box<dyn Fn() -> bool + Send + Sync>;

struct Shared<M> {
    pending: AtomicBool,
    /// Set when the [`GuiNotifier`] (the only receiver) is dropped, so `poke` stops waking. A
    /// `send` learns the same from the channel; crossbeam-channel 0.5.17 has no public
    /// `Sender::is_disconnected` for the message-less `poke`.
    closed: AtomicBool,
    /// Messages sent and not yet drained (the cap's count).
    queued: AtomicUsize,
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
        let (tx, rx) = crossbeam_channel::unbounded();
        let shared = Shared {
            pending: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            queued: AtomicUsize::new(0),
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
        // Clear first, with a read-modify-write (G25). Every write to `pending` is then an RMW
        // (`wake`'s `swap(true)`, this `swap(false)`), so this swap reads the last wake's `true` and,
        // being Acquire, synchronizes with every `send`/`poke` whose wake was coalesced into this
        // drain (each heads a release sequence that reaches it): their messages and their snapshot
        // writes (a `poke` carries none of its own) are visible below. A push whose swap comes after
        // this one reads `false` and wakes the GUI again (no lost wake-up); Release lets that push
        // synchronize with this drain in turn. A plain store acquires nothing: a coalesced `poke`'s
        // earlier writes (e.g. the engine's `answered`, loaded with Acquire, not SeqCst) need not be
        // visible to the drain that took its wake-up. Messages were safe either way (the channel's
        // own SeqCst fence and CAS order them); poke snapshots were not.
        let _ = self.shared.pending.swap(false, Ordering::AcqRel);
        let before = out.len();
        out.extend(self.rx.try_iter());
        // Each drained message was counted by its sender before it was sent, so this never underflows.
        self.shared
            .queued
            .fetch_sub(out.len() - before, Ordering::AcqRel);
    }

    /// Messages dropped because the ready list was full.
    pub fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }
}

impl<M: Send + 'static> GuiSender<M> {
    /// Pushes one message and wakes the GUI thread unless a wake is already pending. Never blocks.
    pub fn send(&self, msg: M) {
        if self.shared.closed.load(Ordering::SeqCst) {
            return;
        }
        if self.shared.queued.fetch_add(1, Ordering::AcqRel) >= READY_CAPACITY {
            self.shared.queued.fetch_sub(1, Ordering::AcqRel);
            self.shared.dropped.fetch_add(1, Ordering::Relaxed);
        } else if self.shared.tx.send(msg).is_err() {
            // The notifier went away after the check above (an unbounded send fails only then).
            self.shared.queued.fetch_sub(1, Ordering::AcqRel);
            return;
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
    fn draining_makes_room_again() {
        let (_wakes, waker) = counting(true);
        let notifier = GuiNotifier::<usize>::new(waker);
        let tx = notifier.sender();
        let mut out = Vec::new();
        for round in 0..3 {
            for i in 0..READY_CAPACITY {
                tx.send(i);
            }
            out.clear();
            notifier.drain_into(&mut out);
            assert_eq!(out.len(), READY_CAPACITY, "round {round}");
        }
        assert_eq!(notifier.dropped(), 0);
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

    /// G25: a `poke` whose wake-up was coalesced into a drain already queued has its earlier writes visible to that
    /// drain (here `answered`, which the engine stores with Release and the GUI loads with Acquire). The poker finishes
    /// before the drain starts, ordered by a Relaxed flag that creates no happens-before of its own. On x86-64 hardware
    /// this cannot fail either way (the old SeqCst store is a locked XCHG); under Miri's weak-memory emulation the old
    /// plain `store(false)` fails it for some seeds (nightly miri job: `-Zmiri-many-seeds=0..64`).
    #[test]
    fn a_poke_coalesced_into_a_queued_drain_is_seen_by_that_drain() {
        let (wakes, waker) = counting(true);
        let notifier = GuiNotifier::<()>::new(waker);
        let sender = notifier.sender();
        sender.poke(); // a drain is queued: pending is true, one wake-up
        let answered = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let poker = {
            let (answered, done, sender) =
                (Arc::clone(&answered), Arc::clone(&done), sender.clone());
            std::thread::spawn(move || {
                answered.store(true, Ordering::Release);
                sender.poke();
                done.store(true, Ordering::Relaxed);
            })
        };
        // `is_finished` too, so a poker that died early ends the wait (its panic surfaces at the join).
        while !done.load(Ordering::Relaxed) && !poker.is_finished() {
            std::thread::yield_now();
        }
        notifier.drain_into(&mut Vec::new());
        let seen = answered.load(Ordering::Acquire);
        poker.join().unwrap();
        assert!(
            seen || wakes.load(Ordering::SeqCst) == 2,
            "a poke coalesced into this drain must be visible to it"
        );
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
