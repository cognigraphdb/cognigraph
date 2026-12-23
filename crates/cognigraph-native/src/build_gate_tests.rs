use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Barrier};
use std::time::Duration;

use super::BuildGates;

const WORKERS: usize = 8;

#[test]
fn one_key_admits_one_worker_at_a_time() {
    let gates = BuildGates::default();
    let inside = AtomicUsize::new(0);
    let most = AtomicUsize::new(0);
    let barrier = Barrier::new(WORKERS);
    std::thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| {
                barrier.wait();
                gates.exclusive("docs", || {
                    let now = inside.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(5));
                    inside.fetch_sub(1, Ordering::SeqCst);
                });
            });
        }
    });
    assert_eq!(most.load(Ordering::SeqCst), 1);
    assert_eq!(gates.open_gates(), 0);
}

#[test]
fn a_held_key_does_not_block_another_key() {
    let gates = Arc::new(BuildGates::default());
    let (entered, wait_entered) = mpsc::channel();
    let (release, wait_release) = mpsc::channel::<()>();
    let holder = {
        let gates = gates.clone();
        std::thread::spawn(move || {
            gates.exclusive("docs", || {
                entered.send(()).unwrap();
                wait_release.recv().unwrap();
            });
        })
    };
    wait_entered.recv().unwrap();

    // A different key, and the same text in a different case, pass at once.
    let (done, wait_done) = mpsc::channel();
    let other = {
        let gates = gates.clone();
        std::thread::spawn(move || {
            let value = gates.exclusive("other", || 7) + gates.exclusive("Docs", || 1);
            done.send(value).unwrap();
        })
    };
    assert_eq!(wait_done.recv_timeout(Duration::from_secs(10)), Ok(8));
    other.join().unwrap();
    assert_eq!(gates.open_gates(), 1);

    release.send(()).unwrap();
    holder.join().unwrap();
    assert_eq!(gates.open_gates(), 0);
}

#[test]
fn a_waiter_enters_after_the_holder_and_sees_its_work() {
    let gates = Arc::new(BuildGates::default());
    let published = Arc::new(AtomicUsize::new(0));
    let (entered, wait_entered) = mpsc::channel();
    let (release, wait_release) = mpsc::channel::<()>();
    let holder = {
        let (gates, published) = (gates.clone(), published.clone());
        std::thread::spawn(move || {
            gates.exclusive("docs", || {
                entered.send(()).unwrap();
                wait_release.recv().unwrap();
                published.store(42, Ordering::SeqCst);
            });
        })
    };
    wait_entered.recv().unwrap();
    let waiter = {
        let (gates, published) = (gates.clone(), published.clone());
        std::thread::spawn(move || gates.exclusive("docs", || published.load(Ordering::SeqCst)))
    };
    // The waiter is parked on the gate, or about to be; either way it cannot
    // read before the holder publishes.
    std::thread::sleep(Duration::from_millis(50));
    release.send(()).unwrap();
    assert_eq!(waiter.join().unwrap(), 42);
    holder.join().unwrap();
    assert_eq!(gates.open_gates(), 0);
}

#[test]
fn a_panic_inside_the_gate_neither_wedges_nor_leaks_the_key() {
    let gates = Arc::new(BuildGates::default());
    let crashed = {
        let gates = gates.clone();
        std::thread::spawn(move || gates.exclusive("docs", || panic!("build failed")))
    };
    assert!(crashed.join().is_err());
    assert_eq!(gates.open_gates(), 0);
    assert_eq!(gates.exclusive("docs", || "rebuilt"), "rebuilt");
    assert_eq!(gates.open_gates(), 0);
}

#[test]
fn an_error_result_releases_the_gate_like_any_other_value() {
    let gates = BuildGates::default();
    let failed: Result<(), String> = gates.exclusive("docs", || Err("disk full".to_string()));
    assert_eq!(failed, Err("disk full".to_string()));
    assert_eq!(gates.exclusive("docs", || Ok::<_, String>(1)), Ok(1));
    assert_eq!(gates.open_gates(), 0);
}

#[test]
fn many_keys_leave_nothing_behind() {
    let gates = BuildGates::default();
    std::thread::scope(|scope| {
        for worker in 0..WORKERS {
            let gates = &gates;
            scope.spawn(move || {
                for key in 0..200 {
                    gates.exclusive(&format!("{}-{key}", worker % 2), || ());
                }
            });
        }
    });
    assert_eq!(gates.open_gates(), 0);
}

#[test]
fn callers_that_share_keys_never_wait_for_each_other() {
    let gates = BuildGates::default();
    let inside = [AtomicUsize::new(0), AtomicUsize::new(0)];
    let lists: [&[&str]; 4] = [&["a", "b"], &["b", "a"], &["b"], &["a", "b", "a"]];
    std::thread::scope(|scope| {
        for list in lists.into_iter().cycle().take(WORKERS) {
            let (gates, inside) = (&gates, &inside);
            scope.spawn(move || {
                for _ in 0..200 {
                    gates.exclusive_all(list, || {
                        for (key, inside) in ["a", "b"].iter().zip(inside) {
                            if list.contains(key) {
                                assert_eq!(inside.fetch_add(1, Ordering::SeqCst), 0);
                                std::thread::yield_now();
                                inside.fetch_sub(1, Ordering::SeqCst);
                            }
                        }
                    });
                }
            });
        }
    });
    assert_eq!(gates.open_gates(), 0);
    assert_eq!(gates.exclusive_all(&[], || 7), 7);
}
