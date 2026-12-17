//! shibomi-native <in.js> [-o out.js] [--source-type auto|module|script] [--passes N] [--candidates N]
//!   [--starts input,frequency] [--threads N] [--serial] [--estimator model|zlib] [--names names.json]
//! `--names` writes the chosen name of every binding, in analysis order, as a JSON array of strings (the JS side uses
//! it to write the file and its source map itself).
//! `--estimator model` (default) prices names with the incremental DEFLATE model in model.rs; `zlib` compresses
//! each candidate's surroundings with real zlib (the original method, same as the JS version).
//! Prints a JSON report on stderr. Verification is left to the JS side (src/verify.mjs).

mod analyze;
mod model;
mod search;

use rayon::prelude::*;
use std::time::Instant;

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut opt = |k: &str| -> Option<String> {
        let i = args.iter().position(|a| a == k)?;
        let v = args.get(i + 1).cloned();
        args.drain(i..(i + 2).min(args.len()));
        v
    };
    let out = opt("-o");
    let st = opt("--source-type").unwrap_or_else(|| "auto".into());
    let passes: usize = opt("--passes").map_or(12, |v| v.parse().unwrap());
    let candidates: usize = opt("--candidates").map_or(10, |v| v.parse().unwrap());
    let threads: usize = opt("--threads").map_or(0, |v| v.parse().unwrap());
    let starts = opt("--starts").unwrap_or_else(|| "input,frequency".into());
    let dump = opt("--dump");
    let names_out = opt("--names");
    let estimator = opt("--estimator").unwrap_or_else(|| "model".into());
    let serial = if let Some(i) = args.iter().position(|a| a == "--serial") {
        args.remove(i);
        true
    } else {
        false
    };
    if threads > 0 {
        rayon::ThreadPoolBuilder::new().num_threads(threads).build_global().unwrap();
    }
    let file = args.first().expect("input file");
    let code = std::fs::read_to_string(file).expect("read");

    let t0 = Instant::now();
    let a = analyze::analyze(code, &st).unwrap_or_else(|e| panic!("{e}"));
    let t_an = t0.elapsed().as_millis();
    if let Some(p) = dump {
        // one line per binding: name refs fixed starts... | conf...
        let mut t = String::new();
        for (i, b) in a.bindings.iter().enumerate() {
            let starts: Vec<String> = b.ids.iter().map(|o| format!("{}{}", o.start, match o.kind { analyze::Kind::Plain => "", analyze::Kind::Shorthand => "s", analyze::Kind::Export => "e", analyze::Kind::Import => "i" })).collect();
            let conf: Vec<String> = a.conf[i].iter().map(|j| j.to_string()).collect();
            t += &format!("{} {} {} {} | {}\n", b.name, b.refs, b.fixed.unwrap_or("-"), starts.join(","), conf.join(","));
        }
        std::fs::write(p, t).unwrap();
    }
    let mut fixed = std::collections::BTreeMap::<&str, usize>::new();
    for b in &a.bindings {
        if let Some(f) = b.fixed {
            *fixed.entry(f).or_default() += 1;
        }
    }
    let input_names: Vec<String> = a.bindings.iter().map(|b| b.name.clone()).collect();
    let input_size = search::gzip_size(a.code.as_bytes(), 6);
    let jobs: Vec<(String, Vec<String>)> = starts
        .split(',')
        .map(|s| {
            let n = match s {
                "input" => input_names.clone(),
                "frequency" => search::frequency_names(&a),
                _ => panic!("unknown start {s}"),
            };
            (s.to_string(), n)
        })
        .collect();
    let o = search::Opts { candidates, max_passes: passes, parallel: !serial, ..Default::default() };
    let run = |j: &(String, Vec<String>)| {
        if estimator == "model" { model::search_model(&a, &j.1, &o) } else { search::search(&a, &j.1, &o) }
    };
    let results: Vec<search::Result> =
        if serial { jobs.iter().map(run).collect() } else { jobs.par_iter().map(run).collect() };
    let mut best = (input_size, usize::MAX);
    for (k, r) in results.iter().enumerate() {
        if r.size < best.0 {
            best = (r.size, k);
        }
    }
    let starts_json: Vec<String> = jobs
        .iter()
        .zip(&results)
        .map(|(j, r)| {
            format!(
                "{{\"start\":\"{}\",\"size\":{},\"initial\":{},\"passes\":{},\"tries\":{},\"ms\":{},\"log\":{:?}}}",
                j.0, r.size, r.initial, r.passes, r.tries, r.ms, r.pass_log
            )
        })
        .collect();
    let code_out = if best.1 == usize::MAX { a.code.as_bytes().to_vec() } else { search::emit(&a, &results[best.1].names) };
    if let Some(p) = out {
        std::fs::write(p, &code_out).expect("write");
    }
    if let Some(p) = names_out {
        let chosen: &Vec<String> = if best.1 == usize::MAX { &input_names } else { &results[best.1].names };
        let items: Vec<String> = chosen.iter().map(|n| json_string(n)).collect();
        std::fs::write(p, format!("[{}]", items.join(","))).expect("write names");
    }
    eprintln!(
        "{{\"module\":{},\"bindings\":{},\"fixed\":{:?},\"analyzeMs\":{},\"input\":{},\"output\":{},\"bestStart\":\"{}\",\"totalMs\":{},\"starts\":[{}]}}",
        a.module,
        a.bindings.len(),
        fixed,
        t_an,
        input_size,
        best.0,
        if best.1 == usize::MAX { "none" } else { &jobs[best.1].0 },
        t0.elapsed().as_millis(),
        starts_json.join(",")
    );
}

/// A JSON string literal; everything outside printable ASCII is written as \u escapes.
fn json_string(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            ' '..='~' => o.push(c),
            _ => {
                let mut b = [0u16; 2];
                for u in c.encode_utf16(&mut b) {
                    o.push_str(&format!("\\u{:04x}", u));
                }
            }
        }
    }
    o.push('"');
    o
}
