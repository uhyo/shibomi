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
    /// a match whose distance went out of range is priced as literals
    fn tok_any(&self, b: &[u8], pos: usize, len: usize, dist: isize) -> f64 {
        if len > 1 && (dist <= 0 || dist as usize > MAX_DIST) {
            (pos..pos + len).map(|q| self.lit[b[q] as usize] as f64).sum()
        } else {
            self.tok(b, pos, len, dist as usize)
        }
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
    /// cost of the tokens before toks[k]; length toks.len() + 1
    tcum: Vec<f64>,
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
            tcum: Vec::new(),
            costs,
            readers: Default::default(),
        };
        st.derive();
        st
    }
    /// token costs and readers from scratch
    fn derive(&mut self) {
        let mut acc = 0f64;
        self.tcum = Vec::with_capacity(self.toks.len() + 1);
        for k in &self.toks {
            self.tcum.push(acc);
            acc += self.costs.tok(&self.t, k.pos as usize, k.len as usize, k.dist as usize);
        }
        self.tcum.push(acc);
        self.readers = self.toks.iter().filter(|k| k.len > 1).map(reader).collect();
        self.readers.sort_unstable();
    }
    /// index of the last token starting at or before p
    fn tok_at(&self, p: usize) -> usize {
        self.toks.partition_point(|k| (k.pos as usize) <= p).saturating_sub(1)
    }
    /// cost of the baseline parse up to p (up to the start of the token containing p)
    fn cum(&self, p: usize) -> f64 {
        if p >= self.t.len() {
            return self.tcum[self.toks.len()];
        }
        self.tcum[self.tok_at(p)]
    }
    /// the baseline parse is in a fresh state at p (start, end, or right after a match)
    fn fresh(&self, p: usize) -> bool {
        if p == 0 || p >= self.t.len() {
            return true;
        }
        let k = self.tok_at(p);
        self.toks[k].pos as usize == p && k > 0 && self.toks[k - 1].len > 1
    }
    fn fresh_floor(&self, p: usize) -> usize {
        if p >= self.t.len() {
            return self.t.len();
        }
        let mut k = self.tok_at(p);
        while k > 0 {
            if self.toks[k - 1].len > 1 {
                return self.toks[k].pos as usize;
            }
            k -= 1;
        }
        0
    }
    /// Replace the baseline around one accepted rename. `occ`: old occurrences, `newp`: their new text,
    /// `windows`: the trial's re-parsed windows (old coordinates for s_t/sync_t, new for tokens).
    fn apply(&mut self, occ: &[(usize, usize)], newp: &[Vec<u8>], windows: &[Window]) -> bool {
        self.apply_impl(occ, newp, windows, false)
    }
    /// apply, re-pricing kept matches whose distance changed
    fn apply_exact(&mut self, occ: &[(usize, usize)], newp: &[Vec<u8>], windows: &[Window]) -> bool {
        self.apply_impl(occ, newp, windows, true)
    }
    fn apply_impl(&mut self, occ: &[(usize, usize)], newp: &[Vec<u8>], windows: &[Window], exact: bool) -> bool {
        let same_len = occ.iter().zip(newp).all(|(o, p)| o.1 - o.0 == p.len());
        // text
        if same_len {
            for (o, p) in occ.iter().zip(newp) {
                self.t[o.0..o.1].copy_from_slice(p);
            }
        } else {
            let mut nt = Vec::with_capacity(self.t.len() + 64);
            let mut last = 0;
            for (o, p) in occ.iter().zip(newp) {
                nt.extend_from_slice(&self.t[last..o.0]);
                nt.extend_from_slice(p);
                last = o.1;
            }
            nt.extend_from_slice(&self.t[last..]);
            self.t = nt;
        }
        let sh = Shift::new(occ, newp);
        // tokens and costs: everything before the first window stays; the rest is rebuilt
        let k0 = match windows.first() {
            Some(w) => self.toks.partition_point(|t| (t.pos as usize) < w.s_t),
            None => self.toks.len(),
        };
        let old: Vec<Tok> = self.toks.split_off(k0);
        let oldc: Vec<f64> = self.tcum.split_off(k0);
        let mut acc = oldc[0];
        let toks = &mut self.toks;
        let tc = &mut self.tcum;
        let costs = &self.costs;
        let nt_ref: &[u8] = &self.t;
        let mut k = 0;
        let mut cur = Shift::cursor();
        let mut kept = |k: usize, toks: &mut Vec<Tok>, tc: &mut Vec<f64>, acc: &mut f64| {
            let tk = old[k];
            if same_len {
                toks.push(tk);
            } else {
                // keep copies pointing at the same text: the distance changes when a rename lies between
                let pos = sh.next(&mut cur, tk.pos as usize) as u32;
                let dist = if tk.len > 1 {
                    let src = sh.map(tk.pos as usize - tk.dist as usize) as u32;
                    (pos - src).clamp(1, u16::MAX as u32) as u16
                } else {
                    tk.dist
                };
                toks.push(Tok { pos, dist, ..tk });
                if exact && tk.len > 1 && dist != tk.dist {
                    let src = sh.map(tk.pos as usize - tk.dist as usize) as i64;
                    let nd = pos as i64 - src;
                    tc.push(*acc);
                    *acc += costs.tok_any(nt_ref, pos as usize, tk.len as usize, nd as isize);
                    return;
                }
            }
            tc.push(*acc);
            *acc += oldc[k + 1] - oldc[k];
        };
        let mut new_readers = Vec::new();
        let mut gone_readers = Vec::new();
        for w in windows {
            while k < old.len() && (old[k].pos as usize) < w.s_t {
                kept(k, toks, tc, &mut acc);
                k += 1;
            }
            while k < old.len() && (old[k].pos as usize) < w.sync_t {
                if old[k].len > 1 {
                    gone_readers.push(reader(&old[k]));
                }
                k += 1;
            }
            for tk in &w.toks {
                toks.push(*tk);
                tc.push(acc);
                acc += self.costs.tok(&self.t, tk.pos as usize, tk.len as usize, tk.dist as usize);
                if tk.len > 1 {
                    new_readers.push(reader(tk));
                }
            }
        }
        while k < old.len() {
            kept(k, toks, tc, &mut acc);
            k += 1;
        }
        tc.push(acc);
        let rq = Instant::now();
        // readers: drop those of replaced tokens, move the rest, add the windows' matches
        new_readers.sort_unstable();
        gone_readers.sort_unstable();
        let old_r = std::mem::take(&mut self.readers);
        let mut rd: Vec<(u32, u32, u32, u32)> = Vec::with_capacity(old_r.len() + new_readers.len());
        // old readers minus the gone ones (both sorted), merged with the new ones
        let mut g = 0;
        let mut j = 0;
        let m = |x: u32| if same_len { x } else { sh.map(x as usize) as u32 };
        for r in &old_r {
            while g < gone_readers.len() && gone_readers[g] < *r {
                g += 1;
            }
            if g < gone_readers.len() && gone_readers[g] == *r {
                g += 1;
                continue;
            }
            let r2 = if same_len { *r } else { let (s, p) = (m(r.0), m(r.2)); (s, s + (r.1 - r.0), p, p + (r.3 - r.2)) };
            while same_len && j < new_readers.len() && new_readers[j] < r2 {
                rd.push(new_readers[j]);
                j += 1;
            }
            rd.push(r2);
        }
        rd.extend_from_slice(&new_readers[j..]);
        if !same_len {
            rd.sort(); // runs: near linear
        }
        self.readers = rd;
        RT.with(|c| c.set(c.get() + rq.elapsed().as_secs_f64() * 1e3));
        same_len
    }
}

thread_local!(pub static RT: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) });
fn reader(k: &Tok) -> (u32, u32, u32, u32) {
    let s = k.pos - k.dist as u32;
    (s, s + k.len as u32, k.pos, k.pos + k.len as u32)
}

/// Old text position to new text position after one rename.
struct Shift {
    ends: Vec<usize>,
    acc: Vec<isize>,
}
impl Shift {
    fn new(occ: &[(usize, usize)], newp: &[Vec<u8>]) -> Shift {
        let mut acc = vec![0isize];
        let mut d = 0isize;
        for (o, p) in occ.iter().zip(newp) {
            d += p.len() as isize - (o.1 - o.0) as isize;
            acc.push(d);
        }
        Shift { ends: occ.iter().map(|o| o.1).collect(), acc }
    }
    fn cursor() -> usize {
        0
    }
    /// map for non-decreasing x
    fn next(&self, k: &mut usize, x: usize) -> usize {
        while *k < self.ends.len() && self.ends[*k] <= x {
            *k += 1;
        }
        (x as isize + self.acc[*k]) as usize
    }
    fn map(&self, x: usize) -> usize {
        let k = self.ends.partition_point(|&e| e <= x);
        (x as isize + self.acc[k]) as usize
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
    /// re-parsed spans in old coordinates
    spans: Vec<(usize, usize)>,
}

/// A trial for edits that change lengths a lot (moving a function): besides the re-parsed windows, price the
/// distance change of every kept match that crosses an edit.
fn move_trial(st: &State, occ: &[(usize, usize)], pieces: &[Vec<u8>], keep: bool, extra: &[(usize, usize)]) -> Trial {
    let mut tr = trial_ex(st, occ, pieces, keep, extra);
    let sh = Shift::new(occ, pieces);
    let mut ranges: Vec<(usize, usize)> = occ.iter().map(|o| (o.0, (o.1 + MAX_DIST).min(st.t.len()))).collect();
    ranges.sort();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for r in ranges {
        match merged.last_mut() {
            Some(l) if r.0 <= l.1 => l.1 = l.1.max(r.1),
            _ => merged.push(r),
        }
    }
    let in_span = |x: usize| {
        let k = tr.spans.partition_point(|s| s.1 <= x);
        k < tr.spans.len() && tr.spans[k].0 <= x
    };
    let mut d = 0f64;
    for (lo, hi) in merged {
        let k0 = st.toks.partition_point(|k| (k.pos as usize) < lo);
        for k in &st.toks[k0..] {
            let pos = k.pos as usize;
            if pos >= hi {
                break;
            }
            if k.len < 2 || in_span(pos) {
                continue;
            }
            let src = pos - k.dist as usize;
            let nd = sh.map(pos) as isize - sh.map(src) as isize;
            if nd == k.dist as isize {
                continue;
            }
            let old = st.costs.tok_any(&st.t, pos, k.len as usize, k.dist as isize);
            let new = st.costs.tok_any(&st.t, pos, k.len as usize, nd);
            d += new - old;
        }
    }
    tr.delta += d;
    tr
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

thread_local!(static WIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
/// `occ`: the binding's occurrences in the current text (start, end), sorted; `new_pieces`: the candidate's text there.
fn trial(st: &State, occ: &[(usize, usize)], new_pieces: &[Vec<u8>], keep: bool) -> Trial {
    trial_ex(st, occ, new_pieces, keep, &[])
}
/// `extra`: more spans (old coordinates, outside every occurrence) to re-parse
#[allow(non_snake_case)]
fn trial_ex(st: &State, occ: &[(usize, usize)], new_pieces: &[Vec<u8>], keep: bool, extra: &[(usize, usize)]) -> Trial {
    let (mut MINW, mut MAXW, READERS, PARTNERS) = params();
    if WIDE.with(|w| w.get()) {
        MINW = 1 << 28;
        MAXW = 1 << 28;
    }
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
    for &(x, y) in extra {
        if !inside(x, y) {
            hot.push((x, y, None));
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
        if x == a && a < e {
            return Some(occ_b[k - 1].0);
        }
        if x < e {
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
        if x == a {
            return Some(occ[k - 1].0);
        }
        if x < e {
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
    let mut spans = Vec::new();
    let mut m = 0usize;
    let mut toks = Vec::new();
    let nh = hb.len();
    let wstart = |k: usize| st.fresh_floor(hb[k].0);
    while m < nh {
        let s_t = wstart(m);
        // a window starting where text is inserted starts before the insertion
        let ins = occ[..m_in].partition_point(|o| o.0 < s_t);
        let s_b = if ins < m_in && occ[ins].0 == s_t { occ_b[ins].0 } else {
            let Some(x) = t2b(s_t) else { break };
            x
        };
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
            if st.fresh(pt) || pb > need + MAXW {
                sync_t = pt;
                return true;
            }
            false
        };
        let (cost, endb) = parse(&b, s_b, b.len(), &st.costs, &mut toks, &mut chain, &mut stop);
        if sync_t == usize::MAX {
            sync_t = b2t(endb).unwrap_or(n).min(n);
        }
        delta += cost - (st.cum(sync_t) - st.cum(s_t));
        spans.push((s_t, sync_t));
        if keep {
            windows.push(Window { s_t, sync_t, toks: toks.iter().map(|k| Tok { pos: k.pos + lo as u32, ..*k }).collect() });
        }
        m = mm + 1;
        while m < nh && wstart(m) < sync_t {
            m += 1;
        }
    }
    Trial { delta, windows, spans }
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
    let mut prof = [0f64; 8];
    let check = std::env::var("SHIBOMI_CHECK").is_ok();
    while passes < opts.max_passes {
        passes += 1;
        let mut st = State::new(emit(a, &names), None);
        let mut opos = occ_positions(a, &names);
        if passes == 1 && env("SHIBOMI_DIAG", 0) > 0 {
            diag(a, &names, &st, &opos, &order, &nl, opts, env("SHIBOMI_DIAG", 0));
            std::process::exit(0);
        }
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
            prof[7] += ta.elapsed().as_secs_f64() * 1e3;
            names[i] = new;
            let q0 = Instant::now();
            let same_len = st.apply(occ, &newp, &tr.windows);
            prof[0] += q0.elapsed().as_secs_f64() * 1e3;
            let q1 = Instant::now();
            if same_len {
                for o in opos[i].iter() {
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
                if since_rebuild >= 256 {
                    st.index = Index::build(&st.t);
                    st.overlay.clear();
                    since_rebuild = 0;
                }
            } else {
                st.index = Index::build(&st.t);
                st.overlay.clear();
                since_rebuild = 0;
                let sh = Shift::new(&opos[i], &newp);
                let mine: Vec<(usize, usize)> =
                    opos[i].iter().zip(&newp).map(|(o, p)| { let s0 = sh.map(o.0); (s0, s0 + p.len()) }).collect();
                for (j, v) in opos.iter_mut().enumerate() {
                    if j != i {
                        for o in v.iter_mut() {
                            *o = (sh.map(o.0), sh.map(o.1));
                        }
                    }
                }
                opos[i] = mine;
                prof[4] += 1.0;
            }
            prof[1] += q1.elapsed().as_secs_f64() * 1e3;
            if check {
                assert!(st.t == emit(a, &names), "text drift");
                assert!(opos == occ_positions(a, &names), "occurrence drift");
                let mut r2: Vec<_> = st.toks.iter().filter(|k| k.len > 1).map(reader).collect();
                r2.sort_unstable();
                if r2 != st.readers {
                    let extra: Vec<_> = st.readers.iter().filter(|r| r2.binary_search(r).is_err()).take(5).collect();
                    let missing: Vec<_> = r2.iter().filter(|r| st.readers.binary_search(r).is_err()).take(5).collect();
                    panic!("readers drift {} vs {} extra {:?} missing {:?} same_len {}", st.readers.len(), r2.len(), extra, missing, same_len);
                }
            }
            acc_ms += ta.elapsed().as_secs_f64() * 1000.0;
        }
        let now = whole(&names);
        if now < best {
            best = now;
            best_names = names.clone();
        }
        if std::env::var("SHIBOMI_PROF").is_ok() {
            eprintln!("readers {:.0} ms, n_readers {} ntoks {}", RT.with(|c| c.get()), st.readers.len(), st.toks.len());
            eprintln!("pass {passes}: accept {acc_ms:.0} ms of {} ms; prof {:?}", t0.elapsed().as_millis(), prof);
        }
        pass_log.push((passes, now, changed, t0.elapsed().as_millis()));
        if changed == 0 {
            break;
        }
    }
    Result { names: best_names, initial, size: best, passes, tries, ms: t0.elapsed().as_millis(), pass_log }
}

/// Model estimates against real compression for the first `count` bindings of the first pass.
#[allow(clippy::too_many_arguments)]
fn diag(a: &Analysis, names: &[String], st: &State, opos: &[Vec<(usize, usize)>], order: &[usize], nl: &[String], opts: &Opts, count: usize) {
    let base = gzip_size(&emit(a, names), opts.level) as f64;
    let r = crate::search::Renderer::new(a);
    let len = a.code.len();
    let ratio = len as f64 / (emit(a, names).len().max(1)) as f64;
    let dict_back = ((opts.dict_size + 8000) as f64 * ratio).ceil() as usize;
    let ztail = (opts.tail as f64 * ratio).ceil() as usize;
    let mut out = String::from("bind\trefs\tcand\tmodel\twide\ttrue\tlocal\n");
    for &i in order.iter().take(count) {
        let cur = names[i].clone();
        let used: HashSet<&str> = a.conf[i].iter().map(|&j| names[j as usize].as_str()).collect();
        let mut cands: Vec<&str> = vec![cur.as_str()];
        for c in nl {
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
        let (s0, s1) = (
            a.bindings[i].ids.iter().map(|o| o.start).min().unwrap() as usize,
            a.bindings[i].ids.iter().map(|o| o.end).max().unwrap() as usize,
        );
        let mut dict = Vec::new();
        r.render(s0.saturating_sub(dict_back), s0, names, None, &mut dict);
        let d = if dict.len() > opts.dict_size { &dict[dict.len() - opts.dict_size..] } else { &dict[..] };
        let to = (s1 + ztail).min(len);
        let local = |c: &str| {
            let mut body = Vec::new();
            r.render(s0, to, names, Some((i, c)), &mut body);
            crate::search::deflate_size(d, &body, opts.level) as f64
        };
        let l0 = local(&cur);
        let rows: Vec<String> = cands[1..]
            .par_iter()
            .enumerate()
            .map(|(k, c)| {
                let np = pieces_for(a, i, c);
                let m = trial(st, &opos[i], &np, false).delta / 8.0;
                WIDE.with(|w| w.set(true));
                let w = trial(st, &opos[i], &np, false).delta / 8.0;
                WIDE.with(|w| w.set(false));
                let mut nn = names.to_vec();
                nn[i] = c.to_string();
                let tr = gzip_size(&emit(a, &nn), opts.level) as f64 - base;
                format!("{}\t{}\t{}\t{:.2}\t{:.2}\t{}\t{}\n", i, a.bindings[i].refs, k + 1, m, w, tr, local(c) - l0)
            })
            .collect();
        for r in rows {
            out += &r;
        }
    }
    std::fs::write(std::env::var("SHIBOMI_DIAG_OUT").unwrap_or("/tmp/diag.tsv".into()), out).unwrap();
}


/// Statement lists whose movable items (function declarations) may be put in any order.
/// `items[k]` = (start, end, movable): consecutive spans that cover the list; each item owns the separator after it.
pub struct ShapeList {
    pub items: Vec<(usize, usize, bool)>,
}

pub struct ShapeResult {
    pub choices: Vec<usize>,
    /// final order of every list, as indices into its items
    pub orders: Vec<Vec<usize>>,
    pub initial: usize,
    pub size: usize,
    pub passes: usize,
    pub tries: usize,
    pub moves: usize,
    pub changed: usize,
    pub ms: u128,
    pub pass_log: Vec<(usize, usize, usize, usize, u128)>,
}

const SIG: usize = 32;

fn signature(t: &[u8]) -> [u32; SIG] {
    let mut sig = [u32::MAX; SIG];
    if t.len() < 4 {
        return sig;
    }
    for p in 0..t.len() - 3 {
        let g = u32::from_le_bytes([t[p], t[p + 1], t[p + 2], t[p + 3]]);
        let mut x = g.wrapping_mul(0x9E37_79B1);
        for (k, s) in sig.iter_mut().enumerate() {
            x ^= x >> 15;
            x = x.wrapping_mul(0x2C1B_3C6D ^ (k as u32).wrapping_mul(0x297A_2D39));
            x ^= x >> 12;
            if x < *s {
                *s = x;
            }
        }
    }
    sig
}

pub struct ShapeOpts {
    pub max_passes: usize,
    pub level: u32,
    pub parallel: bool,
    /// most similar functions to try a function next to
    pub neighbors: usize,
    /// price a move by re-parsing the whole moved region (slow, for comparison)
    pub whole: bool,
}

/// Search site choices and function orders together. Each pass first tries to move every movable item next to its
/// most similar items (by MinHash of 4-grams), keeping a move when the cost model prices it lower, then picks
/// site alternatives as search_choices does. The whole file is compressed after every pass; the best pass wins.
pub fn search_shape(text: &[u8], sites: &[(usize, usize, Vec<Vec<u8>>)], lists: &[ShapeList], opts: &ShapeOpts) -> ShapeResult {
    let t0 = Instant::now();
    let orig: Vec<Vec<u8>> = sites.iter().map(|s| text[s.0..s.1].to_vec()).collect();
    let mut spos: Vec<usize> = sites.iter().map(|s| s.0).collect();
    let mut choices = vec![0usize; sites.len()];
    // items: (list, index in list, current start, length)
    let mut ipos: Vec<Vec<usize>> = lists.iter().map(|l| l.items.iter().map(|i| i.0).collect()).collect();
    let ilen: Vec<Vec<usize>> = lists.iter().map(|l| l.items.iter().map(|i| i.1 - i.0).collect()).collect();
    let sigs: Vec<Vec<[u32; SIG]>> = lists
        .iter()
        .map(|l| l.items.iter().map(|i| if i.2 { signature(&text[i.0..i.1]) } else { [u32::MAX; SIG] }).collect())
        .collect();
    // neighbours by similarity, fixed for the run
    let neigh: Vec<Vec<Vec<usize>>> = lists
        .iter()
        .enumerate()
        .map(|(li, l)| {
            let mov: Vec<usize> = (0..l.items.len()).filter(|&k| l.items[k].2).collect();
            (0..l.items.len())
                .map(|k| {
                    if !l.items[k].2 {
                        return Vec::new();
                    }
                    let mut sc: Vec<(usize, usize)> = mov
                        .iter()
                        .filter(|&&j| j != k)
                        .map(|&j| (sigs[li][k].iter().zip(&sigs[li][j]).filter(|(a, b)| a == b && **a != u32::MAX).count(), j))
                        .collect();
                    sc.sort_by(|x, y| y.0.cmp(&x.0).then(x.1.abs_diff(k).cmp(&y.1.abs_diff(k))));
                    sc.into_iter().take(opts.neighbors).filter(|x| x.0 > 0).map(|x| x.1).collect()
                })
                .collect()
        })
        .collect();
    let initial = gzip_size(text, opts.level);
    let mut best = initial;
    let snapshot = |ipos: &Vec<Vec<usize>>| -> Vec<Vec<usize>> {
        ipos.iter()
            .map(|v| {
                let mut o: Vec<usize> = (0..v.len()).collect();
                o.sort_by_key(|&k| v[k]);
                o
            })
            .collect()
    };
    let mut best_state = (choices.clone(), snapshot(&ipos));
    let mut st = State::new(text.to_vec(), None);
    let (mut tries, mut passes, mut moves_total, mut changed_total) = (0usize, 0usize, 0usize, 0usize);
    let mut pass_log = Vec::new();
    let piece = |i: usize, k: usize| -> &[u8] { if k == 0 { &orig[i] } else { &sites[i].2[k - 1] } };
    while passes < opts.max_passes {
        passes += 1;
        if passes > 1 {
            st = State::new(st.t.clone(), None);
        }
        // 1. moves
        let mut moves = 0;
        for li in 0..lists.len() {
            for f in 0..lists[li].items.len() {
                if neigh[li][f].is_empty() {
                    continue;
                }
                let (fs, fl) = (ipos[li][f], ilen[li][f]);
                let fe = fs + fl;
                let mut regions: Vec<(usize, usize, usize)> = Vec::new(); // (a, m, c): new = t[m..c] + t[a..m]
                let mut extras: Vec<(usize, usize)> = Vec::new(); // a neighbour that will follow f, to re-parse
                for &j in &neigh[li][f] {
                    let (js, je) = (ipos[li][j], ipos[li][j] + ilen[li][j]);
                    for (tp, ex) in [(js, (js, je.min(js + 8192))), (je, (je, (je + fl.min(4096)).min(st.t.len())))] {
                        let r = if tp > fe { (fs, fe, tp) } else if tp < fs { (tp, fs, fe) } else { continue };
                        if !regions.contains(&r) {
                            regions.push(r);
                            extras.push(ex);
                        }
                    }
                }
                if regions.is_empty() {
                    continue;
                }
                tries += regions.len();
                let rot = |&(a, m, c): &(usize, usize, usize)| -> Vec<u8> {
                    let mut v = Vec::with_capacity(c - a);
                    v.extend_from_slice(&st.t[m..c]);
                    v.extend_from_slice(&st.t[a..m]);
                    v
                };
                // a rotation moves the shorter part: delete it at its place and insert it at the other end
                let edit = |&(a, m, c): &(usize, usize, usize)| -> (Vec<(usize, usize)>, Vec<Vec<u8>>) {
                    if !opts.whole && m - a <= c - m {
                        (vec![(a, m), (c, c)], vec![Vec::new(), st.t[a..m].to_vec()])
                    } else if !opts.whole {
                        (vec![(a, a), (m, c)], vec![st.t[m..c].to_vec(), Vec::new()])
                    } else {
                        (vec![(a, c)], vec![rot(&(a, m, c))])
                    }
                };
                let movew = env("SHIBOMI_MOVEW", 1024);
                let ex_of = |q: usize| -> Vec<(usize, usize)> {
                    let mut v = Vec::new();
                    if extras[q].1 > extras[q].0 {
                        v.push(extras[q]);
                    }
                    if movew > 0 {
                        let (a, m, c) = regions[q];
                        let n = st.t.len();
                        // text right after each edit point, where match distances change the most
                        if m - a <= c - m {
                            v.push((m, (m + movew).min(n)));
                            v.push((c, (c + movew).min(n)));
                        } else {
                            v.push((a, (a + movew).min(m)));
                            v.push((c, (c + movew).min(n)));
                        }
                    }
                    v.retain(|x| x.1 > x.0);
                    v
                };
                let est = |q: usize| {
                    let r = &regions[q];
                    let (o, p) = edit(r);
                    if opts.whole { trial(&st, &o, &p, false).delta } else { move_trial(&st, &o, &p, false, &ex_of(q)).delta }
                };
                let ds: Vec<f64> = if opts.parallel { (0..regions.len()).into_par_iter().map(est).collect() } else { (0..regions.len()).map(est).collect() };
                let mut bk = usize::MAX;
                let mut bd = -1e-9;
                for (q, &d) in ds.iter().enumerate() {
                    if d < bd {
                        bd = d;
                        bk = q;
                    }
                }
                if bk == usize::MAX {
                    continue;
                }
                let (a, m, c) = regions[bk];
                let (o, newp) = edit(&regions[bk]);
                let tr = trial_ex(&st, &o, &newp, true, &ex_of(bk));
                st.apply_exact(&o, &newp, &tr.windows);
                st.index = Index::build(&st.t);
                st.overlay.clear();
                let map = |x: usize| if x >= a && x < m { x + (c - m) } else if x >= m && x < c { x - (m - a) } else { x };
                for v in ipos.iter_mut() {
                    for x in v.iter_mut() {
                        *x = map(*x);
                    }
                }
                for x in spos.iter_mut() {
                    *x = map(*x);
                }
                moves += 1;
            }
        }
        // 2. sites
        let mut changed = 0;
        let mut order: Vec<usize> = (0..sites.len()).collect();
        order.sort_by_key(|&i| spos[i]);
        let mut since_rebuild = 0;
        for i in order {
            let s0 = spos[i];
            let occ = [(s0, s0 + orig[i].len())];
            let cands: Vec<usize> = (0..=sites[i].2.len()).filter(|&k| k != choices[i]).collect();
            if cands.is_empty() {
                continue;
            }
            tries += cands.len();
            let est = |&k: &usize| trial(&st, &occ, &[piece(i, k).to_vec()], false).delta;
            let ds: Vec<f64> = if opts.parallel && cands.len() > 2 { cands.par_iter().map(est).collect() } else { cands.iter().map(est).collect() };
            let mut bk = usize::MAX;
            let mut bd = -1e-9;
            for (q, &d) in ds.iter().enumerate() {
                if d < bd {
                    bd = d;
                    bk = q;
                }
            }
            if bk == usize::MAX {
                continue;
            }
            let k = cands[bk];
            let newp = vec![piece(i, k).to_vec()];
            let tr = trial(&st, &occ, &newp, true);
            st.apply(&occ, &newp, &tr.windows);
            for q in occ[0].0.saturating_sub(2)..occ[0].1 {
                if q + 2 < st.t.len() {
                    let h = h3(&st.t, q);
                    let l = st.overlay.entry(h).or_default();
                    let at = l.partition_point(|&x| (x as usize) < q);
                    l.insert(at, q as u32);
                }
            }
            since_rebuild += 1;
            if since_rebuild >= 256 {
                st.index = Index::build(&st.t);
                st.overlay.clear();
                since_rebuild = 0;
            }
            choices[i] = k;
            changed += 1;
        }
        moves_total += moves;
        changed_total += changed;
        let now = gzip_size(&st.t, opts.level);
        if now < best {
            best = now;
            best_state = (choices.clone(), snapshot(&ipos));
        }
        pass_log.push((passes, now, moves, changed, t0.elapsed().as_millis()));
        if moves == 0 && changed == 0 {
            break;
        }
    }
    ShapeResult {
        choices: best_state.0,
        orders: best_state.1,
        initial,
        size: best,
        passes,
        tries,
        moves: moves_total,
        changed: changed_total,
        ms: t0.elapsed().as_millis(),
        pass_log,
    }
}
