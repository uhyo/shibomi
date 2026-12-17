import { test } from 'node:test'
import assert from 'node:assert/strict'
import { existsSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import * as espree from 'espree'
import { TraceMap, originalPositionFor } from '@jridgewell/trace-mapping'
import { findSites, findLists, applyShape, sameShape, shape, rename, shapeSourceMap } from '../src/index.mjs'

const NATIVE = fileURLToPath(new URL('../native/target/release/shibomi-native', import.meta.url))

test('the check accepts each allowed change and refuses look-alikes', () => {
  const cases = [
    ['function f(a){return a===1}', 'function f(a){return 1===a}', 'module', true],
    ['function f(a,b){return a===b}', 'function f(a,b){return b===a}', 'module', true],
    ['function f(){return g()===h()}', 'function f(){return h()===g()}', 'module', false],
    ['let a=1,b=2;export const c=a===b', 'let a=1,b=2;export const c=b===a', 'module', false], // TDZ reads
    ['export const c=x<1', 'export const c=1>x', 'module', true],
    ['export const c=x<y', 'export const c=y>x', 'module', false], // which side is converted first
    ['export const c=x*2', 'export const c=2*x', 'module', true],
    ['export const c=x+2', 'export const c=2+x', 'module', false],
    ['function f(a,b){return a===1||b===2||g()}', 'function f(a,b){return b===2||a===1||g()}', 'module', true],
    ['function f(a,b){return a===1||g()||b===2}', 'function f(a,b){return b===2||g()||a===1}', 'module', false],
    ['function f(a,b){return a==1||b==2}', 'function f(a,b){return b==2||a==1}', 'module', false], // may call valueOf
    ['function f(a,b){return a==null||b==null}', 'function f(a,b){return b==null||a==null}', 'module', true],
    ['function f(a){return a===1?2:3}', 'function f(a){return a!==1?3:2}', 'module', true],
    ['function f(a){return a===1?2:3}', 'function f(a){return 1!==a?3:2}', 'module', true],
    ['function f(a){return a===1?2:3}', 'function f(a){return a===1?3:2}', 'module', false],
    ['function a(){}function b(){}export{a,b}', 'function b(){}function a(){}export{a,b}', 'module', true],
    ['function a(){}function b(){}', 'function b(){}function a(){}', 'script', false], // global object property order
    ['function g(){function a(){}function b(){}return a}', 'function g(){function b(){}function a(){}return a}', 'script', true],
    ['if(x){function a(){}function b(){}}', 'if(x){function b(){}function a(){}}', 'script', false], // Annex B
    ['function g(){function a(){return 1}function a(){return 2}x()}', 'function g(){function a(){return 2}function a(){return 1}x()}', 'script', false],
    ['function g(){"use strict";function a(){}}', 'function g(){function a(){}"use strict"}', 'script', false],
    ['export const s="a"', "export const s='a'", 'module', true],
    ['function f(a=b,b){return a===b}', 'function f(a=b,b){return b===a}', 'module', true],
    ['function f(a=b===c,b,c){}', 'function f(a=c===b,b,c){}', 'module', false], // parameters in their TDZ
    ['function f(a){with(a){return b===c}}', 'function f(a){with(a){return c===b}}', 'script', false],
    ['var a,b;x(a===b)', 'var a,b;x(b===a)', 'script', true],
    ['x(a===b)', 'x(b===a)', 'script', false], // undeclared globals may throw
    ['function f(a){return a.b===1}', 'function f(a){return 1===a.b}', 'module', true],
    ['function f(a){return a.b===a.c}', 'function f(a){return a.c===a.b}', 'module', false], // getters
  ]
  for (const [a, b, st, want] of cases) assert.equal(sameShape(a, b, st), want, `${a} -> ${b}`)
})

test('sites never run into their neighbours', () => {
  const code = 'export function f(r,t){return--r>0&&t}'
  for (const s of findSites(code)) for (const alt of s.alts) {
    const out = code.slice(0, s.start) + alt + code.slice(s.end)
    assert.ok(sameShape(code, out, 'module'), out)
  }
})

test('every site alternative and list order passes the check', () => {
  const code = 'export function a(x,y){return x===1||y!==2?typeof x=="string"?x*2:y<3:null}function b(){return 1}' +
    'function c(q){function d(){return q}function e(){return d}return e()}export{b,c};export const k=a(1,2)===b()'
  const sites = findSites(code), lists = findLists(code)
  assert.ok(sites.length >= 3)
  assert.equal(lists.length, 2)
  sites.forEach((s, i) => s.alts.forEach((_, k) => {
    const ch = sites.map((_, j) => (j === i ? k + 1 : 0))
    const out = applyShape(code, sites, [], ch).code
    assert.ok(sameShape(code, out, 'module'), out)
  }))
  // swap the first two movable functions of every list
  const orders = lists.map((l) => {
    const o = l.items.map((_, k) => k), m = o.filter((k) => l.items[k].movable)
    o[m[0]] = m[1]; o[m[1]] = m[0]
    return o
  })
  const { code: out } = applyShape(code, sites, lists, sites.map(() => 0), orders)
  assert.notEqual(out, code)
  assert.ok(sameShape(code, out, 'module'), out)
})

test('a shaped file maps back to where each piece came from', () => {
  const code = 'function alpha(){return "A"}\nfunction beta(x){return x===1}\nexport{alpha,beta}'
  const sites = findSites(code, { kinds: ['eq'] }), lists = findLists(code)
  const { code: out, segments } = applyShape(code, sites, lists, sites.map(() => 1), [[1, 0, 2]])
  assert.ok(out.startsWith('function beta(x){return 1===x}\nfunction alpha'), out)
  const map = new TraceMap(shapeSourceMap(code, out, segments, { source: 'in.js' }))
  const lineCol = (s, p) => { const before = s.slice(0, p).split('\n'); return { line: before.length, column: before[before.length - 1].length } }
  for (const t of espree.tokenize(out, { ecmaVersion: 'latest', sourceType: 'module', range: true })) {
    const o = originalPositionFor(map, lineCol(out, t.range[0]))
    assert.equal(o.source, 'in.js')
    const back = code.split('\n')[o.line - 1].slice(o.column)
    assert.ok(back.startsWith(t.value), `${t.value} mapped to ${JSON.stringify(back.slice(0, 10))}`)
  }
})

test('shape() takes given choices, checks them, and keeps the input when they fail', async () => {
  const code = 'function a(x){return x===1}function b(){return 2}export{a,b}'
  const sites = findSites(code), lists = findLists(code)
  assert.ok(sameShape(code, applyShape(code, sites, lists, sites.map(() => 0), [[1, 0, 2]]).code, 'module'))
  // this file is too small to gain anything, so it stays as it is
  const r = await shape(code, { given: { choices: sites.map(() => 0), orders: [[1, 0, 2]] } })
  assert.equal(r.code, code)
  assert.equal(r.report.kept, 'not smaller')
  // an order that is not a permutation is refused
  const bad = await shape(code, { given: { choices: sites.map(() => 0), orders: [[0, 0, 2]] } })
  assert.equal(bad.code, code)
  assert.equal(bad.report.kept, 'bad order')
  assert.equal(lists.length, 1)
})

test('rename with shape: native search, both checks, chained source map', { skip: !existsSync(NATIVE) && 'native build missing' }, async () => {
  const fns = Array.from({ length: 12 }, (_, i) => `function f${i}(a,b){if(a===${i % 3}||b===null)return a*2;return f${(i + 5) % 12}(b,a)+"${'xyzw'[i % 4]}"}`)
  const code = fns.join('') + 'export{' + fns.map((_, i) => 'f' + i).join(',') + '}'
  const r = await rename(code, { native: NATIVE, shape: true, sourceMap: true, source: 'in.js' })
  assert.ok(r.report.output <= r.report.input)
  const mod = await import('data:text/javascript,' + encodeURIComponent(r.code))
  const ref = await import('data:text/javascript,' + encodeURIComponent(code))
  for (let i = 0; i < 12; i++) assert.equal(mod['f' + i](i % 3, 4), ref['f' + i](i % 3, 4))
  assert.equal(r.map.sources[0], 'in.js')
  // the shape can be replayed without a search
  const again = await rename(code, { native: NATIVE, shape: true, shapeChoices: r.shape, names: r.names })
  assert.equal(again.code, r.code)
})

test('native search for brotli and both: same behavior, and no target size grows', { skip: !existsSync(NATIVE) && 'native build missing' }, async () => {
  const fns = Array.from({ length: 12 }, (_, i) => `function f${i}(a,b){if(a===${i % 3}||b===null)return a*2;return f${(i + 5) % 12}(b,a)+"${'xyzw'[i % 4]}"}`)
  const code = fns.join('') + 'export{' + fns.map((_, i) => 'f' + i).join(',') + '}'
  const ref = await import('data:text/javascript,' + encodeURIComponent(code))
  for (const target of ['brotli', 'both']) {
    const r = await rename(code, { native: NATIVE, target, shape: true })
    for (const k of Object.keys(r.report.inputSizes)) assert.ok(r.report.outputSizes[k] <= r.report.inputSizes[k], `${target} ${k}`)
    const mod = await import('data:text/javascript,' + encodeURIComponent(r.code + '//' + target))
    for (let i = 0; i < 12; i++) assert.equal(mod['f' + i](i % 3, 4), ref['f' + i](i % 3, 4))
  }
})
