// Source maps for a renamed file. Renaming changes only identifiers, and no identifier spans lines, so the output
// differs from the input only by text replaced inside single lines. The map is therefore built by moving the input
// map's segments along each line, not by tracing positions through two maps.
import { decode, encode } from '@jridgewell/sourcemap-codec'
import * as espree from 'espree'
import { edits as editsOf } from './analyze.mjs'

const lineStarts = (code) => {
  const s = [0]
  for (let i = 0; i < code.length; i++) {
    const c = code.charCodeAt(i)
    if (c === 10) s.push(i + 1)
    else if (c === 13) { if (code.charCodeAt(i + 1) === 10) i++; s.push(i + 1) }
    else if (c === 0x2028 || c === 0x2029) s.push(i + 1)
  }
  return s
}

const lineOf = (starts, pos) => { let lo = 0, hi = starts.length - 1; while (lo < hi) { const m = (lo + hi + 1) >> 1; if (starts[m] <= pos) lo = m; else hi = m - 1 } return lo }

/** Parse a source map given as an object or a JSON string. Index maps (`sections`) are not supported. */
export function readSourceMap(map) {
  const m = typeof map === 'string' ? JSON.parse(map) : map
  if (m.sections) throw new Error('shibomi: index source maps (with "sections") are not supported')
  return m
}

/**
 * A map from `code` to itself, with a segment at the start of every token, for when there is no input map. The input
 * is its own source, so a debugger shows the code as it was before renaming.
 */
export function identityMap(code, { sourceType = 'module', source = 'input.js', includeContent = true } = {}) {
  const starts = lineStarts(code)
  const lines = starts.map(() => [])
  let positions
  try { positions = espree.tokenize(code, { ecmaVersion: 'latest', sourceType, range: true }).map((t) => t.range[0]) }
  catch { positions = starts }
  let last = -1
  for (const p of positions) {
    if (p === last) continue
    last = p
    const l = lineOf(starts, p)
    lines[l].push([p - starts[l], 0, l, p - starts[l]])
  }
  return { version: 3, sources: [source], sourcesContent: includeContent ? [code] : undefined, names: [], mappings: encode(lines) }
}

/**
 * The source map of `emit(A, names)`.
 * - inputMap: the map of A.code (object or JSON string). The result then points where the input map pointed.
 *   Without it, the result points into A.code itself (see identityMap).
 * Where a renamed identifier starts a segment, the segment keeps the input map's name, or, if it had none, gets the
 * identifier's old name: a missing name means the identifier was spelled as in the original, so the old name is the
 * original one. Segments that started inside a renamed identifier are dropped.
 */
export function renameSourceMap(A, names, { inputMap, file, source, includeContent = true } = {}) {
  const map = inputMap ? readSourceMap(inputMap) : identityMap(A.code, { sourceType: A.sourceType, source, includeContent })
  const segs = decode(map.mappings)
  const outNames = (map.names ?? []).slice()
  const nameIndex = new Map()
  const indexOf = (n) => { let i = nameIndex.get(n); if (i === undefined) { i = outNames.indexOf(n); if (i < 0) { i = outNames.length; outNames.push(n) } nameIndex.set(n, i) } return i }
  const starts = lineStarts(A.code)
  const byLine = new Map()
  for (const e of editsOf(A, names)) {
    const l = lineOf(starts, e.start)
    const col = e.start - starts[l]
    let a = byLine.get(l); if (!a) byLine.set(l, a = [])
    a.push({ ...e, col, endCol: col + (e.end - e.start), delta: e.text.length - (e.end - e.start) })
  }
  const out = segs.map((line, l) => {
    const E = byLine.get(l)
    if (!E) return line
    const res = []
    let ei = 0, delta = 0
    for (const seg of line) {
      const g = seg[0]
      while (ei < E.length && E[ei].endCol <= g) { delta += E[ei].delta; ei++ }
      const e = E[ei]
      if (e && e.col < g) continue // started inside a renamed identifier
      if (seg.length === 1) { res.push([g + delta]); continue }
      if (e && e.col === g) {
        const name = seg.length === 5 ? seg[4] : indexOf(e.from)
        const orig = [seg[1], seg[2], seg[3]]
        if (e.at === 0) res.push([g + delta, ...orig, name])
        else { res.push(seg.length === 5 ? [g + delta, ...orig, seg[4]] : [g + delta, ...orig]); res.push([g + delta + e.at, ...orig, name]) }
        continue
      }
      res.push(seg.length === 5 ? [g + delta, seg[1], seg[2], seg[3], seg[4]] : [g + delta, seg[1], seg[2], seg[3]])
    }
    return res
  })
  const result = { version: 3 }
  if (file !== undefined) result.file = file; else if (map.file !== undefined) result.file = map.file
  if (map.sourceRoot !== undefined) result.sourceRoot = map.sourceRoot
  result.sources = map.sources
  if (map.sourcesContent) result.sourcesContent = map.sourcesContent
  result.names = outNames
  result.mappings = encode(out)
  if (map.ignoreList) result.ignoreList = map.ignoreList
  if (map.x_google_ignoreList) result.x_google_ignoreList = map.x_google_ignoreList
  if (map.debugId) result.debugId = map.debugId
  return result
}
