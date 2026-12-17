import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import * as esbuild from 'esbuild'
import * as espree from 'espree'
import { TraceMap, originalPositionFor } from '@jridgewell/trace-mapping'
import { encode, decode } from '@jridgewell/sourcemap-codec'
import { rename, analyze, renameSourceMap } from '../src/index.mjs'

const tokens = (code, sourceType) => espree.tokenize(code, { ecmaVersion: 'latest', sourceType, range: true, loc: true })

// Pairs each token of `a` with the token of `b` that came from it. b differs from a only in names and in the `:x`,
// ` as x` that renaming adds after shorthand properties and import/export specifiers.
function align(a, b) {
  const pairs = []
  let j = 0
  for (let i = 0; i < a.length; i++, j++) {
    const x = a[i]
    let y = b[j]
    const same = (p, q) => p.type === q.type && (p.type === 'Identifier' || p.value === q.value)
    if (!same(x, y)) throw new Error(`cannot align ${x.value} with ${y.value} at ${x.range[0]}`)
    pairs.push([x, y])
    const nx = a[i + 1], ny = b[j + 1]
    if (ny && (ny.value === ':' || ny.value === 'as') && (!nx || nx.value !== ny.value)) {
      pairs.push([x, b[j + 2]]) // the added name comes from the same input token
      j += 2
    }
  }
  assert.equal(j, b.length)
  return pairs
}

const at = (map, tok) => originalPositionFor(map, { line: tok.loc.start.line, column: tok.loc.start.column })
const textAt = (src, line, column) => src.split('\n')[line - 1].slice(column)

const original = `// a small app, written the long way
import { createElement as h, useState } from 'preact-ish'
export const greeting = '😀 hello'
function useCounter(initialValue, stepSize = 1) {
  const [countValue, setCountValue] = useState(initialValue)
  const increment = () => setCountValue((previous) => previous + stepSize)
  const decrement = () => setCountValue((previous) => previous - stepSize)
  return { countValue, increment, decrement }
}
export function Counter({ label, initialValue }) {
  const { countValue, increment, decrement } = useCounter(initialValue)
  const labelText = \`\${label}: \${countValue}\`
  return h('div', null, h('button', { onClick: decrement }, '-'), labelText, h('button', { onClick: increment }, '+'))
}
const internalHelper = (firstArgument, secondArgument) => ({ firstArgument, secondArgument, total: firstArgument + secondArgument })
export { internalHelper as helper, useCounter }
`

for (const lineLimit of [0, 60]) {
  test(`esbuild map is carried through (lineLimit ${lineLimit})`, async () => {
    const min = await esbuild.transform(original, { loader: 'js', format: 'esm', minify: true, sourcemap: 'external', sourcefile: 'app.js', lineLimit })
    const { code, map, names } = await rename(min.code, { inputSourceMap: min.map, starts: ['frequency'], maxPasses: 2 })
    assert.notEqual(code, min.code, 'something was renamed')
    assert.deepEqual(map.sources, ['app.js'])
    const before = new TraceMap(min.map), after = new TraceMap(map)
    const A = analyze(min.code)
    const renamed = new Set(A.bindings.filter((b, i) => names[i] !== b.name).map((b) => b.name))
    let checkedNames = 0
    for (const [x, y] of align(tokens(min.code, 'module'), tokens(code, 'module'))) {
      const p = at(before, x), q = at(after, y)
      assert.deepEqual({ ...q, name: null }, { ...p, name: null }, `token ${x.value} -> ${y.value}`)
      if (x.type === 'Identifier' && renamed.has(x.value) && q.line !== null && q.name !== null) {
        // The name points at that very identifier in the original source.
        assert.ok(textAt(original, q.line, q.column).startsWith(q.name), `${q.name} at ${q.line}:${q.column}`)
        if (p.name !== null) assert.equal(q.name, p.name)
        checkedNames++
      }
    }
    assert.ok(checkedNames > 10, `checked ${checkedNames} names`)
  })
}

test('without an input map, the map points into the input', async () => {
  const src = `export function outer(alphaValue,betaValue){const gammaValue={alphaValue};return[gammaValue,betaValue,'😀',alphaValue]}\nexport const second=(deltaValue)=>deltaValue*2\n`
  const { code, map, names } = await rename(src, { sourceMap: true, source: 'in.js', starts: ['frequency'], maxPasses: 1 })
  assert.deepEqual(map.sources, ['in.js'])
  assert.deepEqual(map.sourcesContent, [src])
  const A = analyze(src)
  const old = new Map(A.bindings.map((b, i) => [b.name, names[i]]))
  const T = new TraceMap(map)
  let renamedSeen = 0
  for (const [x, y] of align(tokens(src, 'module'), tokens(code, 'module'))) {
    const q = at(T, y)
    assert.deepEqual([q.line, q.column], [x.loc.start.line, x.loc.start.column], `token ${y.value}`)
    if (y.type === 'Identifier' && old.has(x.value) && old.get(x.value) !== x.value && y.value === old.get(x.value)) {
      assert.equal(q.name, x.value); renamedSeen++
    }
  }
  assert.ok(renamedSeen >= 6)
})

test('shorthand, import and export specifiers get a segment for the new name', () => {
  const src = `import{aaa}from"x";const bbb=1,ccc={bbb};export{bbb,aaa as ddd};console.log(ccc)`
  const A = analyze(src)
  const names = A.bindings.map((b) => ({ aaa: 'p', bbb: 'q', ccc: 'r' })[b.name] ?? b.name)
  const map = renameSourceMap(A, names, { source: 's.js' })
  const T = new TraceMap(map)
  const out = `import{aaa as p}from"x";const q=1,r={bbb:q};export{q as bbb,p as ddd};console.log(r)`
  const pos = (s, n = 0) => { let i = -1; for (let k = 0; k <= n; k++) i = out.indexOf(s, i + 1); return i }
  const look = (col) => originalPositionFor(T, { line: 1, column: col })
  assert.deepEqual([look(pos('p as ddd')).column, look(pos('p as ddd')).name], [src.indexOf('aaa as ddd'), 'aaa'])
  assert.deepEqual([look(pos('p}from')).column, look(pos('p}from')).name], [src.indexOf('aaa}'), 'aaa'])
  assert.deepEqual([look(pos('q}')).column, look(pos('q}')).name], [src.indexOf('bbb}'), 'bbb'])
  assert.deepEqual([look(pos('q as bbb')).column, look(pos('q as bbb')).name], [src.indexOf('bbb,aaa'), 'bbb'])
  assert.equal(look(pos('console')).column, src.indexOf('console'))
})

test('a renamed identifier keeps the name from the input map, or gets its old name', () => {
  // `e` comes from `counter`; `t` has no name in the input map.
  const src = 'function f(e,t){return e+t}'
  const inputMap = { version: 3, sources: ['o.js'], names: ['counter'], mappings: encode([[[0, 0, 0, 0], [11, 0, 0, 11, 0], [13, 0, 0, 20], [16, 0, 1, 2], [23, 0, 1, 9, 0], [25, 0, 1, 19]]]) }
  const A = analyze(src, { sourceType: 'module' })
  const names = A.bindings.map((b) => ({ e: 'nn', t: 'r' })[b.name] ?? b.name)
  const map = renameSourceMap(A, names, { inputMap })
  assert.deepEqual(decode(map.mappings), [[[0, 0, 0, 0], [11, 0, 0, 11, 0], [14, 0, 0, 20, 1], [17, 0, 1, 2], [24, 0, 1, 9, 0], [27, 0, 1, 19, 1]]])
  assert.deepEqual(map.names, ['counter', 't'])
})

test('the CLI writes a map next to the output', async () => {
  const { execFileSync } = await import('node:child_process')
  const { mkdtempSync, writeFileSync } = await import('node:fs')
  const { tmpdir } = await import('node:os')
  const { join } = await import('node:path')
  const dir = mkdtempSync(join(tmpdir(), 'shibomi-test-'))
  const min = await esbuild.transform(original, { loader: 'js', format: 'esm', minify: true, sourcemap: 'external', sourcefile: 'app.js' })
  writeFileSync(join(dir, 'app.min.js'), min.code + '//# sourceMappingURL=app.min.js.map\n')
  writeFileSync(join(dir, 'app.min.js.map'), min.map)
  const bin = fileURLToPath(new URL('../bin/shibomi.mjs', import.meta.url))
  execFileSync(process.execPath, [bin, join(dir, 'app.min.js'), '-o', join(dir, 'out.js'), '--source-map', '--passes', '1'], { stdio: 'pipe' })
  const out = readFileSync(join(dir, 'out.js'), 'utf8')
  assert.match(out, /\/\/# sourceMappingURL=out\.js\.map\n?$/)
  const map = JSON.parse(readFileSync(join(dir, 'out.js.map'), 'utf8'))
  assert.equal(map.file, 'out.js')
  assert.deepEqual(map.sources, ['app.js'])
})
