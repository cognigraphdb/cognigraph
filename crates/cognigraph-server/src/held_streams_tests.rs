//! Which answers a look gives up. What a client and a connection make of it is
//! in `serve_http2_tests.rs`.

use std::future::poll_fn;

use super::*;

fn at(written: u64, received: u64) -> Progress {
    Progress { written, received }
}

/// The next piece, or `None` when the body was given up.
async fn next(body: &mut Body) -> Option<usize> {
    match poll_fn(|context| Pin::new(&mut *body).poll_frame(context)).await {
        Some(Ok(frame)) => Some(frame.into_data().unwrap().len()),
        Some(Err(_)) => None,
        None => panic!("the end"),
    }
}

#[tokio::test]
async fn an_answer_is_given_up_when_nothing_is_taken_between_two_looks() {
    let streams = HeldStreams::default();
    assert!(!streams.any());
    let mut body = streams.hold(Body::from(vec![b'x'; 100_000]));
    assert!(streams.any());
    streams.look(at(0, 0), at(10, 10));
    assert_eq!(next(&mut body).await, Some(PIECE));
    streams.look(at(10, 10), at(20, 20));
    assert_eq!(next(&mut body).await, Some(PIECE));
    streams.look(at(20, 20), at(30, 30));
    streams.look(at(30, 30), at(30, 30));
    assert_eq!(next(&mut body).await, None);
    assert!(!body.is_end_stream());
}

/// The last piece was taken when 5,000 bytes were written. Until the client has
/// them it cannot ask for more.
#[tokio::test]
async fn what_is_on_its_way_to_a_slow_client_counts_as_taken() {
    let streams = HeldStreams::default();
    let mut body = streams.hold(Body::from(vec![b'x'; 100_000]));
    assert_eq!(next(&mut body).await, Some(PIECE));
    streams.look(at(0, 0), at(5_000, 1_000));
    streams.look(at(5_000, 1_000), at(5_000, 2_000));
    streams.look(at(5_000, 2_000), at(9_000, 4_999));
    assert_eq!(next(&mut body).await, Some(PIECE));
    // And one that receives nothing of it is as stuck as any.
    streams.look(at(9_000, 4_999), at(9_000, 5_000));
    streams.look(at(9_000, 5_000), at(9_000, 5_000));
    assert_eq!(next(&mut body).await, None);
}

/// Others keep the connection busy; the client has all there was of this one.
#[tokio::test]
async fn what_others_take_does_not_count() {
    let streams = HeldStreams::default();
    let mut stuck = streams.hold(Body::from("stuck"));
    let mut busy = streams.hold(Body::from(vec![b'x'; 100_000]));
    streams.look(at(0, 0), at(5_000, 5_000));
    assert_eq!(next(&mut busy).await, Some(PIECE));
    streams.look(at(5_000, 5_000), at(9_000, 8_000));
    assert_eq!(next(&mut stuck).await, None);
    assert_eq!(next(&mut busy).await, Some(PIECE));
}

#[tokio::test]
async fn a_body_is_handed_over_whole_in_small_pieces() {
    let streams = HeldStreams::default();
    let mut body = streams.hold(Body::from(vec![b'x'; PIECE * 2 + 1]));
    assert_eq!(body.size_hint().exact(), Some(PIECE as u64 * 2 + 1));
    assert_eq!(next(&mut body).await, Some(PIECE));
    assert_eq!(body.size_hint().exact(), Some(PIECE as u64 + 1));
    assert!(!body.is_end_stream());
    assert_eq!(next(&mut body).await, Some(PIECE));
    assert_eq!(next(&mut body).await, Some(1));
    assert!(body.is_end_stream());
    assert!(streams.hold(Body::empty()).is_end_stream());
}
