// Compression-guided name search.
// For each binding (most-referenced first) try a few short candidate names and keep the one with the smallest
// compressed size of the text around the binding. The estimate compresses only the binding's span plus a short tail,
// with up to 32 KiB of preceding output as a preset dictionary, which is how DEFLATE would see it in the full file.
// After each pass the whole file is compressed with the real target, and the best whole-file result is kept, so the
// output is never larger than the input. No randomness and no clock unless a time limit is given: same input and
// options give the same output.
import { gzipSync, deflateRawSync, brotliCompressSync, constants } from 'node:zlib'
import { emit, nameList } from './analyze.mjs'

export const TARGETS = ['gzip', 'brotli', 'both']

/** Compressed size for one target; for 'both', the sum of gzip (level 6) and Brotli (quality 11). */
export function compressedSize(text, { target = 'gzip', level } = {}) {
  if (target === 'both') return total(targetSizes(text, { target }))
  if (target === 'brotli') return brotliCompressSync(text, { params: { [constants.BROTLI_PARAM_QUALITY]: level ?? 11 } }).length
  return gzipSync(text, { level: level ?? 6 }).length
}

/** Sizes by compressor: { gzip }, { brotli } or, for 'both', { gzip, brotli } (then at gzip 6 and Brotli 11). */
export function targetSizes(text, { target = 'gzip', level } = {}) {
  if (target === 'both') return { gzip: compressedSize(text, { target: 'gzip' }), brotli: compressedSize(text, { target: 'brotli' }) }
  return { [target]: compressedSize(text, { target, level }) }
}

export const total = (sizes) => Object.values(sizes).reduce((a, b) => a + b, 0)

/** Whether `now` is an improvement on `base`: smaller in total and larger for no compressor. */
export const smaller = (now, base) => Object.keys(base).every((k) => now[k] <= base[k]) && total(now) < total(base)

/** Names that rank bindings by references and give each the first free short name. Fixed bindings keep theirs. */
export function frequencyNames(A) {
  const { bindings, conf, freeNames } = A
  const NL = nameList(freeNames, 250000)
  const names = bindings.map((b) => (b.fixed ? b.name : null))
  const order = bindings.filter((b) => !b.fixed).map((b) => b.i).sort((a, b) => bindings[b].refs - bindings[a].refs || a - b)
  for (const i of order) {
    const used = new Set(); for (const j of conf[i]) if (names[j] !== null) used.add(names[j])
    for (const j of conf[i]) if (bindings[j].fixed) used.add(bindings[j].name)
    names[i] = NL.find((x) => !used.has(x)) ?? bindings[i].name
  }
  return names
}

export function search(A, start, opts = {}) {
  const { target = 'gzip', level, candidates = 10, tail = 2048, maxPasses = 12, seconds = Infinity, onPass } = opts
  const { code, bindings, conf } = A
  const NL = nameList(A.freeNames, 4000)
  const names = start.slice()
  const occ = []
  for (const b of bindings) for (const id of b.ids) occ.push([id.start, id.end, b.i, id.kind])
  occ.sort((a, b) => a[0] - b[0])
  const starts = occ.map((o) => o[0])
  const lower = (x) => { let lo = 0, hi = starts.length; while (lo < hi) { const m = (lo + hi) >> 1; if (starts[m] < x) lo = m + 1; else hi = m } return lo }
  const piece = (o) => {
    const b = bindings[o[2]], nn = names[o[2]]
    if (nn === b.name) return nn
    return o[3] === 'shorthand' ? b.name + ':' + nn : o[3] === 'export' ? nn + ' as ' + b.name : o[3] === 'import' ? b.name + ' as ' + nn : nn
  }
  const render = (from, to) => {
    let k = lower(from); if (k > 0 && occ[k - 1][1] > from) from = occ[--k][0]
    let s = '', p = from
    for (; k < occ.length && occ[k][0] < to; k++) { s += code.slice(p, occ[k][0]) + piece(occ[k]); p = occ[k][1] }
    return s + code.slice(p, Math.max(p, to))
  }
  const span = bindings.map((b) => { let lo = Infinity, hi = -1; for (const x of b.ids) { if (x.start < lo) lo = x.start; if (x.end > hi) hi = x.end } return [lo, hi] })
  const ratio = code.length / Math.max(1, emit(A, names).length)
  const dlevel = opts.estimateLevel ?? (target === 'gzip' ? level ?? 6 : 9), dictSize = opts.dictionarySize ?? 32768
  // The dictionary is the output before the binding's first use, so it does not depend on the binding's own name:
  // build it once per binding, not once per candidate.
  let dictFor = -1, dictBuf = null
  const estimate = (i) => {
    const [s0, s1] = span[i]
    if (dictFor !== i) { dictBuf = Buffer.from(render(Math.max(0, s0 - Math.ceil((dictSize + 8000) * ratio)), s0).slice(-dictSize)); dictFor = i }
    const dict = dictBuf
    const body = render(s0, Math.min(code.length, s1 + Math.ceil(tail * ratio)))
    return deflateRawSync(body, { dictionary: dict, level: dlevel }).length
  }
  // with target 'both', a pass counts only if neither size is above the start's
  const whole = () => targetSizes(emit(A, names), { target, level })
  const initSizes = whole(), initial = total(initSizes)
  let best = initial, bestSizes = initSizes, bestNames = names.slice(), tries = 0, passes = 0
  const order = bindings.filter((b) => !b.fixed && span[b.i][1] - span[b.i][0] < 200000).map((b) => b.i)
    .sort((a, b) => bindings[b].refs - bindings[a].refs || a - b)
  const t0 = Date.now(), outOfTime = () => Date.now() - t0 > seconds * 1000
  while (passes < maxPasses && !outOfTime()) {
    passes++
    let changed = 0
    for (const i of order) {
      if (outOfTime()) break
      const used = new Set(); for (const j of conf[i]) used.add(names[j])
      const cur = names[i]; let bc = estimate(i), bn = cur, n = 0
      for (const c of NL) {
        if (c.length > cur.length) break
        if (used.has(c) || c === cur) continue
        if (++n > candidates) break
        names[i] = c; tries++
        const v = estimate(i); if (v < bc) { bc = v; bn = c }
      }
      names[i] = bn; if (bn !== cur) changed++
    }
    const nowSizes = whole(), now = total(nowSizes)
    if (now < best && Object.keys(initSizes).every((k) => nowSizes[k] <= initSizes[k])) { best = now; bestSizes = nowSizes; bestNames = names.slice() }
    onPass?.({ pass: passes, size: now, best, changed, tries, ms: Date.now() - t0 })
    if (!changed) break
  }
  return { names: bestNames, initial, size: best, sizes: bestSizes, passes, tries, ms: Date.now() - t0 }
}
