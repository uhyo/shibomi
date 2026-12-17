//! Incremental DEFLATE cost model.
//!
//! The zlib estimate compresses the whole stretch of text around a binding for every candidate name. This model
//! instead keeps one LZ77 parse of the whole output (the "baseline", made the way zlib level 6 makes it: hash chains,
//! lazy matching), with a bit cost for every token from the token statistics of the whole file. For a candidate name it
//! parses again only from a point before each occurrence of the binding to the first point after it where the new parse
//! and the baseline are at the same position in the same state, and compares the cost of that stretch with the
//! baseline's. Matches into the renamed text from further away are only seen from the other bindings' side.

use crate::analyze::{piece, Analysis, Kind};
use crate::search::{emit, gzip_size, Opts, Result};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
const WSIZE: usize = 32768;
const MAX_DIST: usize = WSIZE - (MAX_MATCH + MIN_MATCH + 1);
const TOO_FAR: usize = 4096;
const GOOD: usize = 8;
const LAZY: usize = 16;
const NICE: usize = 128;
const CHAIN: usize = 128;
const HBITS: usize = 15;
const HSIZE: usize = 1 << HBITS;

#[inline]
fn h3(b: &[u8], p: usize) -> usize {
    (((b[p] as usize) << 10) ^ ((b[p + 1] as usize) << 5) ^ (b[p + 2] as usize)) & (HSIZE - 1)
}

/// Positions of every 3-byte string, grouped by hash, ascending within a group.
struct Index {
    start: Vec<u32>,
    pos: Vec<u32>,
}

impl Index {
    fn build(t: &[u8]) -> Index {
        let n = t.len().saturating_sub(2);
        let mut start = vec![0u32; HSIZE + 1];
        for p in 0..n {
            start[h3(t, p) + 1] += 1;
        }
        for h in 0..HSIZE {
            start[h + 1] += start[h];
        }
        let mut fill = start.clone();
        let mut pos = vec![0u32; n];
        for p in 0..n {
            let h = h3(t, p);
            pos[fill[h] as usize] = p as u32;
            fill[h] += 1;
        }
        Index { start, pos }
    }
    #[inline]
    fn group(&self, h: usize) -> &[u32] {
        &self.pos[self.start[h] as usize..self.start[h + 1] as usize]
    }
}

const LEN_BASE: [u16; 29] =
    [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];

fn len_code(l: usize) -> usize {
    let mut c = 28;
    while LEN_BASE[c] as usize > l {
        c -= 1;
    }
    c
}
#[inline]
fn dist_code(d: usize) -> usize {
    let x = (d - 1) as u32;
    if x < 4 {
        x as usize
    } else {
        let k = 31 - x.leading_zeros();
        (2 * k + ((x >> (k - 1)) & 1)) as usize
    }
}
#[inline]
fn dist_extra(c: usize) -> u32 {
    if c < 4 {
        0
    } else {
        (c as u32 / 2) - 1
    }
}

#[allow(non_snake_case)]
const _X: () = ();
#[derive(Clone, Copy, Debug)]
pub struct Tok {
    pub pos: u32,
    pub len: u16, // 1 = literal
    pub dist: u16,
}

/// Bits per token, from symbol frequencies of the whole file's baseline parse.
pub struct Costs {
    lit: [f32; 256],
    len: Vec<f32>, // by match length 0..=258
    dist: [f32; 30],
}

impl Costs {
    fn from_tokens(t: &[u8], toks: &[Tok]) -> Costs {
        let mut ll = [0.5f64; 286];
        let mut dd = [0.5f64; 30];
        for k in toks {
            if k.len == 1 {
                ll[t[k.pos as usize] as usize] += 1.0;
            } else {
                ll[257 + len_code(k.len as usize)] += 1.0;
                dd[dist_code(k.dist as usize)] += 1.0;
            }
        }
        ll[256] += 1.0;
        let bits = |f: f64, tot: f64| ((tot / f).log2()).clamp(1.0, 15.0) as f32;
        let lt: f64 = ll.iter().sum();
        let dt: f64 = dd.iter().sum();
        let mut lit = [0f32; 256];
        for i in 0..256 {
            lit[i] = bits(ll[i], lt);
        }
        let mut len = vec![0f32; MAX_MATCH + 1];
        for (l, v) in len.iter_mut().enumerate().skip(MIN_MATCH) {
            let c = len_code(l);
            *v = bits(ll[257 + c], lt) + LEN_EXTRA[c] as f32;
        }
        let mut dist = [0f32; 30];
        for c in 0..30 {
            dist[c] = bits(dd[c], dt) + dist_extra(c) as f32;
        }
        Costs { lit, len, dist }
    }
    #[inline]
    fn tok(&self, b: &[u8], pos: usize, len: usize, dist: usize) -> f64 {
        if len == 1 {
            self.lit[b[pos] as usize] as f64
        } else {
            (self.len[len] + self.dist[dist_code(dist)]) as f64
        }
    }
}

/// zlib's deflate_slow (level 6 parameters) over `b[start..end]`, starting in a fresh state (no pending match).
/// `chain(s, h, out)` fills `out` with earlier positions whose 3 bytes hash to h, nearest first.
/// `stop(pos)` is called at every fresh state (right after a match); returning true ends the parse there.
fn parse(
    b: &[u8],
    start: usize,
    end: usize,
    costs: &Costs,
    toks: &mut Vec<Tok>,
    chain: &mut dyn FnMut(usize, usize, &mut Vec<u32>),
    stop: &mut dyn FnMut(usize) -> bool,
) -> (f64, usize) {
    let n = end.min(b.len());
    let mut s = start;
    let (mut match_len, mut match_start) = (MIN_MATCH - 1, 0usize);
    let mut avail = false;
    let mut cost = 0f64;
    let mut cands: Vec<u32> = Vec::with_capacity(CHAIN);
    loop {
        if s >= n {
            if avail {
                cost += costs.tok(b, s - 1, 1, 0);
                toks.push(Tok { pos: (s - 1) as u32, len: 1, dist: 0 });
            }
            return (cost, n);
        }
        let (prev_len, prev_start) = (match_len, match_start);
        match_len = MIN_MATCH - 1;
        if s + MIN_MATCH <= n && prev_len < LAZY {
            cands.clear();
            chain(s, h3(b, s), &mut cands);
            let limit = if prev_len >= GOOD { CHAIN >> 2 } else { CHAIN };
            let mut best = prev_len;
            let maxl = MAX_MATCH.min(n - s);
            for &c in cands.iter().take(limit) {
                let c = c as usize;
                if s - c > MAX_DIST {
                    break;
                }
                if best < maxl && (b[c + best] != b[s + best] || b[c] != b[s]) {
                    continue;
                }
                let mut l = 0;
                while l < maxl && b[c + l] == b[s + l] {
                    l += 1;
                }
                if l > best {
                    best = l;
                    match_start = c;
                    if l >= NICE || l >= maxl {
                        break;
                    }
                }
            }
            match_len = best;
            if match_len == MIN_MATCH && match_len > prev_len && s - match_start > TOO_FAR {
                match_len = MIN_MATCH - 1;
            }
        }
        if prev_len >= MIN_MATCH && match_len <= prev_len {
            let p = s - 1;
            let d = p - prev_start;
            cost += costs.tok(b, p, prev_len, d);
            toks.push(Tok { pos: p as u32, len: prev_len as u16, dist: d as u16 });
            s = p + prev_len;
            avail = false;
            match_len = MIN_MATCH - 1;
            if stop(s) {
                return (cost, s);
            }
        } else if avail {
            cost += costs.tok(b, s - 1, 1, 0);
            toks.push(Tok { pos: (s - 1) as u32, len: 1, dist: 0 });
            s += 1;
        } else {
            avail = true;
            s += 1;
        }
    }
}

/// The current output text, its index and its baseline parse.
struct State {
    t: Vec<u8>,
    index: Index,
    /// 3-byte strings written since the index was built (same-length renames), by hash, in text order.
    overlay: HashMap<usize, Vec<u32>>,
    toks: Vec<Tok>,
    fresh: Vec<bool>,
    fresh_list: Vec<u32>,
    cum: Vec<f64>,
    costs: Costs,
    /// match tokens by source start: (source start, source end, token start, token end)
    readers: Vec<(u32, u32, u32, u32)>,
}

fn base_chain(index: &Index, s: usize, h: usize, out: &mut Vec<u32>) {
    let g = index.group(h);
    let k = g.partition_point(|&p| (p as usize) < s);
    for &p in g[..k].iter().rev() {
        if s - p as usize > MAX_DIST || out.len() >= CHAIN {
            break;
        }
        out.push(p);
    }
}

impl State {
    fn new(t: Vec<u8>, costs: Option<Costs>) -> State {
        let index = Index::build(&t);
        let mut toks = Vec::new();
        // The first parse uses flat costs only to have token statistics; costs come from its tokens.
        let flat = Costs { lit: [8.0; 256], len: vec![8.0; MAX_MATCH + 1], dist: [5.0; 30] };
        let c0 = costs.as_ref().unwrap_or(&flat);
        parse(&t, 0, t.len(), c0, &mut toks, &mut |s, h, o| base_chain(&index, s, h, o), &mut |_| false);
        let costs = costs.unwrap_or_else(|| Costs::from_tokens(&t, &toks));
        let mut st = State {
            t,
            index,
            overlay: HashMap::new(),
            toks,
            fresh: Vec::new(),
            fresh_list: Vec::new(),
            cum: Vec::new(),
            costs,
            readers: Vec::new(),
        };
        st.derive();
        st
    }
    /// fresh/cum/fresh_list from toks
    fn derive(&mut self) {
        let n = self.t.len();
        self.fresh = vec![false; n + 1];
        self.cum = vec![f64::NAN; n + 1];
        self.fresh[0] = true;
        self.fresh[n] = true;
        let mut acc = 0f64;
        for k in &self.toks {
            let kp = k.pos as usize;
            self.cum[kp] = acc;
            acc += self.costs.tok(&self.t, kp, k.len as usize, k.dist as usize);
            let e = (kp + k.len as usize).min(n);
            self.cum[e] = acc;
            if k.len > 1 {
                self.fresh[e] = true;
            }
        }
        let mut last = 0f64;
        for v in self.cum.iter_mut() {
            if v.is_nan() {
                *v = last;
            } else {
                last = *v;
            }
        }
        self.fresh_list = (0..=n).filter(|&p| self.fresh[p]).map(|p| p as u32).collect();
        self.readers = self
            .toks
            .iter()
            .filter(|k| k.len > 1)
            .map(|k| (k.pos - k.dist as u32, k.pos - k.dist as u32 + k.len as u32, k.pos, k.pos + k.len as u32))
            .collect();
        self.readers.sort_unstable();
    }
    fn fresh_floor(&self, p: usize) -> usize {
        let k = self.fresh_list.partition_point(|&x| (x as usize) <= p);
        self.fresh_list[k - 1] as usize
    }
}

/// One candidate's re-parse around every occurrence of one binding.
struct Window {
    s_t: usize,
    sync_t: usize,
    toks: Vec<Tok>, // positions in the candidate text
}

struct Trial {
    delta: f64,
    windows: Vec<Window>,
}

fn env(k: &str, d: usize) -> usize {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
}
static PARAMS: std::sync::OnceLock<(usize, usize, usize, usize)> = std::sync::OnceLock::new();
/// (MINW, MAXW, readers on, partners per occurrence)
fn params() -> (usize, usize, usize, usize) {
    *PARAMS.get_or_init(|| {
        (env("SHIBOMI_MINW", 8), env("SHIBOMI_MAXW", 4096), env("SHIBOMI_READERS", 1), env("SHIBOMI_PARTNERS", 8))
    })
}

/// `occ`: the binding's occurrences in the current text (start, end), sorted; `new_pieces`: the candidate's text there.
#[allow(non_snake_case)]
fn trial(st: &State, occ: &[(usize, usize)], new_pieces: &[Vec<u8>], keep: bool) -> Trial {
    let (MINW, MAXW, READERS, PARTNERS) = params();
    let t = &st.t;
    let n = t.len();
    let s0 = st.fresh_floor(occ[0].0);
    let lo = s0.saturating_sub(WSIZE);
    let inside = |x: usize, e: usize| {
        let k = occ.partition_point(|o| o.1 <= x);
        k < occ.len() && occ[k].0 < e
    };
    // Other places whose parse the rename can change: tokens that copy from text around an occurrence ("readers"),
    // and later text that equals an occurrence's surroundings with the new name ("partners").
    let mut hot: Vec<(usize, usize, Option<usize>)> = occ.iter().enumerate().map(|(k, o)| (o.0, o.1, Some(k))).collect();
    for (k, &(a, e)) in occ.iter().enumerate() {
        if READERS > 0 {
            let from = st.readers.partition_point(|r| (r.0 as usize) + MAX_MATCH + 2 < a);
            for r in &st.readers[from..] {
                if r.0 as usize > e {
                    break;
                }
                if (r.1 as usize) + 1 >= a && !inside(r.2 as usize, r.3 as usize) {
                    hot.push((r.2 as usize, r.3 as usize, None));
                }
            }
        }
        if PARTNERS > 0 && a >= 3 && e + 3 <= n {
            let mut x: Vec<u8> = Vec::with_capacity(16);
            x.extend_from_slice(&t[a - 3..a]);
            x.extend_from_slice(&new_pieces[k]);
            x.extend_from_slice(&t[e..e + 3]);
            let h = h3(&x, 0);
            let mut found = 0;
            let look = |list: &[u32], found: &mut usize, hot: &mut Vec<(usize, usize, Option<usize>)>| {
                let from = list.partition_point(|&q| (q as usize) <= e);
                for &q in &list[from..] {
                    let q = q as usize;
                    if q > e + MAX_DIST || *found >= PARTNERS {
                        break;
                    }
                    if q + x.len() <= n && t[q..q + x.len()] == x[..] && !inside(q, q + x.len()) {
                        hot.push((q, q + x.len(), None));
                        *found += 1;
                    }
                }
            };
            look(st.index.group(h), &mut found, &mut hot);
            if let Some(l) = st.overlay.get(&h) {
                look(l, &mut found, &mut hot);
            }
        }
    }
    hot.sort_by_key(|h| (h.0, h.1));
    let max_end = hot.iter().map(|h| h.1).max().unwrap();
    let hi = (max_end + MAXW + 2 * MAX_MATCH).min(n);
    // Candidate text over [lo, hi) and the position maps.
    let mut b: Vec<u8> = Vec::with_capacity(hi - lo + 64);
    let mut occ_b: Vec<(usize, usize)> = Vec::with_capacity(occ.len());
    let mut p = lo;
    for (k, &(a, e)) in occ.iter().enumerate() {
        if a >= hi {
            break;
        }
        b.extend_from_slice(&t[p..a]);
        let ab = b.len();
        b.extend_from_slice(&new_pieces[k]);
        occ_b.push((ab, b.len()));
        p = e;
    }
    if p < hi {
        b.extend_from_slice(&t[p..hi]);
    }
    let m_in = occ_b.len();
    // t -> b; None inside an occurrence
    let t2b = |x: usize| -> Option<usize> {
        let k = occ[..m_in].partition_point(|o| o.0 <= x);
        if k == 0 {
            return Some(x - lo);
        }
        let (a, e) = occ[k - 1];
        if x < e && x >= a {
            return None;
        }
        Some(occ_b[k - 1].1 + (x - e))
    };
    let b2t = |x: usize| -> Option<usize> {
        let k = occ_b.partition_point(|o| o.0 <= x);
        if k == 0 {
            return Some(x + lo);
        }
        let (a, e) = occ_b[k - 1];
        if x < e && x >= a {
            return None;
        }
        Some(occ[k - 1].1 + (x - e))
    };
    // 3-byte strings in b that touch a renamed occurrence
    let mut local: HashMap<usize, Vec<u32>> = HashMap::new();
    for &(a, e) in &occ_b {
        for q in a.saturating_sub(2)..e {
            if q + 2 < b.len() {
                local.entry(h3(&b, q)).or_default().push(q as u32);
            }
        }
    }
    let mut chain = |s: usize, h: usize, out: &mut Vec<u32>| {
        // earliest t position that maps below s
        let st_lim = match b2t(s) {
            Some(x) => x,
            None => {
                let k = occ_b.partition_point(|o| o.0 <= s);
                occ[k - 1].0
            }
        };
        let mut srcs: [Vec<u32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let collect = |list: &[u32], dst: &mut Vec<u32>| {
            let k = list.partition_point(|&q| (q as usize) < st_lim);
            for &q in list[..k].iter().rev() {
                let q = q as usize;
                if q < lo {
                    break;
                }
                if let Some(qb) = t2b(q) {
                    if s - qb > MAX_DIST {
                        break;
                    }
                    if qb + 2 < b.len() && b[qb] == b[s] && b[qb + 1] == b[s + 1] && b[qb + 2] == b[s + 2] {
                        dst.push(qb as u32);
                        if dst.len() >= CHAIN {
                            break;
                        }
                    }
                }
            }
        };
        collect(st.index.group(h), &mut srcs[0]);
        if let Some(l) = st.overlay.get(&h) {
            collect(l, &mut srcs[1]);
        }
        if let Some(l) = local.get(&h) {
            let k = l.partition_point(|&q| (q as usize) < s);
            for &q in l[..k].iter().rev() {
                if s - q as usize > MAX_DIST {
                    break;
                }
                srcs[2].push(q);
            }
        }
        // merge, nearest first, without duplicates
        let (mut i0, mut i1, mut i2) = (0, 0, 0);
        let mut last = u32::MAX;
        while out.len() < CHAIN {
            let v0 = srcs[0].get(i0).copied();
            let v1 = srcs[1].get(i1).copied();
            let v2 = srcs[2].get(i2).copied();
            let best = [v0, v1, v2].iter().flatten().copied().max();
            let Some(v) = best else { break };
            if v0 == Some(v) {
                i0 += 1;
            }
            if v1 == Some(v) {
                i1 += 1;
            }
            if v2 == Some(v) {
                i2 += 1;
            }
            if v != last {
                out.push(v);
                last = v;
            }
        }
    };
    // hot spots in b coordinates
    let hb: Vec<(usize, usize, usize)> = hot
        .iter()
        .map(|&(st_t, e_t, k)| match k {
            Some(k) => (st_t, occ_b[k].0, occ_b[k].1),
            None => {
                let sb = t2b(st_t).unwrap_or(0);
                let eb = t2b(e_t).unwrap_or_else(|| {
                    let k = occ.partition_point(|o| o.0 <= e_t);
                    occ_b[k - 1].1
                });
                (st_t, sb, eb)
            }
        })
        .collect();
    let mut delta = 0f64;
    let mut windows = Vec::new();
    let mut m = 0usize;
    let mut toks = Vec::new();
    let nh = hb.len();
    let wstart = |k: usize| st.fresh_floor(hb[k].0);
    while m < nh {
        let s_t = wstart(m);
        let Some(s_b) = t2b(s_t) else { break };
        toks.clear();
        let mut mm = m;
        let mut need = hb[m].2;
        let mut sync_t = usize::MAX;
        let mut stop = |pb: usize| -> bool {
            let Some(pt) = b2t(pb) else { return false };
            while mm + 1 < nh && wstart(mm + 1) <= pt {
                mm += 1;
                need = need.max(hb[mm].2);
            }
            if pb < need + MINW {
                return false;
            }
            if st.fresh[pt] || pb > need + MAXW {
                sync_t = pt;
                return true;
            }
            false
        };
        let (cost, endb) = parse(&b, s_b, b.len(), &st.costs, &mut toks, &mut chain, &mut stop);
        if sync_t == usize::MAX {
            sync_t = b2t(endb).unwrap_or(n).min(n);
        }
        delta += cost - (st.cum[sync_t] - st.cum[s_t]);
        if keep {
            windows.push(Window { s_t, sync_t, toks: toks.iter().map(|k| Tok { pos: k.pos + lo as u32, ..*k }).collect() });
        }
        m = mm + 1;
        while m < nh && wstart(m) < sync_t {
            m += 1;
        }
    }
    Trial { delta, windows }
}

fn occ_positions(a: &Analysis, names: &[String]) -> Vec<Vec<(usize, usize)>> {
    let mut all: Vec<(u32, u32, usize, Kind)> = Vec::new();
    for (i, b) in a.bindings.iter().enumerate() {
        for o in &b.ids {
            all.push((o.start, o.end, i, o.kind));
        }
    }
    all.sort_by_key(|x| x.0);
    let mut out = vec![Vec::new(); a.bindings.len()];
    let mut delta: isize = 0;
    let mut last = 0usize;
    let mut buf = Vec::new();
    for (s, e, i, k) in all {
        if (s as usize) < last {
            continue;
        }
        buf.clear();
        piece(&a.bindings[i], k, &names[i], &mut buf);
        let os = (s as isize + delta) as usize;
        out[i].push((os, os + buf.len()));
        delta += buf.len() as isize - (e - s) as isize;
        last = e as usize;
    }
    out
}

fn pieces_for(a: &Analysis, i: usize, name: &str) -> Vec<Vec<u8>> {
    let mut v: Vec<(u32, Kind)> = a.bindings[i].ids.iter().map(|o| (o.start, o.kind)).collect();
    v.sort_by_key(|x| x.0);
    v.iter()
        .map(|&(_, k)| {
            let mut buf = Vec::new();
            piece(&a.bindings[i], k, name, &mut buf);
            buf
        })
        .collect()
}

pub fn search_model(a: &Analysis, start: &[String], opts: &Opts) -> Result {
    let t0 = Instant::now();
    let nl = crate::analyze::name_list(&a.free, 4000);
    let mut names: Vec<String> = start.to_vec();
    let whole = |names: &[String]| gzip_size(&emit(a, names), opts.level);
    let initial = whole(&names);
    let (mut best, mut best_names) = (initial, names.clone());
    let (mut tries, mut passes) = (0usize, 0usize);
    let span: Vec<usize> = a
        .bindings
        .iter()
        .map(|b| {
            let lo = b.ids.iter().map(|o| o.start).min().unwrap() as usize;
            let hi = b.ids.iter().map(|o| o.end).max().unwrap() as usize;
            hi - lo
        })
        .collect();
    let mut order: Vec<usize> =
        (0..a.bindings.len()).filter(|&i| a.bindings[i].fixed.is_none() && span[i] < 200000).collect();
    order.sort_by(|&x, &y| a.bindings[y].refs.cmp(&a.bindings[x].refs).then(x.cmp(&y)));
    let mut pass_log = Vec::new();
    // Hybrid: the model ranks the candidates, real zlib (as in search.rs) checks the current name and the top `topk`.
    let topk = env("SHIBOMI_TOPK", 0);
    let r = crate::search::Renderer::new(a);
    let len = a.code.len();
    let mut zspan = vec![(0usize, 0usize); a.bindings.len()];
    for (i, b) in a.bindings.iter().enumerate() {
        zspan[i] = (b.ids.iter().map(|o| o.start).min().unwrap() as usize, b.ids.iter().map(|o| o.end).max().unwrap() as usize);
    }
    let ratio = len as f64 / (emit(a, &names).len().max(1)) as f64;
    let dict_back = ((opts.dict_size + 8000) as f64 * ratio).ceil() as usize;
    let ztail = (opts.tail as f64 * ratio).ceil() as usize;
    let mut zdict = Vec::new();
    let mut acc_ms = 0f64;
    while passes < opts.max_passes {
        passes += 1;
        let mut st = State::new(emit(a, &names), None);
        let mut opos = occ_positions(a, &names);
        let mut changed = 0;
        let mut since_rebuild = 0;
        for &i in &order {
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
            if cands.len() == 1 {
                continue;
            }
            tries += cands.len() - 1;
            let occ = &opos[i];
            let est = |c: &&str| trial(&st, occ, &pieces_for(a, i, c), false).delta;
            let ds: Vec<f64> =
                if opts.parallel { cands.par_iter().map(est).collect() } else { cands.iter().map(est).collect() };
            let mut bk = 0;
            if topk == 0 {
                for k in 1..ds.len() {
                    if ds[k] < ds[bk] - 1e-9 {
                        bk = k;
                    }
                }
            } else {
                let mut rank: Vec<usize> = (1..ds.len()).collect();
                rank.sort_by(|&x, &y| ds[x].partial_cmp(&ds[y]).unwrap().then(x.cmp(&y)));
                rank.truncate(topk);
                rank.retain(|&k| ds[k] < 2.0 * 8.0);
                if rank.is_empty() {
                    continue;
                }
                let (s0, s1) = zspan[i];
                zdict.clear();
                r.render(s0.saturating_sub(dict_back), s0, &names, None, &mut zdict);
                let d = if zdict.len() > opts.dict_size { &zdict[zdict.len() - opts.dict_size..] } else { &zdict[..] };
                let to = (s1 + ztail).min(len);
                let mut ks = vec![0usize];
                ks.extend(rank);
                let zest = |&k: &usize| {
                    let mut body = Vec::with_capacity(to - s0 + 1024);
                    r.render(s0, to, &names, Some((i, cands[k])), &mut body);
                    crate::search::deflate_size(d, &body, opts.level)
                };
                let zs: Vec<usize> = if opts.parallel { ks.par_iter().map(zest).collect() } else { ks.iter().map(zest).collect() };
                let mut bz = 0;
                for q in 1..zs.len() {
                    if zs[q] < zs[bz] {
                        bz = q;
                    }
                }
                bk = ks[bz];
            }
            if bk == 0 {
                continue;
            }
            changed += 1;
            let new = cands[bk].to_string();
            let newp = pieces_for(a, i, &new);
            let ta = Instant::now();
            let tr = trial(&st, occ, &newp, true);
            let same_len = occ.iter().zip(&newp).all(|(o, p)| o.1 - o.0 == p.len());
            names[i] = new;
            // splice the baseline: windows' tokens replace [s_t, sync_t)
            // token positions before the k-th occurrence shift by the length change of the occurrences before it
            let mut oi = 0usize;
            let mut d: isize = 0;
            let mut shift = |x: usize| -> usize {
                while oi < occ.len() && occ[oi].1 <= x {
                    d += newp[oi].len() as isize - (occ[oi].1 - occ[oi].0) as isize;
                    oi += 1;
                }
                (x as isize + d) as usize
            };
            let mut nt: Vec<Tok> = Vec::with_capacity(st.toks.len() + 64);
            let mut k = 0;
            for w in &tr.windows {
                while k < st.toks.len() && (st.toks[k].pos as usize) < w.s_t {
                    let tk = st.toks[k];
                    nt.push(Tok { pos: shift(tk.pos as usize) as u32, ..tk });
                    k += 1;
                }
                while k < st.toks.len() && (st.toks[k].pos as usize) < w.sync_t {
                    k += 1;
                }
                nt.extend_from_slice(&w.toks);
            }
            while k < st.toks.len() {
                let tk = st.toks[k];
                nt.push(Tok { pos: shift(tk.pos as usize) as u32, ..tk });
                k += 1;
            }
            if same_len {
                for (o, p) in occ.iter().zip(&newp) {
                    st.t[o.0..o.1].copy_from_slice(p);
                }
                for o in occ.iter() {
                    for q in o.0.saturating_sub(2)..o.1 {
                        if q + 2 < st.t.len() {
                            let h = h3(&st.t, q);
                            let l = st.overlay.entry(h).or_default();
                            let at = l.partition_point(|&x| (x as usize) < q);
                            l.insert(at, q as u32);
                        }
                    }
                }
                since_rebuild += 1;
                st.toks = nt;
                st.derive();
                if since_rebuild >= 256 {
                    st.index = Index::build(&st.t);
                    st.overlay.clear();
                    since_rebuild = 0;
                }
            } else {
                st.t = emit(a, &names);
                st.index = Index::build(&st.t);
                st.overlay.clear();
                since_rebuild = 0;
                st.toks = nt;
                st.derive();
                opos = occ_positions(a, &names);
            }
            acc_ms += ta.elapsed().as_secs_f64() * 1000.0;
        }
        let now = whole(&names);
        if now < best {
            best = now;
            best_names = names.clone();
        }
        if std::env::var("SHIBOMI_PROF").is_ok() {
            eprintln!("pass {passes}: accept {acc_ms:.0} ms of {} ms", t0.elapsed().as_millis());
        }
        pass_log.push((passes, now, changed, t0.elapsed().as_millis()));
        if changed == 0 {
            break;
        }
    }
    Result { names: best_names, initial, size: best, passes, tries, ms: t0.elapsed().as_millis(), pass_log }
}
