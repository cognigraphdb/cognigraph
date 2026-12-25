use super::*;
use crate::alloc_probe::thread_peak;
use axum::body::to_bytes;
use hyper::body::Body as _;
use serde_json::json;

async fn sent(answer: Answer) -> (Response, Bytes) {
    let (parts, body) = answer.into_response().into_parts();
    let text = to_bytes(body, usize::MAX).await.unwrap();
    (Response::from_parts(parts, Body::empty()), text)
}

/// Rows of every kind of value, and texts whose ends fall on, before and after
/// the end of a piece.
fn rows() -> Vec<Value> {
    let mut rows = vec![
        json!(null),
        json!({}),
        json!([]),
        json!(-0.0),
        json!({ "é\"\n": ["\u{0}", 1e300] }),
    ];
    for length in [PIECE - 1, PIECE, PIECE + 1, 3 * PIECE + 7, 1] {
        rows.push(json!("x".repeat(length)));
    }
    rows
}

#[tokio::test]
async fn the_text_is_the_one_that_json_gives() {
    for rows in [vec![], vec![json!(1)], rows()] {
        let expected = json!({ "count": rows.len(), "results": rows }).to_string();
        let answer = Answer::rows(rows).unwrap();
        assert_eq!(answer.size_hint().exact(), Some(expected.len() as u64));
        let (response, text) = sent(answer).await;
        assert_eq!(text, expected.as_bytes());
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["content-type"], "application/json");
    }
    for value in [
        json!(null),
        json!([]),
        json!("x"),
        json!(rows()),
        rows()[4].clone(),
    ] {
        let expected = json!({ "result": value }).to_string();
        let (_, text) = sent(Answer::result(value).unwrap()).await;
        assert_eq!(text, expected.as_bytes());
    }
}

#[test]
fn a_piece_is_free_once_it_is_sent() {
    let mut answer = Answer::rows(rows()).unwrap();
    let mut left = answer.size_hint().exact().unwrap();
    let mut context = Context::from_waker(std::task::Waker::noop());
    let mut pieces = 0;
    while let Poll::Ready(Some(Ok(frame))) = Pin::new(&mut answer).poll_frame(&mut context) {
        let piece = frame.into_data().unwrap();
        assert!(!piece.is_empty() && piece.len() <= PIECE);
        left -= piece.len() as u64;
        assert_eq!(answer.size_hint().exact(), Some(left));
        assert_eq!(answer.is_end_stream(), left == 0);
        pieces += 1;
    }
    assert_eq!((left, pieces > 6), (0, true));
}

/// Whatever the result weighs, writing it takes little more: a row is dropped
/// when it is text. The usual way takes it twice more.
#[test]
fn an_answer_does_not_hold_its_result_twice() {
    let texts = || -> Vec<Value> { (0..400).map(|_| json!("x".repeat(50_000))).collect() };
    let objects = || -> Vec<Value> {
        (0..40_000)
            .map(|n| json!({ "number": n, "name": "a short text", "list": [n, n] }))
            .collect()
    };
    for (kind, make) in [
        ("texts", &texts as &dyn Fn() -> Vec<Value>),
        ("objects", &objects),
    ] {
        let (rows, held) = thread_peak(make);
        let (answer, more) = thread_peak(|| Answer::rows(rows).unwrap());
        assert!(answer.left > 1 << 20);
        assert!(
            more < held / 10 + 2 * PIECE,
            "{kind}: {more} on top of {held}"
        );
        let (_, more) = thread_peak(|| json!({ "results": make() }).to_string());
        assert!(more > 2 * held, "{kind}: the measure works");
    }
}
