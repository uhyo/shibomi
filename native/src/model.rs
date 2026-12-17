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
/// Brotli's window at quality 11 with the default lgwin 22 (also Node's default).
const BR_MAX_DIST: usize = (1 << 22) - 16;

/// Which compressor the model imitates.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// zlib level 6: 32 KiB window, hash chains, lazy matching, Huffman-coded literals, lengths and distances.
    Deflate,
    /// Brotli quality 11, roughly: a window of the whole file, cheap repeats of the last distance, literals priced
    /// by the two bytes before them, insert and copy lengths in one command.
    Brotli,
}

pub static TRIAL_NS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub static PARSED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub static WINDOWS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub static OVERRUN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static BR_PARAMS: std::sync::OnceLock<(usize, f64, usize, usize, usize, f64)> = std::sync::OnceLock::new();
/// (chain length, lazy margin in bits) for Brotli mode
/// Brotli parse knobs: chain length, lazy margin (bits), match length that ends the chain walk, pending match length
/// that skips the next search, hash-group entries a trial looks at per position, and (for target both) the most bits a
/// change may cost in one compressor (default: no limit; the sum decides, and the whole-file check keeps either size
/// from growing).
fn br_params() -> (usize, f64, usize, usize, usize, f64) {
    *BR_PARAMS.get_or_init(|| {
        let chain = env("SHIBOMI_BR_CHAIN", 128);
        (
            chain,
            env("SHIBOMI_BR_LAZY", 0) as f64,
            env("SHIBOMI_BR_NICE", MAX_MATCH),
            env("SHIBOMI_BR_SKIP", NICE),
            env("SHIBOMI_BR_WALK", chain),
            env("SHIBOMI_BOTH_TOL", usize::MAX) as f64,
        )
    })
}

impl Mode {
    #[inline]
    fn max_dist(self) -> usize {
        match self {
            Mode::Deflate => MAX_DIST,
            Mode::Brotli => BR_MAX_DIST,
        }
    }
    #[inline]
    fn chain(self) -> usize {
        match self {
            Mode::Deflate => CHAIN,
            Mode::Brotli => br_params().0,
        }
    }
    /// real compressed size of a whole file
    pub fn size(self, t: &[u8]) -> usize {
        match self {
            Mode::Deflate => gzip_size(t, 6),
            Mode::Brotli => brotli_size(t),
        }
    }
}

/// What the search makes smaller.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Gzip,
    Brotli,
    /// both: a change must not make either noticeably worse, and the sum of the two decides
    Both,
}

impl Target {
    pub fn parse(s: &str) -> Target {
        match s {
            "gzip" => Target::Gzip,
            "brotli" => Target::Brotli,
            "both" => Target::Both,
            _ => panic!("--target must be gzip, brotli or both"),
        }
    }
    pub fn modes(self) -> Vec<Mode> {
        match self {
            Target::Gzip => vec![Mode::Deflate],
            Target::Brotli => vec![Mode::Brotli],
            Target::Both => vec![Mode::Deflate, Mode::Brotli],
        }
    }
    /// real sizes of a whole file, one per mode
    pub fn sizes(self, t: &[u8]) -> Vec<usize> {
        let m = self.modes();
        if m.len() == 1 {
            vec![m[0].size(t)]
        } else {
            // Plain threads, not rayon: this also runs on a pass's size thread (see search_model), and a rayon job
            // sent from there waits for a free pool thread. When the pool has no more threads than there are starts,
            // every pool thread is a start waiting for its size thread, and the search never ends.
            std::thread::scope(|s| {
                let hs: Vec<_> = m.iter().map(|m| s.spawn(move || m.size(t))).collect();
                hs.into_iter().map(|h| h.join().expect("size thread")).collect()
            })
        }
    }
    /// One score from the models' estimates (bits); None when a change is not allowed.
    fn score(self, ds: &[f64]) -> Option<f64> {
        if ds.len() == 1 {
            return Some(ds[0]);
        }
        let tol = br_params().5;
        if ds.iter().any(|&d| d > tol) {
            None
        } else {
            Some(ds.iter().sum())
        }
    }
    /// whether real sizes `now` beat `best`, none of them above `limit` (the input's sizes)
    pub fn better(self, now: &[usize], best: Option<&[usize]>, limit: Option<&[usize]>) -> bool {
        if let Some(l) = limit {
            if now.iter().zip(l).any(|(a, b)| a > b) {
                return false;
            }
        }
        match best {
            None => true,
            Some(b) => now.iter().sum::<usize>() < b.iter().sum::<usize>(),
        }
    }
}

/// Brotli quality 11, window 22 (Node's defaults).
pub fn brotli_size(t: &[u8]) -> usize {
    let params = brotli::enc::BrotliEncoderParams { quality: 11, lgwin: 22, size_hint: t.len(), ..Default::default() };
    let mut out = Vec::with_capacity(t.len() / 3 + 64);
    let mut input = t;
    brotli::BrotliCompress(&mut input, &mut out, &params).expect("brotli");
    out.len()
}

/// Read access to a text. A trial's candidate text is the current text up to the first renamed occurrence, followed
/// by a short copy with the candidate's pieces (`Virt`), so a far match (Brotli) needs no copy of the whole file.
pub(crate) trait Text {
    fn at(&self, i: usize) -> u8;
    fn tlen(&self) -> usize;
    /// length of the common prefix of the texts at c and s, at most `max`
    fn common(&self, c: usize, s: usize, max: usize) -> usize;
}

impl Text for [u8] {
    #[inline]
    fn at(&self, i: usize) -> u8 {
        self[i]
    }
    #[inline]
    fn tlen(&self) -> usize {
        self.len()
    }
    #[inline]
    fn common(&self, c: usize, s: usize, max: usize) -> usize {
        let mut l = 0;
        while l < max && self[c + l] == self[s + l] {
            l += 1;
        }
        l
    }
}

pub(crate) struct Virt<'a> {
    t: &'a [u8],
    lo: usize,
    tail: Vec<u8>,
}

impl Text for Virt<'_> {
    #[inline]
    fn at(&self, i: usize) -> u8 {
        if i < self.lo {
            self.t[i]
        } else {
            self.tail[i - self.lo]
        }
    }
    #[inline]
    fn tlen(&self) -> usize {
        self.lo + self.tail.len()
    }
    #[inline]
    fn common(&self, c: usize, s: usize, max: usize) -> usize {
        if c >= self.lo {
            return self.tail[..].common(c - self.lo, s - self.lo, max);
        }
        let mut l = 0;
        while l < max && self.at(c + l) == self.at(s + l) {
            l += 1;
        }
        l
    }
}

#[inline]
fn h3<T: Text + ?Sized>(b: &T, p: usize) -> usize {
    (((b.at(p) as usize) << 10) ^ ((b.at(p + 1) as usize) << 5) ^ (b.at(p + 2) as usize)) & (HSIZE - 1)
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

// Brotli's insert and copy length codes (RFC 7932, 5).
const BR_INS_BASE: [u32; 24] =
    [0, 1, 2, 3, 4, 5, 6, 8, 10, 14, 18, 26, 34, 50, 66, 98, 130, 194, 322, 578, 1090, 2114, 6210, 22594];
const BR_INS_EXTRA: [u8; 24] = [0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10, 12, 14, 24];
const BR_COPY_BASE: [u32; 24] =
    [2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 14, 18, 22, 30, 38, 54, 70, 102, 134, 198, 326, 582, 1094, 2118];
const BR_COPY_EXTRA: [u8; 24] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10, 24];
#[inline]
fn br_code(base: &[u32; 24], v: usize) -> usize {
    base.partition_point(|&b| b as usize <= v) - 1
}
/// Brotli distance bucket (no postfix bits, no direct codes) and its extra bits
#[inline]
fn br_dist(d: usize) -> (usize, u32) {
    let x = (d + 3) as u32;
    let nb = 31 - x.leading_zeros() - 1; // >= 1
    let hi = (x >> nb) & 1;
    ((2 * (nb - 1) + hi) as usize, nb)
}

/// Literal context in Brotli mode: a class of the previous byte and a coarser class of the one before.
#[inline]
fn cls1(c: u8) -> usize {
    match c {
        b' ' | b'\n' | b'\t' | b'\r' => 0,
        b'a' | b'e' | b'i' | b'o' | b'u' => 1,
        b'a'..=b'z' | b'_' | b'$' => 2,
        b'A'..=b'Z' => 3,
        b'0'..=b'9' => 4,
        b'.' => 5,
        b',' => 6,
        b'(' | b'[' => 7,
        b')' | b']' => 8,
        b'{' => 9,
        b'}' => 10,
        b'=' => 11,
        b'"' | b'\'' | b'`' => 12,
        b';' => 13,
        b':' | b'?' | b'!' => 14,
        _ => 15,
    }
}
#[inline]
fn cls2(c: u8) -> usize {
    match c {
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'$' => 0,
        b'(' | b'[' | b'{' | b',' | b'=' | b':' | b';' => 1,
        b')' | b']' | b'}' => 2,
        _ => 3,
    }
}
#[inline]
fn lctx<T: Text + ?Sized>(b: &T, pos: usize) -> usize {
    let p1 = if pos > 0 { b.at(pos - 1) } else { 0 };
    let p2 = if pos > 1 { b.at(pos - 2) } else { 0 };
    cls1(p1) * 4 + cls2(p2)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tok {
    pub pos: u32,
    pub len: u16, // 1 = literal
    pub dist: u32,
}

/// Bits per token, from symbol frequencies of the whole file's baseline parse.
pub struct Costs {
    mode: Mode,
    lit: [f32; 256],
    len: Vec<f32>, // by match length 0..=258
    dist: [f32; 30],
    // Brotli mode
    blit: Vec<f32>, // 64 contexts x 256
    bins: [f32; 24],
    bcopy: Vec<f32>, // by match length, code bits + extra bits
    bdist: [f32; 64], // [0]: last distance again; [1 + bucket]: code bits + extra bits
    /// average literal cost, used to weigh matches against literals while parsing
    avg_lit: f64,
}

/// Running state of a parse that prices tokens: last match distance, literals since the last match.
#[derive(Clone, Copy, Default)]
pub(crate) struct Run {
    last: usize,
    lits: usize,
}

impl Costs {
    fn flat(mode: Mode) -> Costs {
        Costs {
            mode,
            lit: [8.0; 256],
            len: vec![8.0; MAX_MATCH + 1],
            dist: [5.0; 30],
            blit: vec![8.0; 64 * 256],
            bins: [3.0; 24],
            bcopy: vec![6.0; MAX_MATCH + 1],
            bdist: [8.0; 64],
            avg_lit: 8.0,
        }
    }
    fn from_tokens(mode: Mode, t: &[u8], toks: &[Tok]) -> Costs {
        let bits = |f: f64, tot: f64| ((tot / f).log2()).clamp(1.0, 15.0) as f32;
        if mode == Mode::Brotli {
            let mut ctx = vec![0f64; 64 * 256];
            let mut o0 = [0f64; 256];
            let mut ins = [0.5f64; 24];
            let mut copy = [0.5f64; 24];
            let mut dd = [0.5f64; 64];
            let mut run = Run::default();
            for k in toks {
                if k.len == 1 {
                    let c = t[k.pos as usize] as usize;
                    ctx[lctx(t, k.pos as usize) * 256 + c] += 1.0;
                    o0[c] += 1.0;
                    run.lits += 1;
                } else {
                    ins[br_code(&BR_INS_BASE, run.lits)] += 1.0;
                    copy[br_code(&BR_COPY_BASE, k.len as usize)] += 1.0;
                    if k.dist as usize == run.last {
                        dd[0] += 1.0;
                    } else {
                        dd[1 + br_dist(k.dist as usize).0] += 1.0;
                    }
                    run = Run { last: k.dist as usize, lits: 0 };
                }
            }
            let tot0: f64 = o0.iter().sum::<f64>() + 256.0 * 0.5;
            let mut blit = vec![0f32; 64 * 256];
            let mut avg = 0f64;
            for x in 0..64 {
                let row = &ctx[x * 256..(x + 1) * 256];
                let tot: f64 = row.iter().sum();
                for c in 0..256 {
                    // smoothed towards the order-0 frequency
                    let p0 = (o0[c] + 0.5) / tot0;
                    let p = (row[c] + 2.0 * p0) / (tot + 2.0);
                    blit[x * 256 + c] = ((1.0 / p).log2()).clamp(1.0, 15.0) as f32;
                    avg += row[c] * blit[x * 256 + c] as f64;
                }
            }
            let nlit: f64 = o0.iter().sum();
            let it: f64 = ins.iter().sum();
            let ct: f64 = copy.iter().sum();
            let dt: f64 = dd.iter().sum();
            let mut bins = [0f32; 24];
            for c in 0..24 {
                bins[c] = bits(ins[c], it) + BR_INS_EXTRA[c] as f32;
            }
            let mut bcopy = vec![0f32; MAX_MATCH + 1];
            for (l, v) in bcopy.iter_mut().enumerate().skip(2) {
                let c = br_code(&BR_COPY_BASE, l);
                *v = bits(copy[c], ct) + BR_COPY_EXTRA[c] as f32;
            }
            let mut bdist = [0f32; 64];
            bdist[0] = bits(dd[0], dt);
            for b in 0..63 {
                bdist[1 + b] = bits(dd[1 + b], dt) + (b / 2 + 1) as f32;
            }
            let mut c = Costs::flat(mode);
            c.blit = blit;
            c.bins = bins;
            c.bcopy = bcopy;
            c.bdist = bdist;
            c.avg_lit = if nlit > 0.0 { avg / nlit } else { 8.0 };
            return c;
        }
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
        let mut c = Costs::flat(mode);
        c.lit = lit;
        c.len = len;
        c.dist = dist;
        c
    }
    #[inline]
    fn lcost<T: Text + ?Sized>(&self, b: &T, pos: usize) -> f64 {
        match self.mode {
            Mode::Deflate => self.lit[b.at(pos) as usize] as f64,
            Mode::Brotli => self.blit[lctx(b, pos) * 256 + b.at(pos) as usize] as f64,
        }
    }
    /// a match of `len` at `dist`; `run`: state before it (Brotli: repeat distance, insert length)
    #[inline]
    fn mcost(&self, len: usize, dist: usize, run: Run) -> f64 {
        match self.mode {
            Mode::Deflate => (self.len[len] + self.dist[dist_code(dist)]) as f64,
            Mode::Brotli => {
                let d = if dist == run.last { self.bdist[0] } else { self.bdist[1 + br_dist(dist).0] };
                (self.bins[br_code(&BR_INS_BASE, run.lits)] + self.bcopy[len] + d) as f64
            }
        }
    }
    /// Brotli: cost of a match minus what its bytes would cost as literals, for choosing among matches
    #[inline]
    fn gain(&self, len: usize, dist: usize, run: Run) -> f64 {
        len as f64 * self.avg_lit - self.mcost(len, dist, Run { lits: 0, ..run })
    }
    /// price one token of a parse in order, and advance the running state
    #[inline]
    fn price<T: Text + ?Sized>(&self, b: &T, k: &Tok, run: &mut Run) -> f64 {
        if k.len == 1 {
            run.lits += 1;
            self.lcost(b, k.pos as usize)
        } else {
            let c = self.mcost(k.len as usize, k.dist as usize, *run);
            *run = Run { last: k.dist as usize, lits: 0 };
            c
        }
    }
    /// a match whose distance went out of range is priced as literals
    fn tok_any(&self, b: &[u8], pos: usize, len: usize, dist: isize) -> f64 {
        if len > 1 && (dist <= 0 || dist as usize > self.mode.max_dist()) {
            (pos..pos + len).map(|q| self.lcost(b, q)).sum()
        } else if len == 1 {
            self.lcost(b, pos)
        } else {
            self.mcost(len, dist as usize, Run { last: 0, lits: 0 })
        }
    }
}

/// Parse `b[start..end]` from a fresh state (no pending match), as the costs' mode does it.
/// `chain(s, h, out)` fills `out` with earlier positions whose 3 bytes hash to h, nearest first.
/// `stop(pos, last)` is called at every fresh state (right after a match, `last` its distance); returning true ends
/// the parse there. `run`: state at `start` (only its `last` matters: a fresh state has no pending literals).
#[allow(clippy::too_many_arguments)]
fn parse<T: Text + ?Sized>(
    b: &T,
    start: usize,
    end: usize,
    costs: &Costs,
    toks: &mut Vec<Tok>,
    chain: &mut dyn FnMut(usize, usize, &mut Vec<u32>),
    stop: &mut dyn FnMut(usize, usize) -> bool,
    run: Run,
) -> (f64, usize) {
    match costs.mode {
        Mode::Deflate => parse_deflate(b, start, end, costs, toks, chain, stop),
        Mode::Brotli => parse_brotli(b, start, end, costs, toks, chain, stop, run),
    }
}

/// zlib's deflate_slow (level 6 parameters).
fn parse_deflate<T: Text + ?Sized>(
    b: &T,
    start: usize,
    end: usize,
    costs: &Costs,
    toks: &mut Vec<Tok>,
    chain: &mut dyn FnMut(usize, usize, &mut Vec<u32>),
    stop: &mut dyn FnMut(usize, usize) -> bool,
) -> (f64, usize) {
    let n = end.min(b.tlen());
    let mut s = start;
    let (mut match_len, mut match_start) = (MIN_MATCH - 1, 0usize);
    let mut avail = false;
    let mut cost = 0f64;
    let mut cands: Vec<u32> = Vec::with_capacity(CHAIN);
    loop {
        if s >= n {
            if avail {
                cost += costs.lcost(b, s - 1);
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
                if best < maxl && (b.at(c + best) != b.at(s + best) || b.at(c) != b.at(s)) {
                    continue;
                }
                let l = b.common(c, s, maxl);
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
            cost += costs.mcost(prev_len, d, Run::default());
            toks.push(Tok { pos: p as u32, len: prev_len as u16, dist: d as u32 });
            s = p + prev_len;
            avail = false;
            match_len = MIN_MATCH - 1;
            if stop(s, d) {
                return (cost, s);
            }
        } else if avail {
            cost += costs.lcost(b, s - 1);
            toks.push(Tok { pos: (s - 1) as u32, len: 1, dist: 0 });
            s += 1;
        } else {
            avail = true;
            s += 1;
        }
    }
}

/// A Brotli-like parse: the same one-step lazy matching, but matches are chosen by bits saved (a far match must be
/// longer to win), the last distance is tried first and may give a match of 2 bytes, and the window is the whole
/// text before.
#[allow(clippy::too_many_arguments)]
fn parse_brotli<T: Text + ?Sized>(
    b: &T,
    start: usize,
    end: usize,
    costs: &Costs,
    toks: &mut Vec<Tok>,
    chain: &mut dyn FnMut(usize, usize, &mut Vec<u32>),
    stop: &mut dyn FnMut(usize, usize) -> bool,
    run0: Run,
) -> (f64, usize) {
    let n = end.min(b.tlen());
    let (chain_len, lazy, nice, skip, _, _) = br_params();
    let mut s = start;
    let mut run = Run { last: run0.last, lits: 0 };
    // pending match found at s - 1: (len, dist, gain)
    let mut pend: Option<(usize, usize, f64)> = None;
    let mut avail = false;
    let mut cost = 0f64;
    let mut cands: Vec<u32> = Vec::with_capacity(chain_len);
    loop {
        if s >= n {
            if avail {
                cost += costs.price(b, &Tok { pos: (s - 1) as u32, len: 1, dist: 0 }, &mut run);
                toks.push(Tok { pos: (s - 1) as u32, len: 1, dist: 0 });
            }
            return (cost, n);
        }
        let mut cur: Option<(usize, usize, f64)> = None;
        if pend.map_or(true, |p| p.0 < skip) {
            let maxl = MAX_MATCH.min(n - s);
            let (mut bl, mut bg) = (1usize, 0f64);
            let mut bd = 0usize;
            if run.last > 0 && run.last <= s && maxl >= 2 {
                let l = b.common(s - run.last, s, maxl);
                if l >= 2 {
                    let g = costs.gain(l, run.last, run);
                    if g > bg {
                        (bl, bg, bd) = (l, g, run.last);
                    }
                }
            }
            if s + MIN_MATCH <= n && bl < maxl {
                cands.clear();
                chain(s, h3(b, s), &mut cands);
                for &c in cands.iter() {
                    let c = c as usize;
                    let d = s - c;
                    if bl >= 2 && bl < maxl && b.at(c + bl) != b.at(s + bl) {
                        continue;
                    }
                    let l = b.common(c, s, maxl);
                    let need = if bl >= 2 { bl + 1 } else { MIN_MATCH };
                    if l >= need {
                        let g = costs.gain(l, d, run);
                        if g > bg {
                            (bl, bg, bd) = (l, g, d);
                        }
                    }
                    if l >= maxl || l >= nice {
                        break;
                    }
                }
            }
            if bg > 0.0 {
                cur = Some((bl, bd, bg));
            }
        }
        match pend {
            Some(p) if cur.map_or(true, |c| p.2 + lazy >= c.2) => {
                let pos = s - 1;
                let tk = Tok { pos: pos as u32, len: p.0 as u16, dist: p.1 as u32 };
                cost += costs.price(b, &tk, &mut run);
                toks.push(tk);
                s = pos + p.0;
                avail = false;
                pend = None;
                if stop(s, p.1) {
                    return (cost, s);
                }
            }
            _ if avail => {
                let tk = Tok { pos: (s - 1) as u32, len: 1, dist: 0 };
                cost += costs.price(b, &tk, &mut run);
                toks.push(tk);
                pend = cur;
                s += 1;
            }
            _ => {
                avail = true;
                pend = cur;
                s += 1;
            }
        }
    }
}

/// The current output text, its index and its baseline parse.
struct State {
    mode: Mode,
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

fn base_chain(index: &Index, mode: Mode, s: usize, h: usize, out: &mut Vec<u32>) {
    let g = index.group(h);
    let k = g.partition_point(|&p| (p as usize) < s);
    let (md, ch) = (mode.max_dist(), mode.chain());
    for &p in g[..k].iter().rev() {
        if s - p as usize > md || out.len() >= ch {
            break;
        }
        out.push(p);
    }
}

impl State {
    fn new(mode: Mode, t: Vec<u8>, costs: Option<Costs>) -> State {
        let index = Index::build(&t);
        let mut toks = Vec::new();
        // The first parse uses flat costs only to have token statistics; costs come from its tokens.
        // In Brotli mode the costs also steer the parse, so it is parsed again with them (SHIBOMI_BR_ITER times).
        let flat = Costs::flat(mode);
        let c0 = costs.as_ref().unwrap_or(&flat);
        let full = |c: &Costs, toks: &mut Vec<Tok>| {
            toks.clear();
            parse(&t[..], 0, t.len(), c, toks, &mut |s, h, o| base_chain(&index, mode, s, h, o), &mut |_, _| false, Run::default());
        };
        full(c0, &mut toks);
        let costs = match costs {
            Some(c) => c,
            None => {
                let mut c = Costs::from_tokens(mode, &t, &toks);
                if mode == Mode::Brotli {
                    for it in 0..env("SHIBOMI_BR_ITER", 1) {
                        full(&c, &mut toks);
                        if it + 1 < env("SHIBOMI_BR_ITER", 1) {
                            c = Costs::from_tokens(mode, &t, &toks);
                        }
                    }
                }
                c
            }
        };
        let mut st = State {
            mode,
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
        let mut run = Run::default();
        self.tcum = Vec::with_capacity(self.toks.len() + 1);
        for k in &self.toks {
            self.tcum.push(acc);
            acc += self.costs.price(&self.t[..], k, &mut run);
        }
        self.tcum.push(acc);
        self.readers = self.toks.iter().filter(|k| k.len > 1).map(reader).collect();
        self.readers.sort_unstable();
    }
    /// Distance of the last match before p, at a fresh state p (Brotli's repeat distance there).
    fn last_at(&self, p: usize) -> usize {
        if self.mode == Mode::Deflate || p == 0 {
            return 0;
        }
        let k = if p >= self.t.len() { self.toks.len() } else { self.toks.partition_point(|k| (k.pos as usize) < p) };
        for tk in self.toks[..k].iter().rev().take(4096) {
            if tk.len > 1 {
                return tk.dist as usize;
            }
        }
        0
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
                    (pos - src).max(1)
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
            let mut run = Run { last: if self.mode == Mode::Brotli { last_of(toks) } else { 0 }, lits: 0 };
            for tk in &w.toks {
                toks.push(*tk);
                tc.push(acc);
                acc += self.costs.price(&self.t[..], tk, &mut run);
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
/// distance of the last match in a token list
fn last_of(toks: &[Tok]) -> usize {
    toks.iter().rev().take(4096).find(|k| k.len > 1).map_or(0, |k| k.dist as usize)
}
fn reader(k: &Tok) -> (u32, u32, u32, u32) {
    let s = k.pos - k.dist;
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
    let reach = match st.mode {
        Mode::Deflate => MAX_DIST,
        Mode::Brotli => env("SHIBOMI_BR_MOVE_RANGE", 1 << 18),
    };
    let mut ranges: Vec<(usize, usize)> = occ.iter().map(|o| (o.0, (o.1 + reach).min(st.t.len()))).collect();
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
    let md = st.mode.max_dist();
    let chain_len = st.mode.chain();
    let s0 = st.fresh_floor(occ[0].0);
    // Deflate: matches reach no further back than the window before the first occurrence (as before Brotli mode).
    let floor = match st.mode {
        Mode::Deflate => s0.saturating_sub(WSIZE),
        Mode::Brotli => 0,
    };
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
            let h = h3(&x[..], 0);
            let mut found = 0;
            let look = |list: &[u32], found: &mut usize, hot: &mut Vec<(usize, usize, Option<usize>)>| {
                let from = list.partition_point(|&q| (q as usize) <= e);
                for &q in &list[from..] {
                    let q = q as usize;
                    if q > e + md || *found >= PARTNERS {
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
    // Candidate text: the current text up to the first occurrence, then a copy with the new pieces up to hi.
    // Positions in it ("b coordinates") are positions in the whole candidate text.
    let lo = occ[0].0.min(hi);
    let mut tail: Vec<u8> = Vec::with_capacity(hi - lo + 64);
    let mut occ_b: Vec<(usize, usize)> = Vec::with_capacity(occ.len());
    let mut p = lo;
    for (k, &(a, e)) in occ.iter().enumerate() {
        if a >= hi {
            break;
        }
        tail.extend_from_slice(&t[p..a]);
        let ab = lo + tail.len();
        tail.extend_from_slice(&new_pieces[k]);
        occ_b.push((ab, lo + tail.len()));
        p = e;
    }
    if p < hi {
        tail.extend_from_slice(&t[p..hi]);
    }
    let b = Virt { t, lo, tail };
    let blen = b.tlen();
    let m_in = occ_b.len();
    // t -> b; None inside an occurrence
    let t2b = |x: usize| -> Option<usize> {
        let k = occ[..m_in].partition_point(|o| o.0 <= x);
        if k == 0 {
            return Some(x);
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
            return Some(x);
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
            if q + 2 < blen {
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
        let key = [b.at(s), b.at(s + 1), b.at(s + 2)];
        let collect = |list: &[u32], dst: &mut Vec<u32>| {
            let k = list.partition_point(|&q| (q as usize) < st_lim);
            // Brotli: look at most chain_len entries, as the baseline's chain does (the whole-file window would
            // otherwise walk a hash group all the way back)
            let walk = if st.mode == Mode::Brotli { br_params().4 } else { usize::MAX };
            for &q in list[..k].iter().rev().take(walk) {
                let q = q as usize;
                if q < floor {
                    break;
                }
                // before the first occurrence the candidate text is the current text
                let qb = if q < lo { Some(q) } else { t2b(q) };
                if let Some(qb) = qb {
                    if s - qb > md {
                        break;
                    }
                    let same = if qb + 2 < lo { t[qb..qb + 3] == key } else { qb + 2 < blen && [b.at(qb), b.at(qb + 1), b.at(qb + 2)] == key };
                    if same {
                        dst.push(qb as u32);
                        if dst.len() >= chain_len {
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
                if s - q as usize > md {
                    break;
                }
                srcs[2].push(q);
            }
        }
        // merge, nearest first, without duplicates
        let (mut i0, mut i1, mut i2) = (0, 0, 0);
        let mut last = u32::MAX;
        while out.len() < chain_len {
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
        let mut stop = |pb: usize, last: usize| -> bool {
            let Some(pt) = b2t(pb) else { return false };
            while mm + 1 < nh && wstart(mm + 1) <= pt {
                mm += 1;
                need = need.max(hb[mm].2);
            }
            if pb < need + MINW {
                return false;
            }
            if (st.fresh(pt) && (st.mode == Mode::Deflate || st.last_at(pt) == last)) || pb > need + MAXW {
                if pb > need + MAXW {
                    OVERRUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                sync_t = pt;
                return true;
            }
            false
        };
        let run = Run { last: st.last_at(s_t), lits: 0 };
        let (cost, endb) = parse(&b, s_b, blen, &st.costs, &mut toks, &mut chain, &mut stop, run);
        PARSED.fetch_add(endb - s_b, std::sync::atomic::Ordering::Relaxed);
        WINDOWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if sync_t == usize::MAX {
            sync_t = b2t(endb).unwrap_or(n).min(n);
        }
        delta += cost - (st.cum(sync_t) - st.cum(s_t));
        spans.push((s_t, sync_t));
        if keep {
            windows.push(Window { s_t, sync_t, toks: toks.clone() });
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

/// Which names are written next to which bytes: for every identifier in the text that is one of the candidate names,
/// the 3 bytes before it, the 3 bytes after it, and both.
#[derive(Default)]
struct Ctx {
    pre: HashMap<u32, Vec<(u16, u32)>>,
    post: HashMap<u32, Vec<(u16, u32)>>,
    both: HashMap<u64, Vec<(u16, u32)>>,
}

fn is_id(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$'
}
fn key3(b: &[u8]) -> u32 {
    (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32
}

impl Ctx {
    fn build(t: &[u8], nl: &HashMap<&[u8], u16>) -> Ctx {
        let mut pre: HashMap<u32, HashMap<u16, u32>> = HashMap::new();
        let mut post: HashMap<u32, HashMap<u16, u32>> = HashMap::new();
        let mut both: HashMap<u64, HashMap<u16, u32>> = HashMap::new();
        let n = t.len();
        let mut p = 0;
        while p < n {
            if !is_id(t[p]) {
                p += 1;
                continue;
            }
            let mut e = p;
            while e < n && is_id(t[e]) {
                e += 1;
            }
            if !t[p].is_ascii_digit() {
                if let Some(&k) = nl.get(&t[p..e]) {
                    let a = if p >= 3 { Some(key3(&t[p - 3..p])) } else { None };
                    let z = if e + 3 <= n { Some(key3(&t[e..e + 3])) } else { None };
                    if let Some(a) = a {
                        *pre.entry(a).or_default().entry(k).or_default() += 1;
                    }
                    if let Some(z) = z {
                        *post.entry(z).or_default().entry(k).or_default() += 1;
                    }
                    if let (Some(a), Some(z)) = (a, z) {
                        *both.entry((a as u64) << 24 | z as u64).or_default().entry(k).or_default() += 1;
                    }
                }
            }
            p = e;
        }
        fn fin<K: std::hash::Hash + Eq>(m: HashMap<K, HashMap<u16, u32>>) -> HashMap<K, Vec<(u16, u32)>> {
            m.into_iter()
                .map(|(k, v)| {
                    let mut v: Vec<(u16, u32)> = v.into_iter().collect();
                    v.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(&y.0)));
                    v.truncate(24);
                    (k, v)
                })
                .collect()
        }
        Ctx { pre: fin(pre), post: fin(post), both: fin(both) }
    }
    /// Candidate names (indexes into the name list) for a binding at `occ`, best first, no longer than `max_len`.
    fn rank(&self, t: &[u8], occ: &[(usize, usize)], nl: &[String], max_len: usize) -> Vec<usize> {
        let mut score: HashMap<u16, u32> = HashMap::new();
        let n = t.len();
        let step = (occ.len() / 48).max(1);
        for &(s, e) in occ.iter().step_by(step) {
            let a = if s >= 3 { Some(key3(&t[s - 3..s])) } else { None };
            let z = if e + 3 <= n { Some(key3(&t[e..e + 3])) } else { None };
            let mut add = |v: Option<&Vec<(u16, u32)>>, w: u32| {
                if let Some(v) = v {
                    for &(k, c) in v {
                        *score.entry(k).or_default() += w * c.min(16);
                    }
                }
            };
            if let Some(a) = a {
                add(self.pre.get(&a), 1);
            }
            if let Some(z) = z {
                add(self.post.get(&z), 1);
            }
            if let (Some(a), Some(z)) = (a, z) {
                add(self.both.get(&((a as u64) << 24 | z as u64)), 2);
            }
        }
        let mut v: Vec<(u16, u32)> = score.into_iter().filter(|&(k, _)| nl[k as usize].len() <= max_len).collect();
        v.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(&y.0)));
        v.into_iter().map(|(k, _)| k as usize).collect()
    }
}

/// The binding that `i` could swap names with to take `name`: the only binding of `i`'s conflict set named `name`,
/// not fixed, and free to take `i`'s name. Neither name may be a global's: the conflict sets do not cover globals (no
/// candidate is ever named like one), and the input may give a global's name to a binding that cannot see it.
fn swap_partner(a: &Analysis, names: &[String], i: usize, name: &str) -> Option<usize> {
    if a.free.contains(&names[i]) || a.free.contains(name) {
        return None;
    }
    let mut j = None;
    for &k in &a.conf[i] {
        let k = k as usize;
        if names[k] == name {
            if j.is_some() || a.bindings[k].fixed.is_some() {
                return None;
            }
            j = Some(k);
        }
    }
    let j = j?;
    let cur = &names[i];
    for &k in &a.conf[j] {
        let k = k as usize;
        if k != i && names[k] == *cur {
            return None;
        }
    }
    Some(j)
}

pub fn search_model(a: &Analysis, start: &[String], opts: &Opts) -> Result {
    let t0 = Instant::now();
    let target = opts.target;
    let modes = target.modes();
    let nl = crate::analyze::name_list(&a.free, 4000);
    let mut names: Vec<String> = start.to_vec();
    let whole = |names: &[String]| target.sizes(&emit(a, names));
    let init_sizes = whole(&names);
    let initial: usize = init_sizes.iter().sum();
    let limit = opts.limit.as_deref();
    let mut best: Option<(Vec<usize>, Vec<String>)> =
        if target.better(&init_sizes, None, limit) { Some((init_sizes.clone(), names.clone())) } else { None };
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
    let ctx_n = env("SHIBOMI_CTX", 0);
    let swap_n = env("SHIBOMI_SWAPS", 3);
    let nl_index: HashMap<&[u8], u16> = nl.iter().enumerate().map(|(k, n)| (n.as_bytes(), k as u16)).collect();
    let mut nswaps = 0usize;
    let swap_ref = env("SHIBOMI_SWAPREF", 0) == 1;
    let mut acc_ms = 0f64;
    let mut prof = [0f64; 8];
    let check = std::env::var("SHIBOMI_CHECK").is_ok();
    // The whole-file size of a pass's result is measured on its own thread while the next pass runs (the search
    // does not depend on it; only the choice of the best pass does).
    std::thread::scope(|sc| {
    let mut pending: Option<(std::thread::ScopedJoinHandle<'_, Vec<usize>>, Vec<String>, usize, usize)> = None;
    let settle = |p: (std::thread::ScopedJoinHandle<'_, Vec<usize>>, Vec<String>, usize, usize),
                      best: &mut Option<(Vec<usize>, Vec<String>)>,
                      pass_log: &mut Vec<(usize, usize, usize, u128)>| {
        let (h, nm, pass, changed) = p;
        let now = h.join().expect("size thread");
        if target.better(&now, best.as_ref().map(|b| &b.0[..]), limit) {
            *best = Some((now.clone(), nm));
        }
        pass_log.push((pass, now.iter().sum(), changed, t0.elapsed().as_millis()));
    };
    while passes < opts.max_passes {
        passes += 1;
        let text = emit(a, &names);
        let tn = Instant::now();
        let mut sts: Vec<State> = if modes.len() == 1 {
            vec![State::new(modes[0], text, None)]
        } else {
            modes.par_iter().map(|&m| State::new(m, text.clone(), None)).collect()
        };
        prof[2] += tn.elapsed().as_secs_f64() * 1e3;
        let mut opos = occ_positions(a, &names);
        let ctx = if ctx_n > 0 || swap_n > 0 { Ctx::build(&sts[0].t, &nl_index) } else { Ctx::default() };
        if passes == 1 && env("SHIBOMI_DIAG", 0) > 0 {
            diag(a, &names, &sts[0], &opos, &order, &nl, opts, env("SHIBOMI_DIAG", 0));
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
            // More candidates from the text around the binding's occurrences: names written elsewhere after the same
            // bytes, or before the same bytes, as one of its occurrences (renaming to one of them makes a longer
            // match). A name held by one conflicting binding of the same length becomes a swap.
            let mut swaps: Vec<(usize, &str)> = Vec::new();
            if ctx_n > 0 || swap_n > 0 {
                let ranked = ctx.rank(&sts[0].t, &opos[i], &nl, cur.len());
                let mut added = 0usize;
                for k in ranked {
                    let c = nl[k].as_str();
                    if c == cur || cands.contains(&c) {
                        continue;
                    }
                    if !used.contains(c) {
                        if added < ctx_n {
                            cands.push(c);
                            added += 1;
                        }
                    } else if swaps.len() < swap_n && c.len() == cur.len() {
                        if let Some(j) = swap_partner(a, &names, i, c) {
                            swaps.push((j, c));
                        }
                    }
                    if added >= ctx_n && swaps.len() >= swap_n {
                        break;
                    }
                }
            }
            if cands.len() == 1 && swaps.is_empty() {
                continue;
            }
            tries += cands.len() - 1 + swaps.len();
            let occ = &opos[i];
            let est = |c: &&str| -> Option<f64> {
                let p = pieces_for(a, i, c);
                let ds: Vec<f64> = sts.iter().map(|st| trial(st, occ, &p, false).delta).collect();
                // the current name is the reference: its "delta" is the model's own noise
                if *c == cur.as_str() { Some(ds.iter().sum()) } else { target.score(&ds) }
            };
            let ds: Vec<Option<f64>> =
                if opts.parallel { cands.par_iter().map(est).collect() } else { cands.iter().map(est).collect() };
            let swap_occ = |j: usize, ni: &str, nj: &str| -> (Vec<(usize, usize)>, Vec<Vec<u8>>) {
                let mut v: Vec<((usize, usize), Vec<u8>)> = opos[i].iter().copied().zip(pieces_for(a, i, ni)).collect();
                v.extend(opos[j].iter().copied().zip(pieces_for(a, j, nj)));
                v.sort_by_key(|x| x.0 .0);
                v.into_iter().unzip()
            };
            let sest = |&(j, c): &(usize, &str)| -> Option<f64> {
                let (o, p) = swap_occ(j, c, &cur);
                let (_, p0) = swap_occ(j, &cur, c);
                let ds: Vec<f64> = sts
                    .iter()
                    .map(|st| trial(st, &o, &p, false).delta - if swap_ref { trial(st, &o, &p0, false).delta } else { 0.0 })
                    .collect();
                target.score(&ds)
            };
            let sds: Vec<Option<f64>> =
                if opts.parallel { swaps.par_iter().map(sest).collect() } else { swaps.iter().map(sest).collect() };
            let mut bk = 0;
            let mut bswap: Option<usize> = None;
            let mut bd = ds[0].unwrap_or(0.0);
            for k in 1..ds.len() {
                if let Some(d) = ds[k] {
                    if d < bd - 1e-9 {
                        bd = d;
                        bk = k;
                    }
                }
            }
            let base = ds[0].unwrap_or(0.0);
            for (k, d) in sds.iter().enumerate() {
                if let Some(d) = d {
                    if base + d < bd - 1e-9 {
                        bd = base + d;
                        bswap = Some(k);
                    }
                }
            }
            if bk == 0 && bswap.is_none() {
                continue;
            }
            changed += 1;
            if let Some(k) = bswap {
                // swap: same lengths, so positions stay
                let (j, c) = swaps[k];
                let c = c.to_string();
                let (o, p) = swap_occ(j, &c, &cur);
                for st in sts.iter_mut() {
                    let tr = trial(st, &o, &p, true);
                    st.apply(&o, &p, &tr.windows);
                }
                names[i] = c;
                names[j] = cur.clone();
                since_rebuild += 1;
                for st in sts.iter_mut() {
                    for oo in o.iter() {
                        for q in oo.0.saturating_sub(2)..oo.1 {
                            if q + 2 < st.t.len() {
                                let h = h3(&st.t[..], q);
                                let l = st.overlay.entry(h).or_default();
                                let at = l.partition_point(|&x| (x as usize) < q);
                                l.insert(at, q as u32);
                            }
                        }
                    }
                    if since_rebuild >= 256 {
                        st.index = Index::build(&st.t);
                        st.overlay.clear();
                    }
                }
                if since_rebuild >= 256 {
                    since_rebuild = 0;
                }
                nswaps += 1;
            } else {
            let new = cands[bk].to_string();
            let newp = pieces_for(a, i, &new);
            let ta = Instant::now();
            names[i] = new;
            let mut same_len = true;
            for st in sts.iter_mut() {
                let tr = trial(st, occ, &newp, true);
                prof[7] += ta.elapsed().as_secs_f64() * 1e3;
                let q0 = Instant::now();
                same_len = st.apply(occ, &newp, &tr.windows);
                prof[0] += q0.elapsed().as_secs_f64() * 1e3;
            }
            let q1 = Instant::now();
            if same_len {
                since_rebuild += 1;
                for st in sts.iter_mut() {
                    for o in opos[i].iter() {
                        for q in o.0.saturating_sub(2)..o.1 {
                            if q + 2 < st.t.len() {
                                let h = h3(&st.t[..], q);
                                let l = st.overlay.entry(h).or_default();
                                let at = l.partition_point(|&x| (x as usize) < q);
                                l.insert(at, q as u32);
                            }
                        }
                    }
                    if since_rebuild >= 256 {
                        st.index = Index::build(&st.t);
                        st.overlay.clear();
                    }
                }
                if since_rebuild >= 256 {
                    since_rebuild = 0;
                }
            } else {
                for st in sts.iter_mut() {
                    st.index = Index::build(&st.t);
                    st.overlay.clear();
                }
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
            acc_ms += ta.elapsed().as_secs_f64() * 1000.0;
            }
            let same_len = true;
            if check {
                for st in &sts {
                    assert!(st.t == emit(a, &names), "text drift");
                    let mut r2: Vec<_> = st.toks.iter().filter(|k| k.len > 1).map(reader).collect();
                    r2.sort_unstable();
                    if r2 != st.readers {
                        let extra: Vec<_> = st.readers.iter().filter(|r| r2.binary_search(r).is_err()).take(5).collect();
                        let missing: Vec<_> = r2.iter().filter(|r| st.readers.binary_search(r).is_err()).take(5).collect();
                        panic!("readers drift {} vs {} extra {:?} missing {:?} same_len {}", st.readers.len(), r2.len(), extra, missing, same_len);
                    }
                }
                assert!(opos == occ_positions(a, &names), "occurrence drift");
            }
        }
        let tw = Instant::now();
        if let Some(p) = pending.take() {
            settle(p, &mut best, &mut pass_log);
        }
        let snap = names.clone();
        let text = emit(a, &snap);
        pending = Some((sc.spawn(move || target.sizes(&text)), snap, passes, changed));
        prof[3] += tw.elapsed().as_secs_f64() * 1e3;
        if std::env::var("SHIBOMI_PROF").is_ok() {
            eprintln!("readers {:.0} ms, n_readers {} ntoks {}", RT.with(|c| c.get()), sts[0].readers.len(), sts[0].toks.len());
            eprintln!("pass {passes}: accept {acc_ms:.0} ms of {} ms; prof {:?}", t0.elapsed().as_millis(), prof);
            let w = WINDOWS.load(std::sync::atomic::Ordering::Relaxed).max(1);
            eprintln!("trial cpu {} ms", TRIAL_NS.load(std::sync::atomic::Ordering::Relaxed) / 1_000_000);
            eprintln!("windows {w}, avg parsed {:.0} B, overrun {:.3}", PARSED.load(std::sync::atomic::Ordering::Relaxed) as f64 / w as f64, OVERRUN.load(std::sync::atomic::Ordering::Relaxed) as f64 / w as f64);
        }
        if changed == 0 {
            break;
        }
    }
    if let Some(p) = pending.take() {
        settle(p, &mut best, &mut pass_log);
    }
    });
    let (sizes, best_names) = match best {
        Some(b) => b,
        None => (vec![usize::MAX; modes.len()], start.to_vec()),
    };
    let size = if sizes.contains(&usize::MAX) { usize::MAX } else { sizes.iter().sum() };
    Result { names: best_names, initial, size, sizes, passes, tries, ms: t0.elapsed().as_millis(), pass_log }
}

/// Model estimates against real compression for the first `count` bindings of the first pass.
#[allow(clippy::too_many_arguments)]
fn diag(a: &Analysis, names: &[String], st: &State, opos: &[Vec<(usize, usize)>], order: &[usize], nl: &[String], opts: &Opts, count: usize) {
    let base = st.mode.size(&emit(a, names)) as f64;
    let r = crate::search::Renderer::new(a);
    let len = a.code.len();
    let ratio = len as f64 / (emit(a, names).len().max(1)) as f64;
    let dict_back = ((opts.dict_size + 8000) as f64 * ratio).ceil() as usize;
    let ztail = (opts.tail as f64 * ratio).ceil() as usize;
    let mut out = String::from("bind\trefs\tcand\tmodel\twide\ttrue\tlocal\tcur\tname\n");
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
                let tr = st.mode.size(&emit(a, &nn)) as f64 - base;
                format!("{}\t{}\t{}\t{:.2}\t{:.2}\t{}\t{}\t{}\t{}\n", i, a.bindings[i].refs, k + 1, m, w, tr, local(c) - l0, cur, c)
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
    pub sizes: Vec<usize>,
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
    #[allow(dead_code)] // gzip is measured at level 6 like the rename search
    pub level: u32,
    pub parallel: bool,
    /// most similar functions to try a function next to
    pub neighbors: usize,
    /// price a move by re-parsing the whole moved region (slow, for comparison)
    pub whole: bool,
    pub target: Target,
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
    let target = opts.target;
    let init_sizes = target.sizes(text);
    let initial: usize = init_sizes.iter().sum();
    let mut best = init_sizes.clone();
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
    let modes = target.modes();
    let mut sts: Vec<State> = modes.par_iter().map(|&m| State::new(m, text.to_vec(), None)).collect();
    let (mut tries, mut passes, mut moves_total, mut changed_total) = (0usize, 0usize, 0usize, 0usize);
    let mut pass_log = Vec::new();
    let piece = |i: usize, k: usize| -> &[u8] { if k == 0 { &orig[i] } else { &sites[i].2[k - 1] } };
    while passes < opts.max_passes {
        passes += 1;
        if passes > 1 {
            let t = sts[0].t.clone();
            sts = modes.par_iter().map(|&m| State::new(m, t.clone(), None)).collect();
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
                    for (tp, ex) in [(js, (js, je.min(js + 8192))), (je, (je, (je + fl.min(4096)).min(sts[0].t.len())))] {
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
                    v.extend_from_slice(&sts[0].t[m..c]);
                    v.extend_from_slice(&sts[0].t[a..m]);
                    v
                };
                // a rotation moves the shorter part: delete it at its place and insert it at the other end
                let edit = |&(a, m, c): &(usize, usize, usize)| -> (Vec<(usize, usize)>, Vec<Vec<u8>>) {
                    if !opts.whole && m - a <= c - m {
                        (vec![(a, m), (c, c)], vec![Vec::new(), sts[0].t[a..m].to_vec()])
                    } else if !opts.whole {
                        (vec![(a, a), (m, c)], vec![sts[0].t[m..c].to_vec(), Vec::new()])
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
                        let n = sts[0].t.len();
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
                let est = |q: usize| -> f64 {
                    let r = &regions[q];
                    let (o, p) = edit(r);
                    let ds: Vec<f64> = sts
                        .iter()
                        .map(|st| if opts.whole { trial(st, &o, &p, false).delta } else { move_trial(st, &o, &p, false, &ex_of(q)).delta })
                        .collect();
                    target.score(&ds).unwrap_or(f64::INFINITY)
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
                let ex = ex_of(bk);
                for st in sts.iter_mut() {
                    let tr = trial_ex(st, &o, &newp, true, &ex);
                    st.apply_exact(&o, &newp, &tr.windows);
                    st.index = Index::build(&st.t);
                    st.overlay.clear();
                }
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
            let est = |&k: &usize| -> f64 {
                let p = [piece(i, k).to_vec()];
                let ds: Vec<f64> = sts.iter().map(|st| trial(st, &occ, &p, false).delta).collect();
                target.score(&ds).unwrap_or(f64::INFINITY)
            };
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
            since_rebuild += 1;
            for st in sts.iter_mut() {
                let tr = trial(st, &occ, &newp, true);
                st.apply(&occ, &newp, &tr.windows);
                for q in occ[0].0.saturating_sub(2)..occ[0].1 {
                    if q + 2 < st.t.len() {
                        let h = h3(&st.t[..], q);
                        let l = st.overlay.entry(h).or_default();
                        let at = l.partition_point(|&x| (x as usize) < q);
                        l.insert(at, q as u32);
                    }
                }
                if since_rebuild >= 256 {
                    st.index = Index::build(&st.t);
                    st.overlay.clear();
                }
            }
            if since_rebuild >= 256 {
                since_rebuild = 0;
            }
            choices[i] = k;
            changed += 1;
        }
        moves_total += moves;
        changed_total += changed;
        let now = target.sizes(&sts[0].t);
        if target.better(&now, Some(&best), Some(&init_sizes)) {
            best = now.clone();
            best_state = (choices.clone(), snapshot(&ipos));
        }
        pass_log.push((passes, now.iter().sum(), moves, changed, t0.elapsed().as_millis()));
        if moves == 0 && changed == 0 {
            break;
        }
    }
    ShapeResult {
        choices: best_state.0,
        orders: best_state.1,
        initial,
        size: best.iter().sum(),
        sizes: best,
        passes,
        tries,
        moves: moves_total,
        changed: changed_total,
        ms: t0.elapsed().as_millis(),
        pass_log,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(a: &Analysis, name: &str, at: &str) -> usize {
        let p = a.code.find(at).unwrap() as u32;
        a.bindings.iter().position(|b| b.name == name && b.ids.iter().any(|o| o.start >= p && o.start < p + at.len() as u32)).unwrap()
    }

    #[test]
    fn swap_never_moves_a_globals_name() {
        // `n` is a global inside l; m's parameter may be called n (it cannot see that use), b's parameter may not.
        let code = "export function b(t){function l(e){return[e,n]}function m(n){return n+t}return l(t)+m(t)}".to_string();
        let a = crate::analyze::analyze(code, "module").unwrap();
        assert!(a.free.contains("n"));
        let names: Vec<String> = a.bindings.iter().map(|b| b.name.clone()).collect();
        let (mp, bp) = (find(&a, "n", "m(n)"), find(&a, "t", "b(t)"));
        assert!(a.conf[mp].contains(&(bp as u32)));
        // m's n taking b's t would give b's parameter the name n, which l's global n would then see
        assert_eq!(swap_partner(&a, &names, mp, "t"), None);
        // the same swap seen from b's parameter: it would take n
        assert_eq!(swap_partner(&a, &names, bp, "n"), None);
        // with m's parameter renamed away from the global's name, the swap is fine
        let mut n2 = names.clone();
        n2[mp] = "x".into();
        assert_eq!(swap_partner(&a, &n2, bp, "x"), Some(mp));
    }
}
