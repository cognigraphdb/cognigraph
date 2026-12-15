use super::*;
use serde_json::json;

/// A fake server holding `total` neurons that answers each page request and
/// records the paths it was asked for.
fn server(total: usize, paths: &mut Vec<String>) -> impl FnMut(&str) -> Result<Value, String> + '_ {
    move |path: &str| {
        paths.push(path.to_string());
        let offset: usize = path
            .split("offset=")
            .nth(1)
            .and_then(|rest| rest.split('&').next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        let end = total.min(offset + PAGE);
        let neurons: Vec<Value> = (offset..end)
            .map(|i| json!({"_key": format!("n{i}")}))
            .collect();
        Ok(json!({"neurons": neurons, "has_more": end < total}))
    }
}

#[test]
fn every_limit_selects_the_oldest_across_pages_and_breaks_ties_by_key() {
    let rows: Vec<_> = (0..PAGE + 3)
        .map(|i| json!({"_key":format!("n{i:04}"), "proposed_at":(PAGE+2-i)/2}))
        .collect();
    let pending = |limit| {
        let mut pages = rows.chunks(PAGE).peekable();
        pending_neurons("/neurons?status=proposed", limit, |path| {
            let page = pages.next().unwrap();
            assert!(path.ends_with(if page.len() == PAGE {
                "offset=0"
            } else {
                "offset=1000"
            }));
            Ok(json!({"neurons":page,"has_more":pages.peek().is_some()}))
        })
        .unwrap()
    };
    let full = pending(None);
    assert_eq!(full.len(), rows.len());
    assert_eq!(full[0]["_key"], "n1001");
    assert_eq!(full[1]["_key"], "n1002");
    for limit in [0, 1, 2, 3, 999, 1000, 1001, 1003, 2000] {
        assert_eq!(pending(Some(limit as u64)), full[..limit.min(full.len())]);
    }
}

#[test]
fn every_page_is_read_until_the_server_has_no_more() {
    let mut paths = Vec::new();
    let neurons =
        all_neurons("/neurons?status=accepted", server(2 * PAGE + 1, &mut paths)).unwrap();
    assert_eq!(neurons.len(), 2 * PAGE + 1);
    assert_eq!(neurons[2 * PAGE]["_key"], format!("n{}", 2 * PAGE));
    assert_eq!(
        paths,
        [0, PAGE, 2 * PAGE]
            .map(|offset| format!("/neurons?status=accepted&limit={PAGE}&offset={offset}"))
    );
}

#[test]
fn an_exact_multiple_of_the_page_stops_on_the_flag_not_an_empty_page() {
    let mut paths = Vec::new();
    let neurons = all_neurons("/neurons?status=accepted", server(PAGE, &mut paths)).unwrap();
    assert_eq!(neurons.len(), PAGE);
    assert_eq!(paths.len(), 1);
}

#[test]
fn an_empty_list_is_one_request() {
    let mut paths = Vec::new();
    assert!(
        all_neurons("/neurons?status=proposed", server(0, &mut paths))
            .unwrap()
            .is_empty()
    );
    assert_eq!(paths.len(), 1);
}

#[test]
fn a_failed_page_fails_the_listing() {
    let mut calls = 0;
    let error = all_neurons("/neurons?status=accepted", |_: &str| {
        calls += 1;
        if calls == 2 {
            Err("connection reset".to_string())
        } else {
            Ok(json!({"neurons": [{"_key": "a"}], "has_more": true}))
        }
    })
    .unwrap_err();
    assert_eq!(error, "connection reset");
}

#[test]
fn a_page_that_promises_more_but_sends_none_is_refused() {
    let error = all_neurons("/neurons?status=accepted", |_: &str| {
        Ok(json!({"neurons": [], "has_more": true}))
    })
    .unwrap_err();
    assert!(error.contains("no neurons"), "{error}");
}

#[test]
fn a_response_without_a_neuron_list_is_refused() {
    let error = all_neurons("/neurons?status=accepted", |_: &str| {
        Ok(json!({"error": "x"}))
    })
    .unwrap_err();
    assert!(error.contains("`neurons`"), "{error}");
}
