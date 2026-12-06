//! Reads run a bounded number at a time, answer in the order asked, and the
//! first error ends the run without starting more reads.

use std::cell::Cell;

use super::in_order;

async fn yields(times: usize) {
    for _ in 0..times {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn answers_come_back_in_item_order_with_a_bounded_number_in_flight() {
    let in_flight = Cell::new(0usize);
    let most = Cell::new(0usize);
    let mut answers = Vec::new();
    let (in_flight, most) = (&in_flight, &most);
    // Later items finish first, so completion order is the reverse of the
    // order asked for.
    in_order(
        (0..20usize).collect(),
        4,
        |item| {
            Ok::<_, String>(async move {
                in_flight.set(in_flight.get() + 1);
                most.set(most.get().max(in_flight.get()));
                yields(20 - item).await;
                in_flight.set(in_flight.get() - 1);
                Ok(item * 10)
            })
        },
        |answer| {
            answers.push(answer);
            Ok(())
        },
    )
    .await
    .unwrap();
    assert_eq!(answers, (0..20).map(|i| i * 10).collect::<Vec<_>>());
    assert_eq!(most.get(), 4);
}

#[tokio::test]
async fn a_refused_start_ends_the_run_and_starts_nothing_more() {
    let started = Cell::new(0usize);
    let error = in_order(
        (0..10usize).collect(),
        8,
        |item| {
            if item == 3 {
                return Err(format!("refused {item}"));
            }
            started.set(started.get() + 1);
            Ok(async move { Ok(item) })
        },
        |_| Ok(()),
    )
    .await
    .unwrap_err();
    assert_eq!(error, "refused 3");
    assert_eq!(started.get(), 3);
}

#[tokio::test]
async fn a_failed_read_or_a_refused_answer_ends_the_run() {
    let error = in_order(
        (0..10usize).collect(),
        2,
        |item| {
            Ok(async move {
                yields(1).await;
                if item == 4 {
                    Err(format!("read {item}"))
                } else {
                    Ok(item)
                }
            })
        },
        |_| Ok(()),
    )
    .await
    .unwrap_err();
    assert_eq!(error, "read 4");

    let mut seen = Vec::new();
    let error = in_order(
        (0..10usize).collect(),
        1,
        |item| Ok(async move { Ok(item) }),
        |item| {
            seen.push(item);
            if item == 2 {
                Err("answer 2".to_string())
            } else {
                Ok(())
            }
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error, "answer 2");
    assert_eq!(seen, [0, 1, 2]);
}

#[tokio::test]
async fn no_items_and_a_zero_limit_still_finish() {
    in_order(
        Vec::<usize>::new(),
        8,
        |item| Ok::<_, String>(async move { Ok(item) }),
        |_| Ok(()),
    )
    .await
    .unwrap();
    let mut seen = Vec::new();
    in_order(
        vec![1usize, 2],
        0,
        |item| Ok::<_, String>(async move { Ok(item) }),
        |item| {
            seen.push(item);
            Ok(())
        },
    )
    .await
    .unwrap();
    assert_eq!(seen, [1, 2]);
}
