//! shibomi-native <in.js> [-o out.js] [--source-type auto|module|script] [--passes N] [--candidates N]
//!   [--starts input,frequency] [--threads N] [--serial] [--estimator model|zlib] [--target gzip|brotli|both] [--names names.json]
//! `--names` writes the chosen name of every binding, in analysis order, as a JSON array of strings (the JS side uses
//! it to write the file and its source map itself).
//! `--estimator model` (default) prices names with the incremental DEFLATE model in model.rs; `zlib` compresses
//! each candidate's surroundings with real zlib (the original method, same as the JS version).
//! Prints a JSON report on stderr. Verification is left to the JS side (src/verify.mjs).
//!
//! shibomi-native <in.js> --choices shape.json --choices-out choices.json [--passes N]
//! picks shape choices instead of names: shape.json is `{"sites":[[start,end,[alt,...]],...],
//! "lists":[[[start,end,movable],...],...]}` (UTF-8 byte offsets, from src/shape.mjs); the output is
//! `{"choices":[k,...],"orders":[[item,...],...]}` (k = 0 keeps a site as it is, k > 0 is alternative k - 1).

mod analyze;
mod model;
mod search;

use rayon::prelude::*;
use std::time::Instant;

// musl's allocator is slow when many threads allocate (see Cargo.toml).
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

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
    let passes_opt: Option<usize> = opt("--passes").map(|v| v.parse().unwrap());
    let candidates: usize = opt("--candidates").map_or(10, |v| v.parse().unwrap());
    let threads: usize = opt("--threads").map_or(0, |v| v.parse().unwrap());
    let starts = opt("--starts").unwrap_or_else(|| "input,frequency".into());
    let dump = opt("--dump");
    let names_out = opt("--names");
    let estimator = opt("--estimator").unwrap_or_else(|| "model".into());
    // 6 passes with the model estimator (its name swaps make up for fewer passes), 12 with zlib, which has none.
    let passes = passes_opt.unwrap_or(if estimator == "model" { 6 } else { 12 });
    let choices = opt("--choices");
    let choices_out = opt("--choices-out");
    let target = model::Target::parse(&opt("--target").unwrap_or_else(|| "gzip".into()));
    if target != model::Target::Gzip && estimator != "model" {
        panic!("--estimator zlib only optimizes for gzip");
    }
    let serial = if let Some(i) = args.iter().position(|a| a == "--serial") {
        args.remove(i);
        true
    } else {
        false
    };
    if threads > 0 {
        rayon::ThreadPoolBuilder::new().num_threads(threads).build_global().unwrap();
    }
    if args.first().map(|a| a == "--sizes").unwrap_or(false) {
        // testing aid: gzip (level 6) and Brotli (q11) sizes of files, as the model's whole-file checks see them
        for f in &args[1..] {
            let t = std::fs::read(f).expect("read");
            println!("{} {} {}", f, search::gzip_size(&t, 6), model::brotli_size(&t));
        }
        return;
    }
    let file = args.first().expect("input file");
    let code = std::fs::read_to_string(file).expect("read");
    if let Some(p) = choices {
        run_choices(&code, &p, choices_out.as_deref(), passes, target);
        return;
    }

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
    let input_sizes = target.sizes(a.code.as_bytes());
    let input_size: usize = input_sizes.iter().sum();
    let jobs: Vec<(String, Vec<String>)> = starts
        .split(',')
        .map(|s| {
            let n = match s {
                "input" => input_names.clone(),
                "frequency" => search::frequency_names(&a),
                _ if s.starts_with("seed:") => search::perturbed_names(&a, &input_names, s[5..].parse().expect("seed number")),
                _ => panic!("unknown start {s}"),
            };
            (s.to_string(), n)
        })
        .collect();
    let o = search::Opts { candidates, max_passes: passes, parallel: !serial, target, limit: Some(input_sizes.clone()), ..Default::default() };
    let run = |j: &(String, Vec<String>)| {
        if estimator == "model" { model::search_model(&a, &j.1, &o) } else { search::search(&a, &j.1, &o) }
    };
    let results: Vec<search::Result> =
        if serial { jobs.iter().map(run).collect() } else { jobs.par_iter().map(run).collect() };
    let mut best = (input_size, usize::MAX);
    let mut best_sizes = input_sizes.clone();
    for (k, r) in results.iter().enumerate() {
        if r.sizes.len() == input_sizes.len() && target.better(&r.sizes, Some(&best_sizes), Some(&input_sizes)) {
            best = (r.size, k);
            best_sizes = r.sizes.clone();
        }
    }
    let starts_json: Vec<String> = jobs
        .iter()
        .zip(&results)
        .map(|(j, r)| {
            format!(
                "{{\"start\":\"{}\",\"size\":{},\"sizes\":{:?},\"initial\":{},\"passes\":{},\"tries\":{},\"ms\":{},\"log\":{:?}}}",
                j.0, r.size, r.sizes, r.initial, r.passes, r.tries, r.ms, r.pass_log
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
        "{{\"module\":{},\"bindings\":{},\"fixed\":{:?},\"analyzeMs\":{},\"input\":{},\"output\":{},\"inputSizes\":{:?},\"outputSizes\":{:?},\"bestStart\":\"{}\",\"totalMs\":{},\"starts\":[{}]}}",
        a.module,
        a.bindings.len(),
        fixed,
        t_an,
        input_size,
        best.0,
        input_sizes,
        best_sizes,
        if best.1 == usize::MAX { "none" } else { &jobs[best.1].0 },
        t0.elapsed().as_millis(),
        starts_json.join(",")
    );
}

/// `--choices shape.json`: `{"sites": [[start, end, ["alternative", ...]], ...], "lists": [[[start, end, movable], ...], ...]}`
/// (byte offsets; every alternative as long as the text it replaces; a list's items are consecutive). Writes
/// `{"choices": [...], "orders": [[...], ...]}`: the chosen alternative of every site (0: unchanged) and the final
/// order of every list's items.
fn run_choices(code: &str, path: &str, out: Option<&str>, passes: usize, target: model::Target) {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).expect("read sites")).expect("sites JSON");
    let text = code.as_bytes();
    let mut sites = Vec::new();
    let mut last = 0usize;
    for s in v["sites"].as_array().expect("sites") {
        let a = s.as_array().expect("site");
        let (st, en) = (a[0].as_u64().unwrap() as usize, a[1].as_u64().unwrap() as usize);
        assert!(st >= last && en <= text.len() && st < en, "sites must be sorted, inside the text and not overlap");
        last = en;
        let alts: Vec<Vec<u8>> = a[2].as_array().unwrap().iter().map(|x| x.as_str().unwrap().as_bytes().to_vec()).collect();
        assert!(alts.iter().all(|x| x.len() == en - st), "alternatives must keep the length");
        sites.push((st, en, alts));
    }
    let mut lists = Vec::new();
    if let Some(ls) = v["lists"].as_array() {
        for l in ls {
            let items: Vec<(usize, usize, bool)> = l
                .as_array()
                .unwrap()
                .iter()
                .map(|i| (i[0].as_u64().unwrap() as usize, i[1].as_u64().unwrap() as usize, i[2].as_bool().unwrap()))
                .collect();
            assert!(items.windows(2).all(|w| w[0].1 == w[1].0), "list items must be consecutive");
            lists.push(model::ShapeList { items });
        }
    }
    let neighbors = std::env::var("SHIBOMI_NEIGHBORS").ok().and_then(|x| x.parse().ok()).unwrap_or(8);
    let r = model::search_shape(text, &sites, &lists, &model::ShapeOpts { max_passes: passes, level: 6, parallel: true, neighbors, whole: std::env::var("SHIBOMI_WHOLE_MOVES").is_ok(), target });
    if let Some(p) = out {
        std::fs::write(p, serde_json::json!({ "choices": r.choices, "orders": r.orders }).to_string()).expect("write choices");
    }
    eprintln!(
        "{{\"sites\":{},\"lists\":{},\"input\":{},\"output\":{},\"outputSizes\":{:?},\"passes\":{},\"tries\":{},\"moves\":{},\"changed\":{},\"ms\":{},\"log\":{:?}}}",
        sites.len(), lists.len(), r.initial, r.size, r.sizes, r.passes, r.tries, r.moves, r.changed, r.ms,
        r.pass_log.iter().map(|l| vec![l.0 as u128, l.1 as u128, l.2 as u128, l.3 as u128, l.4]).collect::<Vec<_>>()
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
