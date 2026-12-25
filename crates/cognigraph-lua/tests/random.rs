//! `math.random` starts from a different place in every run, unless the
//! script says from where.

mod support;

use serde_json::{Value, json};
use support::Host;

const DRAW: &str = "local out = {} for i = 1, 4 do out[i] = math.random(1000000000) end return out";

#[tokio::test(flavor = "multi_thread")]
async fn two_runs_draw_different_numbers() {
    let host = Host::empty();
    let mut seen: Vec<Value> = Vec::new();
    for _ in 0..8 {
        let drawn = host.answer(DRAW).await;
        assert!(!seen.contains(&drawn), "{drawn} came twice");
        seen.push(drawn);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_that_seeds_repeats_its_numbers() {
    let host = Host::empty();
    let seeded = |seed: &str| format!("math.randomseed({seed}) {DRAW}");
    let first = host.answer(&seeded("42")).await;
    assert_eq!(host.answer(&seeded("42")).await, first);
    assert_ne!(host.answer(&seeded("43")).await, first);
    // Within one run as well.
    let script =
        "local function draw() math.randomseed(7) return math.random() end return draw() == draw()";
    assert_eq!(host.answer(script).await, json!(true));
}
