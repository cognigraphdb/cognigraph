use serde_json::{Value, json};

use super::{Options, Params, parse};

fn named(value: Value) -> Params {
    Params::Named(value.as_object().unwrap().clone())
}

#[test]
fn parameters_come_by_name_or_as_a_whole() {
    let cases = [
        (&["f.lua"][..], named(json!({}))),
        (
            &["--param", "n=5", "f.lua", "--param", "cat=research"],
            named(json!({ "n": 5, "cat": "research" })),
        ),
        (
            &["--param", "a==b", "--param", "list=[1,null]", "f.lua"],
            named(json!({ "a": "=b", "list": [1, null] })),
        ),
        (
            &["--params", "@p.json", "f.lua"],
            Params::Whole("@p.json".into()),
        ),
    ];
    for (words, params) in cases {
        let file = "f.lua".to_string();
        assert_eq!(parse(words), Ok(Options { file, params }), "{words:?}");
    }
}

#[test]
fn what_is_unclear_is_refused() {
    let cases = [
        (&[][..], "a script file is required"),
        (&["--param", "n=1"], "a script file is required"),
        (&["f.lua", "g.lua"], "unexpected argument `g.lua`"),
        (&["f.lua", "--param"], "--param requires"),
        (&["f.lua", "--param", "n"], "--param expects NAME=JSON"),
        (&["f.lua", "--param", "n=1", "--param", "n=2"], "twice"),
        (&["f.lua", "--params"], "--params requires"),
        (&["f.lua", "--params", "1", "--params", "2"], "twice"),
        (&["f.lua", "--params", "{}", "--param", "n=1"], "not both"),
    ];
    for (words, message) in cases {
        let refused = parse(words).unwrap_err();
        assert!(refused.contains(message), "{words:?}: {refused}");
    }
}
