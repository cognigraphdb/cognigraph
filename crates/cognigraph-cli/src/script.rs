//! `lua FILE`: run a script on the server, with parameters.

use std::io::Read;

use serde_json::{Map, Value, json};

use crate::client::Api;

#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    /// The script's file, or `-` for standard input.
    pub file: String,
    pub params: Params,
}

/// What the script reads as `params`.
#[derive(Debug, Clone, PartialEq)]
pub enum Params {
    /// `--param NAME=JSON`, any number of times.
    Named(Map<String, Value>),
    /// `--params JSON|@FILE`: all of it.
    Whole(String),
}

/// `lua [--param NAME=JSON]... [--params JSON|@FILE] FILE|-`
pub fn parse(tail: &[&str]) -> Result<Options, String> {
    let (mut file, mut whole, mut named) = (None, None, Map::new());
    let mut words = tail.iter();
    while let Some(word) = words.next() {
        match *word {
            "--param" => {
                let pair = words.next().ok_or("--param requires NAME=JSON")?;
                let (name, value) = named_value("--param", pair)?;
                if named.insert(name, value).is_some() {
                    return Err(format!("--param gives a name twice: `{pair}`"));
                }
            }
            "--params" => {
                let value = words.next().ok_or("--params requires JSON or @FILE")?;
                if whole.replace(value.to_string()).is_some() {
                    return Err("--params is given twice".into());
                }
            }
            word if file.is_none() => file = Some(word.to_string()),
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    if whole.is_some() && !named.is_empty() {
        return Err("give the parameters with --param or --params, not both".into());
    }
    Ok(Options {
        file: file.ok_or("a script file is required, or - for standard input")?,
        params: whole.map_or(Params::Named(named), Params::Whole),
    })
}

/// `NAME=JSON`. A value that is not JSON is taken as text, so that
/// `cat=research` needs no quotes inside the shell's own.
pub fn named_value(flag: &str, pair: &str) -> Result<(String, Value), String> {
    let (name, raw) = pair
        .split_once('=')
        .ok_or_else(|| format!("{flag} expects NAME=JSON, got `{pair}`"))?;
    let value = serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_string()));
    Ok((name.to_string(), value))
}

/// What the script returned.
pub fn run(api: &Api, options: Options) -> Result<Value, String> {
    let mut script = String::new();
    let (name, read) = if options.file == "-" {
        let read = std::io::stdin().read_to_string(&mut script);
        ("standard input", read)
    } else {
        let read = std::fs::File::open(&options.file)
            .and_then(|mut file| file.read_to_string(&mut script));
        (options.file.as_str(), read)
    };
    read.map_err(|error| format!("read {name}: {error}"))?;
    let params = match options.params {
        Params::Named(named) => Value::Object(named),
        Params::Whole(text) => whole(&text)?,
    };
    let body = json!({ "script": script, "params": params });
    match api.post("/lua/execute", &body)? {
        Value::Object(mut answer) if answer.contains_key("result") => {
            Ok(answer.remove("result").unwrap_or_default())
        }
        _ => Err("the server's answer has no `result`".into()),
    }
}

fn whole(text: &str) -> Result<Value, String> {
    let read;
    let json = match text.strip_prefix('@') {
        Some(path) => {
            read = std::fs::read_to_string(path).map_err(|e| format!("read {path}: {e}"))?;
            &read
        }
        None => text,
    };
    serde_json::from_str(json).map_err(|error| format!("--params is not JSON: {error}"))
}

#[cfg(test)]
#[path = "script_tests.rs"]
mod tests;
