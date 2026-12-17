import { analyze, emit, edits, isModuleSource } from './analyze.mjs'
import { search, frequencyNames, compressedSize, targetSizes, total, smaller, TARGETS } from './search.mjs'
import { sameProgram, sameShape } from './verify.mjs'
import { renameSourceMap, identityMap, shapeSourceMap } from './sourcemap.mjs'
import { nativeNames, nativeShape } from './native.mjs'
import { findNative, resolveNative } from './binary.mjs'
import { findSites, findLists, applyShape, SHAPE_KINDS } from './shape.mjs'
import { parse } from '@babel/parser'
import { Worker } from 'node:worker_threads'
import { availableParallelism } from 'node:os'

export { findNative, resolveNative }
export { analyze, emit, edits, search, frequencyNames, compressedSize, targetSizes, TARGETS, sameProgram, sameShape, renameSourceMap, identityMap, shapeSourceMap, findSites, findLists, applyShape, SHAPE_KINDS }

/** Shape kinds used when `shape: true`. `quote` is left out: in tests it never made a file smaller. */
export const DEFAULT_SHAPE = ['order', 'eq', 'const', 'chain', 'branch']

const checkTarget = (t = 'gzip') => {
  if (!TARGETS.includes(t)) throw new Error(`target must be one of ${TARGETS.join(', ')}`)
  return t
}

const resolveSourceType = (code, sourceType) => sourceType && sourceType !== 'auto' ? sourceType
  : isModuleSource(parse(code, { sourceType: 'unambiguous', errorRecovery: false })) ? 'module' : 'script'

/**
 * Write `code` in another shape that means the same and compresses smaller: put function declarations in another
 * order and pick among same-length spellings of some expressions (see src/shape.mjs). Needs the native build.
 * options: native (path of shibomi-native, required), target ('gzip', 'brotli' or 'both', as in rename), kinds
 * (default DEFAULT_SHAPE), sourceType, maxPasses (default 6), verify (default true), given ({ choices, orders } from
 * an earlier run: skip the search), sourceMap / inputSourceMap / file / source as in rename.
 * Returns { code, map, choices, orders, segments, report }. If the result fails the check, or is not smaller for the
 * target (with 'both': smaller in total and larger for neither), the input comes back unchanged (report.kept says
 * why).
 */
export async function shape(code, options = {}) {
  options = { ...options, native: resolveNative(options.native) }
  const kinds = options.kinds ?? DEFAULT_SHAPE
  for (const k of kinds) if (!SHAPE_KINDS.includes(k)) throw new Error(`unknown shape kind "${k}"`)
  const sourceType = resolveSourceType(code, options.sourceType)
  const target = checkTarget(options.target)
  const level = options.level
  const verify = options.verify ?? true
  const t0 = Date.now()
  const sites = findSites(code, { sourceType, kinds })
  const lists = kinds.includes('order') ? findLists(code, { sourceType }) : []
  const inputSizes = targetSizes(code, { target, level })
  const report = { kinds, target, sites: sites.length, lists: lists.length, input: total(inputSizes), inputSizes }
  const wantMap = options.sourceMap || options.inputSourceMap != null
  const unchanged = (why) => {
    report.output = report.input; report.outputSizes = inputSizes; report.kept = why; report.ms = Date.now() - t0
    const map = !wantMap ? undefined : options.inputSourceMap != null ? (typeof options.inputSourceMap === 'string' ? JSON.parse(options.inputSourceMap) : options.inputSourceMap)
      : identityMap(code, { sourceType, source: options.source })
    return { code, map, choices: sites.map(() => 0), orders: lists.map((l) => l.items.map((_, k) => k)), segments: [[0, 0, code.length]], report }
  }
  if (!sites.length && !lists.length) return unchanged('nothing to change')
  let choices, orders
  const given = options.given
  if (given && Array.isArray(given.choices) && given.choices.length === sites.length && Array.isArray(given.orders) && given.orders.length === lists.length) {
    ({ choices, orders } = given)
    report.given = true
  } else {
    if (!options.native) throw new Error('shape needs the native binary (option native: a path, or \'auto\' with a prebuilt binary installed)')
    const r = await nativeShape(options.native, code, sites, lists, { target, maxPasses: options.maxPasses ?? 6, threads: options.threads })
    choices = r.choices; orders = r.orders
    report.search = { ms: r.ms, passes: r.report.passes, moves: r.report.moves, changed: r.report.changed }
  }
  // the orders must be permutations that keep every fixed item in place
  for (const [j, l] of lists.entries()) {
    const o = orders[j]
    if (!Array.isArray(o) || o.length !== l.items.length || new Set(o).size !== o.length || o.some((k) => !(k >= 0 && k < o.length))) return unchanged('bad order')
    const fixed = o.filter((k) => !l.items[k].movable)
    if (fixed.some((k, i) => i > 0 && k < fixed[i - 1])) return unchanged('bad order')
  }
  if (choices.some((k, i) => !(Number.isInteger(k) && k >= 0 && k <= sites[i].alts.length))) return unchanged('bad choice')
  const { code: out, segments } = applyShape(code, sites, lists, choices, orders)
  if (out === code) return unchanged('no change found')
  if (verify) { let ok; try { ok = sameShape(code, out, sourceType) } catch { ok = false } if (!ok) return unchanged('failed the check') }
  const sizes = targetSizes(out, { target, level })
  if (!smaller(sizes, inputSizes)) return unchanged('not smaller')
  report.output = total(sizes); report.outputSizes = sizes; report.ms = Date.now() - t0
  report.moved = orders.reduce((a, o) => a + o.filter((k, i) => k !== i).length, 0)
  report.changed = choices.filter((k) => k > 0).length
  const map = wantMap ? shapeSourceMap(code, out, segments, { inputMap: options.inputSourceMap, sourceType, file: options.file, source: options.source }) : undefined
  return { code: out, map, choices, orders, segments, report }
}

async function terserCode(code, sourceType) {
  let terser
  try { terser = await import('terser') } catch { throw new Error('the "terser" start needs the optional dependency terser') }
  const r = await terser.minify(code, { compress: false, mangle: { toplevel: sourceType === 'module' }, module: sourceType === 'module', format: { comments: 'some' } })
  return r.code
}

/**
 * Rename local variables of `code` so that it compresses smaller.
 * options: target 'gzip'|'brotli'|'both' (both: smaller in total, larger for neither; measured at gzip 6 and
 * Brotli 11), level (gzip or brotli target), starts ['input','frequency','terser'], maxPasses, seconds (per start),
 * candidates, sourceType 'auto'|'module'|'script', verify (default true), parallel (default true), onProgress,
 * native (path of the shibomi-native executable: search in Rust; no `seconds` or `terser` start; 'auto': the
 * prebuilt binary if one is installed and no option needs the JS search, else JS; false: JS),
 * sourceMap (true: also return `map`), inputSourceMap (the map of `code`, object or JSON string; implies sourceMap),
 * file (the `file` field of the returned map), source (the `sources` entry of the returned map when there is no
 * input map), names (skip the search and use these names, one per binding of `analyze(code)`, after checking them),
 * shape (true or a list of kinds: run shape() first; needs native), shapePasses, shapeChoices (the `shape` of an
 * earlier result: skip the shape search). Names then refer to the shaped code.
 * Returns { code, map, names, shape, report }; report.input is the size before shaping, report.shape the shape step.
 */
export async function rename(code, options = {}) {
  if (options.native === 'auto' || options.native === true || options.native === false || options.native === 'off') options = { ...options, native: resolveNative(options.native, options) }
  if (options.shape) {
    // Shape first, then rename the shaped code; each step has its own check, and the maps are chained.
    const kinds = options.shape === true ? DEFAULT_SHAPE : options.shape
    const wantMap = options.sourceMap || options.inputSourceMap != null
    const s = await shape(code, { ...options, kinds, maxPasses: options.shapePasses, given: options.shapeChoices, sourceMap: wantMap })
    const { shape: _, shapeChoices: __, ...rest } = options
    const r = await rename(s.code, { ...rest, sourceType: options.sourceType === 'auto' || !options.sourceType ? resolveSourceType(code) : options.sourceType, inputSourceMap: wantMap ? s.map : undefined, source: options.source })
    r.report.shape = s.report
    r.report.input = s.report.input
    r.report.inputSizes = s.report.inputSizes
    r.shape = { choices: s.choices, orders: s.orders }
    return r
  }
  const target = checkTarget(options.target)
  const { level = target === 'brotli' ? 11 : target === 'gzip' ? 6 : undefined, starts = ['input', 'frequency'], verify = true, onProgress } = options
  const A = analyze(code, { sourceType: options.sourceType ?? 'auto' })
  const sourceType = A.sourceType
  const inputSizes = targetSizes(code, { target, level })
  const report = { sourceType, bindings: A.bindings.length, fixed: A.fixedReasons, target, level, engine: options.native ? 'native' : 'js', input: total(inputSizes), inputSizes, starts: [] }
  const wantMap = options.sourceMap || options.inputSourceMap != null
  const finish = (names, sizes, start) => {
    report.output = total(sizes); report.outputSizes = sizes; report.bestStart = start
    const out = names ? emit(A, names) : code
    const map = !wantMap ? undefined : names ? renameSourceMap(A, names, { inputMap: options.inputSourceMap, file: options.file, source: options.source })
      : options.inputSourceMap != null ? (typeof options.inputSourceMap === 'string' ? JSON.parse(options.inputSourceMap) : options.inputSourceMap)
      : identityMap(code, { sourceType, source: options.source })
    return { code: out, map, names: names ?? A.bindings.map((b) => b.name), report }
  }
  // Use the given names if they fit this file and pass the check; otherwise fall through to a search.
  const tryNames = (names, start) => {
    if (!Array.isArray(names) || names.length !== A.bindings.length) return { reason: 'names do not match the bindings' }
    if (A.bindings.some((b, i) => (b.fixed && names[i] !== b.name) || typeof names[i] !== 'string')) return { reason: 'names change a fixed binding' }
    if (A.bindings.some((b, i) => [...A.conf[i]].some((j) => names[j] === names[i]))) return { reason: 'names conflict' }
    const out = emit(A, names)
    if (verify) { let ok; try { ok = sameProgram(code, out, sourceType) } catch { ok = false } if (!ok) return { reason: 'names failed the check' } }
    const sizes = targetSizes(out, { target, level })
    if (!smaller(sizes, inputSizes)) return { result: finish(null, inputSizes, 'none') }
    return { result: finish(names, sizes, start) }
  }
  if (options.names) {
    const r = tryNames(options.names, 'given')
    if (r.result) return r.result
    report.starts.push({ start: 'given', skipped: r.reason })
  }
  if (options.native) {
    const n = await nativeNames(options.native, code, { target, sourceType, starts, maxPasses: options.maxPasses, candidates: options.candidates, threads: options.threads })
    const r = tryNames(n.names, 'native')
    report.starts.push({ start: 'native', ms: n.ms, skipped: r.reason })
    if (r.result) return r.result
    throw new Error(`shibomi-native: ${r.reason}`)
  }
  // Work out every start's names first, then search the starts side by side (one thread each, unless parallel: false).
  const jobs = []
  for (const s of starts) {
    let startNames
    if (s === 'input') startNames = A.bindings.map((b) => b.name)
    else if (s === 'frequency') startNames = frequencyNames(A)
    else if (s === 'terser') {
      // Take terser's names, not its code: terser also reprints (for example it adds braces), and the output should
      // differ from the input only in names. Bindings are matched by order of appearance.
      const T = analyze(await terserCode(code, sourceType), { sourceType })
      const same = T.bindings.length === A.bindings.length && T.bindings.every((b, i) => b.refs === A.bindings[i].refs)
      if (!same) { report.starts.push({ start: s, skipped: 'could not match terser bindings' }); continue }
      startNames = A.bindings.map((b, i) => (b.fixed ? b.name : T.bindings[i].name))
      if (startNames.some((n, i) => [...A.conf[i]].some((j) => startNames[j] === n))) { report.starts.push({ start: s, skipped: 'terser names conflict' }); continue }
    } else throw new Error(`unknown start "${s}"`)
    jobs.push({ start: s, startNames })
  }
  const { onProgress: _, ...plain } = options
  const searchOpts = { ...plain, target, level }
  const runHere = (j) => search(A, j.startNames, { ...searchOpts, onPass: (p) => onProgress?.({ start: j.start, ...p }) })
  const runThread = (j) => new Promise((resolve, reject) => {
    const w = new Worker(new URL('./worker.mjs', import.meta.url), { workerData: { code, sourceType, startNames: j.startNames, options: searchOpts } })
    w.on('message', (m) => { if (m.type === 'pass') onProgress?.({ start: j.start, ...m }); else resolve(m) })
    w.on('error', reject)
  })
  const threads = options.parallel === false ? 1 : Math.min(jobs.length, availableParallelism())
  const results = new Array(jobs.length)
  if (threads <= 1) jobs.forEach((j, k) => { results[k] = runHere(j) })
  else {
    let next = 0
    await Promise.all(Array.from({ length: threads }, async () => { while (next < jobs.length) { const k = next++; results[k] = await runThread(jobs[k]) } }))
  }
  let best = { names: null, sizes: inputSizes, start: 'none' }
  jobs.forEach((j, k) => {
    const r = results[k], out = emit(A, r.names)
    let ok = true
    if (verify) { try { ok = sameProgram(code, out, sourceType) } catch { ok = false } }
    report.starts.push({ start: j.start, size: r.size, passes: r.passes, tries: r.tries, ms: r.ms, verified: verify ? ok : null })
    const sizes = r.sizes ?? targetSizes(out, { target, level })
    if (ok && total(sizes) < total(best.sizes) && Object.keys(inputSizes).every((x) => sizes[x] <= inputSizes[x])) best = { names: r.names, sizes, start: j.start }
  })
  return finish(best.names, best.sizes, best.start)
}
