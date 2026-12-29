//! Which paths come first when several are asked for, above all where they are
//! equally good or nearly so.

use super::paged_tests::Database;
use super::several_paths_tests::{best, found, link, stores};

/// Three ways here have the same score but for the last digit of the products,
/// and the one that comes first is the last to be read.
#[test]
fn the_search_goes_on_while_an_equal_path_may_come() {
    let edges = [
        link("01", "v/r", "v/b", 0.3),
        link("03", "v/p", "v/q", 0.7),
        link("05", "v/a", "v/r", 0.7),
        link("06", "v/r", "v/q", 1.0),
        link("07", "v/a", "v/p", 1.0),
        link("08", "v/p", "v/b", 1.0),
        link("09", "v/p", "v/q", 0.7),
        link("11", "v/q", "v/b", 0.9),
        link("12", "v/q", "v/p", 1.0),
        link("13", "v/x", "v/p", 1.0),
        link("14", "v/x", "v/p", 0.9),
        link("15", "v/x", "v/q", 0.6),
    ];
    let ways = [
        "v/a -07- v/p -08- v/b",
        "v/a -05- v/r -06- v/q -11- v/b",
        "v/a -07- v/p -03- v/q -11- v/b",
        "v/a -07- v/p -09- v/q -11- v/b",
        "v/a -05- v/r -06- v/q -12- v/p -08- v/b",
        "v/a -05- v/r -01- v/b",
    ];
    let db = Database::new();
    for (mode, store) in stores(&db, &edges) {
        for k in 1..=6 {
            let (paths, _) = found(&store, &best(k, "score"));
            assert_eq!(paths, ways[..k], "{mode}, {k}");
        }
    }
}

/// The search may stop at the first path only when no path that it has not read
/// counts as equal to it: one of those could be shorter, or come first in a
/// traversal.
#[test]
fn the_first_path_is_the_same_however_many_are_asked_for() {
    let nearly = |factor: f64| {
        vec![
            link("b1", "v/a", "v/u", 0.5),
            link("b2", "v/u", "v/w", 1.0),
            link("b3", "v/w", "v/b", 1.0),
            link("c1", "v/a", "v/p", 0.75),
            link("c2", "v/p", "v/q", factor),
            link("c3", "v/q", "v/b", 1.0),
        ]
    };
    let longer = |factor: f64| {
        vec![
            link("b1", "v/a", "v/u", 0.5),
            link("b2", "v/u", "v/b", 1.0),
            link("c1", "v/a", "v/p", 1.0),
            link("c2", "v/p", "v/q", 1.0),
            link("c3", "v/q", "v/b", 0.5 * factor),
        ]
    };
    for (edges, first) in [
        (nearly(0.66666666667), "c1"),
        (nearly(2.0 / 3.0), "b1"),
        (longer(1.0 + 9e-11), "c1"),
        (longer(1.0 + 1e-11), "c1"),
        (longer(1.0 + 1e-15), "b1"),
        (longer(1.0), "b1"),
    ] {
        let db = Database::new();
        for (mode, store) in stores(&db, &edges) {
            for k in 1..=3 {
                let mut opts = best(k, "score");
                opts.path_decay = 1.0;
                let (paths, _) = found(&store, &opts);
                assert_eq!(paths.len(), k.min(2), "{mode}, {k}");
                let begins = format!("v/a -{first}-");
                assert!(paths[0].starts_with(&begins), "{mode}, {k}: {paths:?}");
            }
        }
    }
}

/// Where all edges are alike, the products still differ in their last digits.
/// Nothing may depend on them: fewer paths are always the first of more paths.
#[test]
fn fewer_paths_are_the_first_of_more_paths() {
    let place = |layer: usize, n: usize| match layer {
        0 => "v/a".to_string(),
        _ => format!("v/{layer}{n}"),
    };
    let mut edges = Vec::new();
    for layer in 0..6 {
        for from in 0..if layer == 0 { 1 } else { 3 } {
            for to in 0..3 {
                let key = format!("k{:03}", 500 - edges.len());
                edges.push(link(&key, &place(layer, from), &place(layer + 1, to), 0.9));
            }
        }
    }
    for from in 0..3 {
        edges.push(link(&format!("z{from}"), &place(6, from), "v/b", 0.9));
        edges.push(link(&format!("y{from}"), &place(5, from), "v/b", 0.72));
    }
    let db = Database::new();
    for (mode, store) in stores(&db, &edges) {
        for prefer in ["steps", "score"] {
            let (all, _) = found(&store, &best(100, prefer));
            assert_eq!(all.len(), 100);
            for k in 1..100 {
                let (some, _) = found(&store, &best(k, prefer));
                assert_eq!(some, all[..k], "{mode}, {prefer}, {k}");
            }
        }
    }
}

/// The second path here is found last, and is as good as the one that was the
/// second until then.
#[test]
fn a_path_as_good_as_the_last_one_wanted_takes_its_place() {
    let edges = [
        link("1", "v/a", "v/m", 0.9),
        link("2", "v/a", "v/n", 0.9),
        link("3", "v/m", "v/b", 0.9),
        link("4", "v/m", "v/b", 0.9),
        link("5", "v/n", "v/b", 0.9),
    ];
    let ways = ["v/a -1- v/m -3- v/b", "v/a -1- v/m -4- v/b"];
    let db = Database::new();
    for (mode, store) in stores(&db, &edges) {
        for prefer in ["steps", "score"] {
            let (paths, _) = found(&store, &best(2, prefer));
            assert_eq!(paths, ways, "{mode}, {prefer}");
        }
    }
}

/// Two equal ways. `v/a` is a hub, so its links are read from their other
/// ends, in the order of the links there: once with it, once against it.
#[test]
fn equal_paths_come_in_the_order_of_a_traversal_whichever_end_was_read() {
    for (p, q) in [("1", "2"), ("2", "1")] {
        let db = Database::new();
        let mut edges = vec![
            link("z", "v/a", "v/p", 0.9),
            link("y", "v/a", "v/q", 0.9),
            link(p, "v/p", "v/b", 0.9),
            link(q, "v/q", "v/b", 0.9),
        ];
        for n in 0..200 {
            edges.push(link(&format!("a{n}"), "v/a", &format!("v/a{n}"), 0.9));
        }
        let ways = [
            format!("v/a -y- v/q -{q}- v/b"),
            format!("v/a -z- v/p -{p}- v/b"),
        ];
        for (mode, store) in stores(&db, &edges) {
            for prefer in ["steps", "score"] {
                for k in [1, 2] {
                    let (paths, read) = found(&store, &best(k, prefer));
                    assert_eq!(paths, ways[..k], "{mode}, {prefer}, {k}");
                    assert!(k == 2 || read < 200, "{mode}, {prefer}: {read}");
                }
            }
        }
    }
}

/// A link from a document to itself, and one between two documents that are
/// equally far away, are on no shortest path. The hub in `v/q` makes the
/// search read both.
#[test]
fn a_link_that_leads_no_further_is_on_no_shortest_path() {
    let mut edges = vec![
        link("0", "v/a", "v/a", 1.0),
        link("1", "v/a", "v/p", 0.5),
        link("2", "v/a", "v/r", 0.9),
        link("3", "v/p", "v/r", 1.0),
        link("4", "v/r", "v/q", 0.9),
        link("5", "v/p", "v/q", 0.9),
        link("6", "v/q", "v/b", 1.0),
    ];
    for n in 0..200 {
        edges.push(link(&format!("q{n}"), &format!("v/q{n}"), "v/q", 1.0));
    }
    let ways = [
        "v/a -2- v/r -4- v/q -6- v/b",
        "v/a -1- v/p -5- v/q -6- v/b",
        "v/a -1- v/p -3- v/r -4- v/q -6- v/b",
    ];
    let db = Database::new();
    for (mode, store) in stores(&db, &edges) {
        for k in 1..=4 {
            let (paths, _) = found(&store, &best(k, "steps"));
            assert_eq!(paths, ways[..k.min(3)], "{mode}, {k}");
        }
    }
}

/// `v/x` is reached with a better score over three edges, but then its way to
/// `v/b` is too long. Only the worse way over one edge leaves enough steps, and
/// the hub in `v/b` keeps the search at the other end.
#[test]
fn a_shorter_way_with_a_worse_score_is_followed_too() {
    let mut edges = vec![
        link("bad", "v/a", "v/b", 0.001),
        link("1", "v/a", "v/x", 0.3),
        link("a1", "v/a", "v/a1", 1.0),
        link("a2", "v/a1", "v/a2", 1.0),
        link("a3", "v/a2", "v/x", 1.0),
        link("2", "v/x", "v/y", 0.9),
        link("3", "v/y", "v/z", 0.9),
        link("4", "v/z", "v/w", 0.9),
        link("5", "v/w", "v/b", 0.9),
    ];
    for n in 0..200 {
        edges.push(link(&format!("b{n}"), &format!("v/b{n}"), "v/b", 0.0001));
    }
    let mut opts = best(2, "score");
    opts.max_depth = 5;
    let db = Database::new();
    for (mode, store) in stores(&db, &edges) {
        let (paths, _) = found(&store, &opts);
        let long = "v/a -1- v/x -2- v/y -3- v/z -4- v/w -5- v/b";
        assert_eq!(paths, [long, "v/a -bad- v/b"], "{mode}");
    }
}
