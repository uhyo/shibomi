import { test } from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync, readFileSync, readdirSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import * as espree from 'espree'
import { TraceMap, originalPositionFor, sourceContentFor } from '@jridgewell/trace-mapping'
import shibomi from '../src/plugin.mjs'

const fixture = fileURLToPath(new URL('./fixtures/app/', import.meta.url))
const input = join(fixture, 'main.js')
const plugin = () => shibomi({ cache: false, log: false, starts: ['frequency'], passes: 2 })

const builders = {
  async rolldown(out, plugins, sourcemap = true) {
    const { build } = await import('rolldown')
    await build({ input, plugins, logLevel: 'silent', output: { dir: out, format: 'es', minify: true, sourcemap } })
  },
  async rollup(out, plugins, sourcemap = true) {
    const { rollup } = await import('rollup')
    const terser = (await import('@rollup/plugin-terser')).default
    const b = await rollup({ input, onwarn() {} })
    await b.write({ dir: out, format: 'es', sourcemap, plugins: [terser(), ...plugins] })
    await b.close()
  },
  async vite(out, plugins, sourcemap = true) {
    const { build } = await import('vite')
    await build({ root: fixture, logLevel: 'silent', configFile: false, plugins, build: { outDir: out, sourcemap, lib: { entry: input, formats: ['es'], fileName: 'main' }, minify: true } })
  },
}

const jsFiles = (dir) => readdirSync(dir, { recursive: true }).filter((f) => /\.m?js$/.test(f)).sort()
const tokens = (code) => espree.tokenize(code, { ecmaVersion: 'latest', sourceType: 'module', range: true, loc: true })
const entryOf = (dir) => jsFiles(dir).find((f) => /^main\.m?js$/.test(f))

for (const [name, buildWith] of Object.entries(builders)) {
  test(`${name}: renames chunks, keeps behavior and source maps`, async () => {
    const base = mkdtempSync(join(tmpdir(), `shibomi-${name}-base-`)), out = mkdtempSync(join(tmpdir(), `shibomi-${name}-`))
    await buildWith(base, [])
    await buildWith(out, [plugin()])
    const run = async (dir) => (await import(pathToFileURL(join(dir, entryOf(dir))).href)).run()
    assert.equal(await run(out), await run(base))
    assert.equal(await run(out), 'total=20 / 10+0,10+1,11+2,13+3,16+4 (total=10) / n=8 mean=3.88 median=3.5 mode=1 sd=2.57 / AAAA,EAAE;;AACA')
    const files = jsFiles(out)
    assert.deepEqual(files, jsFiles(base), 'same file names')
    let changed = 0, positions = 0, names = 0
    for (const f of files) {
      const a = readFileSync(join(base, f), 'utf8'), b = readFileSync(join(out, f), 'utf8')
      if (a !== b) changed++
      const TA = new TraceMap(readFileSync(join(base, f + '.map'), 'utf8')), TB = new TraceMap(readFileSync(join(out, f + '.map'), 'utf8'))
      const ta = tokens(a), tb = tokens(b)
      // Renaming adds `:x` / ` as x` after shorthand properties and import/export specifiers; skip those.
      let j = 0
      for (let i = 0; i < ta.length; i++, j++) {
        const x = ta[i], y = tb[j]
        assert.equal(y.type, x.type)
        const p = originalPositionFor(TA, { line: x.loc.start.line, column: x.loc.start.column })
        const q = originalPositionFor(TB, { line: y.loc.start.line, column: y.loc.start.column })
        assert.deepEqual([q.source, q.line, q.column], [p.source, p.line, p.column], `${f}: ${x.value} -> ${y.value}`)
        positions++
        if (y.type === 'Identifier' && x.value !== y.value && q.name) {
          const line = sourceContentFor(TB, q.source).split('\n')[q.line - 1]
          assert.ok(line.slice(q.column).startsWith(q.name), `${q.name} is written at ${q.source}:${q.line}:${q.column}`)
          names++
        }
        const nx = ta[i + 1], ny = tb[j + 1]
        if (ny && (ny.value === ':' || ny.value === 'as') && (!nx || nx.value !== ny.value)) j += 2
      }
      assert.equal(j, tb.length)
    }
    assert.ok(changed > 0, 'some chunk was renamed')
    assert.ok(positions > 100 && names > 5, `${positions} positions, ${names} names checked`)
  })
}

test('rolldown: inline source maps are rewritten in place', async () => {
  const out = mkdtempSync(join(tmpdir(), 'shibomi-inline-'))
  await builders.rolldown(out, [plugin()], 'inline')
  const code = readFileSync(join(out, entryOf(out)), 'utf8')
  const m = /\/\/# sourceMappingURL=data:application\/json;charset=utf-8;base64,(\S+)\s*$/.exec(code)
  assert.ok(m, 'has an inline map')
  const T = new TraceMap(Buffer.from(m[1], 'base64').toString('utf8'))
  const mapped = tokens(code).filter((t) => t.type === 'Identifier').map((t) => originalPositionFor(T, { line: t.loc.start.line, column: t.loc.start.column }))
  assert.ok(mapped.some((p) => p.source?.endsWith('main.js')), 'identifiers map back to main.js')
  assert.ok(mapped.some((p) => p.name), 'names are kept')
  assert.equal((await import(pathToFileURL(join(out, entryOf(out))).href).then((m) => m.run())), 'total=20 / 10+0,10+1,11+2,13+3,16+4 (total=10) / n=8 mean=3.88 median=3.5 mode=1 sd=2.57 / AAAA,EAAE;;AACA')
})

test('the cache gives the same output', async () => {
  const cache = mkdtempSync(join(tmpdir(), 'shibomi-cache-'))
  const a = mkdtempSync(join(tmpdir(), 'shibomi-c1-')), b = mkdtempSync(join(tmpdir(), 'shibomi-c2-'))
  await builders.rolldown(a, [shibomi({ cache, log: false, starts: ['frequency'], passes: 2 })])
  assert.ok(readdirSync(cache).length > 0)
  await builders.rolldown(b, [shibomi({ cache, log: false, starts: ['frequency'], passes: 2 })])
  for (const f of jsFiles(a)) assert.equal(readFileSync(join(b, f), 'utf8'), readFileSync(join(a, f), 'utf8'))
})
