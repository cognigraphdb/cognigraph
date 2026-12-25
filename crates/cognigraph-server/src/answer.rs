//! Large JSON answers, written where the result is.
//!
//! `Json(json!({ "results": rows }))` copies the rows into a second value and
//! writes the text from that one, on the runtime worker that answers. For a
//! result near the memory budget this is three times the result in memory,
//! outside of the slot that is there to bound it, and a worker that serves
//! nobody else meanwhile. An [`Answer`] is written on the thread that made the
//! result, gives each row free once it is text, and gives each piece of the
//! text free once it is sent.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::io::{self, Write};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use cognigraph_core::CogniGraphError;
use hyper::body::{Frame, SizeHint};
use serde::Serialize;
use serde_json::Value;

use crate::sending::{Sending, Share};

/// Text is kept and sent in pieces of this size, so that a long one is never
/// moved to a larger place, which would take it twice.
const PIECE: usize = 256 * 1024;

/// The body of a 200 answer: JSON, already written.
#[derive(Debug, Default)]
pub(crate) struct Answer {
    full: VecDeque<Bytes>,
    last: Vec<u8>,
    /// Bytes not sent yet.
    left: usize,
    /// The same number among those of all answers, where there is a limit.
    share: Option<Share>,
}

impl Answer {
    /// `{"count": …, "results": […]}`
    pub fn rows<T: Serialize>(rows: Vec<T>) -> Result<Self, CogniGraphError> {
        let mut answer = Self::default();
        answer.put(format!(r#"{{"count":{},"results":"#, rows.len()).as_bytes());
        answer.list(rows)?;
        answer.put(b"}");
        Ok(answer)
    }

    /// `{"result": …}`
    pub fn result(value: Value) -> Result<Self, CogniGraphError> {
        let mut answer = Self::default();
        answer.put(br#"{"result":"#);
        match value {
            Value::Array(items) => answer.list(items)?,
            other => serde_json::to_writer(&mut answer, &other)?,
        }
        answer.put(b"}");
        Ok(answer)
    }

    /// This answer, counted in `sending` until it is sent or dropped.
    pub fn counted(mut self, sending: &Arc<Sending>) -> Self {
        self.share = Some(sending.count(self.left));
        self
    }

    fn list<T: Serialize>(&mut self, items: Vec<T>) -> Result<(), CogniGraphError> {
        self.put(b"[");
        // By value: an item is dropped once it is written.
        for (index, item) in items.into_iter().enumerate() {
            if index > 0 {
                self.put(b",");
            }
            serde_json::to_writer(&mut *self, &item)?;
        }
        self.put(b"]");
        Ok(())
    }

    fn put(&mut self, mut text: &[u8]) {
        self.left += text.len();
        while !text.is_empty() {
            if self.last.len() == PIECE {
                let full = std::mem::replace(&mut self.last, Vec::with_capacity(PIECE));
                self.full.push_back(full.into());
            }
            let (now, later) = text.split_at(text.len().min(PIECE - self.last.len()));
            self.last.extend_from_slice(now);
            text = later;
        }
    }

    /// What a client reads.
    #[cfg(test)]
    pub fn json(&self) -> Value {
        let mut text = self.full.iter().flatten().copied().collect::<Vec<u8>>();
        text.extend_from_slice(&self.last);
        serde_json::from_slice(&text).expect("an answer is JSON")
    }
}

impl Write for Answer {
    fn write(&mut self, text: &[u8]) -> io::Result<usize> {
        self.put(text);
        Ok(text.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl hyper::body::Body for Answer {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let piece = self
            .full
            .pop_front()
            .or_else(|| Some(std::mem::take(&mut self.last).into()))
            .filter(|piece| !piece.is_empty());
        let sent = piece.as_ref().map_or(0, Bytes::len);
        self.left -= sent;
        if let Some(share) = &mut self.share {
            share.sent(sent);
        }
        Poll::Ready(piece.map(|piece| Ok(Frame::data(piece))))
    }

    fn is_end_stream(&self) -> bool {
        self.left == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left as u64)
    }
}

impl IntoResponse for Answer {
    fn into_response(self) -> Response {
        let mut response = Response::new(Body::new(self));
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        response
    }
}

#[cfg(test)]
#[path = "answer_tests.rs"]
mod tests;
