//! How much text of finished answers waits for its clients, over all requests.
//!
//! An answer leaves the slot in which it was made when it is finished, so that
//! a slow client does not keep others from running. Without a limit on what
//! then waits, any number of answers near the memory budget could be in memory
//! at once. While they hold as much as all slots together may, nothing new
//! starts: what is finished is never thrown away, and a client that takes
//! nothing is disconnected (`send_timeout.rs`), so the wait ends.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::Notify;

#[derive(Debug, Default)]
pub(crate) struct Sending {
    bytes: AtomicUsize,
    /// Nothing starts while this much waits. `None`: no limit.
    most: Option<usize>,
    less: Notify,
}

impl Sending {
    pub fn new(most: Option<usize>) -> Self {
        Self {
            most,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub fn most(&self) -> Option<usize> {
        self.most
    }

    /// Wait until less than the limit is waiting to be sent.
    pub async fn room(&self) {
        let Some(most) = self.most else { return };
        let mut told = false;
        loop {
            // Listen before looking, or a change in between would be missed.
            let mut less = std::pin::pin!(self.less.notified());
            less.as_mut().enable();
            let unsent = self.bytes.load(Ordering::SeqCst);
            if unsent < most {
                return;
            }
            // Requests that are refused for this have done nothing wrong.
            if !std::mem::replace(&mut told, true) {
                tracing::warn!(
                    unsent_bytes = unsent,
                    limit_bytes = most,
                    "a query waits: clients have yet to take the answers of earlier ones"
                );
            }
            less.await;
        }
    }

    /// Count `bytes` of an answer until they are sent or dropped.
    pub fn count(self: &Arc<Self>, bytes: usize) -> Share {
        self.bytes.fetch_add(bytes, Ordering::SeqCst);
        Share {
            of: self.clone(),
            bytes,
        }
    }
}

/// What one answer has yet to send.
#[derive(Debug)]
pub(crate) struct Share {
    of: Arc<Sending>,
    bytes: usize,
}

impl Share {
    pub fn sent(&mut self, bytes: usize) {
        self.bytes -= bytes;
        let before = self.of.bytes.fetch_sub(bytes, Ordering::SeqCst);
        if let Some(most) = self.of.most
            && before >= most
            && before - bytes < most
        {
            self.of.less.notify_waiters();
        }
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.sent(self.bytes);
    }
}
