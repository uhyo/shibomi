//! Compression-guided name search. Same algorithm as src/search.mjs; the candidates of one binding are estimated in
//! parallel, and the choice among them is the same as a serial run (first strictly smaller wins), so the output does
//! not depend on the number of threads.

use crate::analyze::{name_list, piece, Analysis, Kind};
use flate2::{Compress, Compression, FlushCompress, Status};
use rayon::prelude::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::time::Instant;

pub struct Opts {
    pub level: u32,
    pub candidates: usize,
    pub tail: usize,
    pub max_passes: usize,
    pub dict_size: usize,
    pub parallel: bool,
    pub target: crate::model::Target,
    /// sizes the result must not exceed, one per mode of the target (the input's)
    pub limit: Option<Vec<usize>>,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            level: 6,
            candidates: 10,
            tail: 2048,
            max_passes: 12,
            dict_size: 32768,
            parallel: true,
            target: crate::model::Target::Gzip,
            limit: None,
        }
    }
}

pub struct Result {
    pub names: Vec<String>,
    pub initial: usize,
    pub size: usize,
    /// real size per mode of the target (size is their sum)
    pub sizes: Vec<usize>,
    pub passes: usize,
    pub tries: usize,
    pub ms: u128,
    pub pass_log: Vec<(usize, usize, usize, u128)>,
}

thread_local! {
    static Z: RefCell<Option<(u32, Compress, Vec<u8>)>> = const { RefCell::new(None) };
}

/// Size of raw DEFLATE of `body` with `dict` as preset dictionary (zlib, 15-bit window, memLevel 8, like Node).
pub fn deflate_size(dict: &[u8], body: &[u8], level: u32) -> usize {
    Z.with(|z| {
        let mut z = z.borrow_mut();
        if z.as_ref().map_or(true, |(l, _, _)| *l != level) {
            *z = Some((level, Compress::new(Compression::new(level), false), Vec::new()));
        }
        let (_, c, out) = z.as_mut().unwrap();
        c.reset();
        if !dict.is_empty() {
            c.set_dictionary(dict).expect("set_dictionary");
        }
        let cap = body.len() + body.len() / 8 + 1024;
        if out.len() < cap {
            out.resize(cap, 0);
        }
        let mut input = body;
        let mut total = 0usize;
        loop {
            let (bi, bo) = (c.total_in(), c.total_out());
            let st = c.compress(input, &mut out[..], FlushCompress::Finish).expect("deflate");
            let used_in = (c.total_in() - bi) as usize;
            total += (c.total_out() - bo) as usize;
            input = &input[used_in..];
            if st == Status::StreamEnd {
                break;
            }
        }
        total
    })
}

pub fn gzip_size(text: &[u8], level: u32) -> usize {
    deflate_size(&[], text, level) + 18
}

pub fn emit(a: &Analysis, names: &[String]) -> Vec<u8> {
    let mut edits: Vec<(u32, u32, usize, Kind)> = Vec::new();
    for (i, b) in a.bindings.iter().enumerate() {
        for o in &b.ids {
            edits.push((o.start, o.end, i, o.kind));
        }
    }
    edits.sort_by_key(|e| e.0);
    let code = a.code.as_bytes();
    let mut out = Vec::with_capacity(code.len());
    let mut last = 0usize;
    for (s, e, i, k) in edits {
        let s = s as usize;
        if s < last {
            continue;
        }
        out.extend_from_slice(&code[last..s]);
        piece(&a.bindings[i], k, &names[i], &mut out);
        last = e as usize;
    }
    out.extend_from_slice(&code[last..]);
    out
}

/// Names that rank bindings by references and give each the first free short name. Fixed bindings keep theirs.
pub fn frequency_names(a: &Analysis) -> Vec<String> {
    let nl = name_list(&a.free, 250000);
    let mut names: Vec<Option<String>> = a.bindings.iter().map(|b| b.fixed.map(|_| b.name.clone())).collect();
    let mut order: Vec<usize> = (0..a.bindings.len()).filter(|&i| a.bindings[i].fixed.is_none()).collect();
    order.sort_by(|&x, &y| a.bindings[y].refs.cmp(&a.bindings[x].refs).then(x.cmp(&y)));
    for i in order {
        let mut used: HashSet<&str> = HashSet::new();
        for &j in &a.conf[i] {
            if let Some(n) = &names[j as usize] {
                used.insert(n.as_str());
            }
            if a.bindings[j as usize].fixed.is_some() {
                used.insert(a.bindings[j as usize].name.as_str());
            }
        }
        let pick = nl.iter().find(|x| !used.contains(x.as_str())).cloned().unwrap_or_else(|| a.bindings[i].name.clone());
        names[i] = Some(pick);
    }
    names.into_iter().map(|n| n.unwrap()).collect()
}

/// A start for testing how much the result depends on where the search begins: `base` with about a quarter of the
/// free bindings renamed to another free name no longer than theirs, chosen by a pseudo-random generator seeded
/// with `seed`.
pub fn perturbed_names(a: &Analysis, base: &[String], seed: u64) -> Vec<String> {
    let nl = name_list(&a.free, 4000);
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(0x2545_F491_4F6C_DD1D);
    let mut rnd = || {
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = x;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let mut names = base.to_vec();
    for i in 0..a.bindings.len() {
        if a.bindings[i].fixed.is_some() || rnd() % 4 != 0 {
            continue;
        }
        let max = nl.partition_point(|n| n.len() <= names[i].len());
        for _ in 0..20 {
            let c = &nl[(rnd() % max.max(1) as u64) as usize];
            if c.len() <= names[i].len() && a.conf[i].iter().all(|&j| names[j as usize] != *c) {
                names[i] = c.clone();
                break;
            }
        }
    }
    names
}

pub(crate) struct Renderer<'a> {
    a: &'a Analysis,
    occ: Vec<(u32, u32, u32, Kind)>,
}

impl<'a> Renderer<'a> {
    pub(crate) fn new(a: &'a Analysis) -> Self {
        let mut occ = Vec::new();
        for (i, b) in a.bindings.iter().enumerate() {
            for o in &b.ids {
                occ.push((o.start, o.end, i as u32, o.kind));
            }
        }
        occ.sort_by_key(|o| o.0);
        Renderer { a, occ }
    }
    fn lower(&self, x: usize) -> usize {
        self.occ.partition_point(|o| (o.0 as usize) < x)
    }
    /// Output text for input range [from, to), with binding `ov.0` named `ov.1` instead of names[ov.0].
    pub(crate) fn render(&self, mut from: usize, to: usize, names: &[String], ov: Option<(usize, &str)>, out: &mut Vec<u8>) {
        let code = self.a.code.as_bytes();
        let mut k = self.lower(from);
        if k > 0 && self.occ[k - 1].1 as usize > from {
            k -= 1;
            from = self.occ[k].0 as usize;
        }
        let mut p = from;
        while k < self.occ.len() && (self.occ[k].0 as usize) < to {
            let o = self.occ[k];
            out.extend_from_slice(&code[p..o.0 as usize]);
            let i = o.2 as usize;
            let nn = match ov {
                Some((j, n)) if j == i => n,
                _ => names[i].as_str(),
            };
            piece(&self.a.bindings[i], o.3, nn, out);
            p = o.1 as usize;
            k += 1;
        }
        if to > p {
            out.extend_from_slice(&code[p..to]);
        }
    }
}

pub fn search(a: &Analysis, start: &[String], opts: &Opts) -> Result {
    let t0 = Instant::now();
    let nl = name_list(&a.free, 4000);
    let mut names: Vec<String> = start.to_vec();
    let r = Renderer::new(a);
    let len = a.code.len();
    let span: Vec<(usize, usize)> = a
        .bindings
        .iter()
        .map(|b| {
            let lo = b.ids.iter().map(|o| o.start).min().unwrap() as usize;
            let hi = b.ids.iter().map(|o| o.end).max().unwrap() as usize;
            (lo, hi)
        })
        .collect();
    let ratio = len as f64 / (emit(a, &names).len().max(1)) as f64;
    let whole = |names: &[String]| gzip_size(&emit(a, names), opts.level);
    let initial = whole(&names);
    let (mut best, mut best_names) = (initial, names.clone());
    let (mut tries, mut passes) = (0usize, 0usize);
    let mut order: Vec<usize> =
        (0..a.bindings.len()).filter(|&i| a.bindings[i].fixed.is_none() && span[i].1 - span[i].0 < 200000).collect();
    order.sort_by(|&x, &y| a.bindings[y].refs.cmp(&a.bindings[x].refs).then(x.cmp(&y)));
    let dict_back = ((opts.dict_size + 8000) as f64 * ratio).ceil() as usize;
    let tail = (opts.tail as f64 * ratio).ceil() as usize;
    let mut pass_log = Vec::new();
    let mut dict = Vec::new();
    while passes < opts.max_passes {
        passes += 1;
        let mut changed = 0;
        for &i in &order {
            let (s0, s1) = span[i];
            dict.clear();
            r.render(s0.saturating_sub(dict_back), s0, &names, None, &mut dict);
            let d = if dict.len() > opts.dict_size { &dict[dict.len() - opts.dict_size..] } else { &dict[..] };
            let to = (s1 + tail).min(len);
            let cur = names[i].clone();
            let mut used: HashSet<&str> = HashSet::with_capacity(a.conf[i].len());
            for &j in &a.conf[i] {
                used.insert(names[j as usize].as_str());
            }
            let mut cands: Vec<&str> = vec![cur.as_str()];
            for c in &nl {
                if c.len() > cur.len() {
                    break;
                }
                if used.contains(c.as_str()) || *c == cur {
                    continue;
                }
                if cands.len() > opts.candidates {
                    break;
                }
                cands.push(c.as_str());
            }
            tries += cands.len() - 1;
            let est = |c: &&str| {
                let mut body = Vec::with_capacity(to - s0 + 1024);
                r.render(s0, to, &names, Some((i, c)), &mut body);
                deflate_size(d, &body, opts.level)
            };
            let sizes: Vec<usize> =
                if opts.parallel { cands.par_iter().map(est).collect() } else { cands.iter().map(est).collect() };
            let mut bk = 0;
            for k in 1..sizes.len() {
                if sizes[k] < sizes[bk] {
                    bk = k;
                }
            }
            if bk != 0 {
                let n = cands[bk].to_string();
                names[i] = n;
                changed += 1;
            }
        }
        let now = whole(&names);
        if now < best {
            best = now;
            best_names = names.clone();
        }
        pass_log.push((passes, now, changed, t0.elapsed().as_millis()));
        if changed == 0 {
            break;
        }
    }
    Result { names: best_names, initial, size: best, sizes: vec![best], passes, tries, ms: t0.elapsed().as_millis(), pass_log }
}
