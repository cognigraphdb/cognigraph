//! Run a round's backend reads with a bounded number in flight, answering
//! in the order they were asked for. No runtime is assumed: the futures are
//! polled from the caller's own task.

use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;

/// How many reads one round keeps in flight at most.
pub(super) const IN_FLIGHT: usize = 8;

enum Slot<F, T> {
    Running(Pin<Box<F>>),
    Done(T),
}

/// Start `start(item)` for each item, at most `limit` started and not yet
/// handed back at a time, and hand back each answer in item order through
/// `finish`. `start` runs when an item joins the batch in flight, before
/// any read of that batch is polled, so a check it makes (deadline, budget)
/// holds for the batch as it was queued. A read is sent on its first poll,
/// after the reads ahead of it have been polled; a check that must hold when
/// the read is sent belongs at the start of the future `start` returns. The
/// first error from `start`, a read or `finish` ends the run, and the reads
/// still in flight, sent or not, are dropped.
pub(super) async fn in_order<I, F, T, E>(
    items: Vec<I>,
    limit: usize,
    mut start: impl FnMut(I) -> Result<F, E>,
    mut finish: impl FnMut(T) -> Result<(), E>,
) -> Result<(), E>
where
    F: Future<Output = Result<T, E>>,
{
    let limit = limit.max(1);
    let mut pending = items.into_iter();
    let mut slots: VecDeque<Slot<F, T>> = VecDeque::new();
    poll_fn(|context| {
        loop {
            while slots.len() < limit {
                let Some(item) = pending.next() else { break };
                match start(item) {
                    Ok(read) => slots.push_back(Slot::Running(Box::pin(read))),
                    Err(error) => return Poll::Ready(Err(error)),
                }
            }
            for slot in slots.iter_mut() {
                if let Slot::Running(read) = slot
                    && let Poll::Ready(answer) = read.as_mut().poll(context)
                {
                    match answer {
                        Ok(value) => *slot = Slot::Done(value),
                        Err(error) => return Poll::Ready(Err(error)),
                    }
                }
            }
            let mut handed_back = false;
            while matches!(slots.front(), Some(Slot::Done(_))) {
                let Some(Slot::Done(value)) = slots.pop_front() else {
                    unreachable!()
                };
                if let Err(error) = finish(value) {
                    return Poll::Ready(Err(error));
                }
                handed_back = true;
            }
            if slots.is_empty() && pending.as_slice().is_empty() {
                return Poll::Ready(Ok(()));
            }
            // Freed slots can start more reads at once; otherwise wait for a
            // running read to wake the task.
            if !handed_back {
                return Poll::Pending;
            }
        }
    })
    .await
}

#[cfg(test)]
#[path = "fetch_together_tests.rs"]
mod tests;
