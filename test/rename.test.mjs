import { test } from 'node:test'
import assert from 'node:assert/strict'
import { rename, analyze, emit, frequencyNames, sameProgram } from '../src/index.mjs'

// Long names so that the frequency start always renames them.
const runModule = async (code) => (await import('data:text/javascript,' + encodeURIComponent(code))).result
const runScript = (code) => new Function(code + '\n;return result')()

const cases = {
  'object shorthand': `const longName = 1; const other = { longName }; export const result = other.longName + Object.keys(other)[0]`,
  'shorthand pattern with default': `function f({ alpha = 2, beta }) { return alpha * 10 + beta } export const result = f({ beta: 3 })`,
  'export list keeps outside names': `const helperValue = 7; export { helperValue }; export const result = helperValue`,
  'export declaration is kept': `export const keepMe = 5; export function alsoKept() { return keepMe } export const result = alsoKept()`,
  'function name vs parameter': `function outerFn(outerFn) { return typeof outerFn } function second(x) { return outerFn(x) } export const result = second(1) + typeof outerFn`,
  'class private name vs variable': `const secretValue = 3; class Box { #secretValue = 4; get() { return this.#secretValue + secretValue } } export const result = new Box().get()`,
  'labels and catch': `let total = 0; outerLoop: for (let index = 0; index < 3; index++) { try { if (index == 1) throw index } catch (problem) { total += problem * 100; continue outerLoop } total += index } export const result = total`,
  'var hoisting in blocks': `function g() { { var hoisted = 1 } let later = hoisted + 1; return later } export const result = g()`,
  'direct eval keeps names': `function h() { const visibleName = 41; return eval('visibleName + 1') } export const result = h()`,
}

for (const [name, src] of Object.entries(cases)) {
  test(name, async () => {
    const A = analyze(src)
    const out = emit(A, frequencyNames(A))
    assert.ok(sameProgram(src, out, A.sourceType), 'independent check')
    assert.deepEqual(await runModule(out), await runModule(src))
  })
}

test('script: top-level names are kept', () => {
  const src = `var counterValue = 1; function bump(stepSize) { counterValue += stepSize; return counterValue } var result = bump(2)`
  const A = analyze(src)
  assert.equal(A.sourceType, 'script')
  assert.ok(A.bindings.filter((b) => b.fixed === 'script-global').length >= 3)
  const out = emit(A, frequencyNames(A))
  assert.match(out, /counterValue/)
  assert.doesNotMatch(out, /stepSize/)
  assert.equal(runScript(out), runScript(src))
})

test('with statement keeps names that it can see', () => {
  const src = `function w(objectArg) { var seen = 1; with (objectArg) { return seen + extra } } var result = w({ extra: 2 })`
  const A = analyze(src, { sourceType: 'script' })
  assert.ok(A.bindings.find((b) => b.name === 'seen').fixed)
})

test('the check catches a wrong shorthand rename', () => {
  assert.equal(sameProgram('function f({a=1}){return a}', 'function f({b=1}){return b}', 'script'), false)
  assert.equal(sameProgram('function f({a=1}){return a}', 'function f({a:b=1}){return b}', 'script'), true)
})

test('the check catches a name collision', () => {
  assert.equal(sameProgram('function f(a,b){return a+b}', 'function f(a,a2){return a+a2}', 'script'), true)
  assert.equal(sameProgram('function f(a){let b=1;return function(c){return a+b+c}}', 'function f(a){let b=1;return function(b){return a+b+b}}', 'script'), false)
})

test('rename never makes the file larger and is deterministic', async () => {
  const src = Array.from({ length: 30 }, (_, k) => `export function fn${k}(firstArgument, secondArgument) { const localSum = firstArgument + secondArgument * ${k}; return localSum > ${k} ? localSum : secondArgument }`).join('\n')
  const a = await rename(src, { maxPasses: 3 })
  const b = await rename(src, { maxPasses: 3 })
  assert.ok(a.report.output <= a.report.input)
  assert.equal(a.code, b.code)
  for (const s of a.report.starts) assert.equal(s.verified, true)
})

test('exported declarations are kept, their parameters are not', () => {
  const src = `export function exportedFn(paramOne, { inner }) { const localOne = paramOne + inner; return localOne }
export const { destA, destB: [destC, ...destRest] } = globalThis.source ?? { destB: [] }
export class ExportedClass { method(argOne) { return argOne } }`
  const A = analyze(src, { sourceType: 'module' })
  const fixed = Object.fromEntries(A.bindings.map((b) => [b.name, b.fixed]))
  for (const n of ['exportedFn', 'destA', 'destC', 'destRest', 'ExportedClass']) assert.equal(fixed[n], 'export-declaration', n)
  for (const n of ['paramOne', 'inner', 'localOne', 'argOne']) assert.equal(fixed[n], null, n)
})

test('the check catches a renamed exported declaration', () => {
  assert.equal(sameProgram('export function f(a){return a}', 'export function f(b){return b}', 'module'), true)
  assert.equal(sameProgram('export function f(a){return a}', 'export function g(a){return a}', 'module'), false)
  assert.equal(sameProgram('export const {a,b:[c]}=o', 'export const {a,b:[d]}=o', 'module'), false)
})

test('target both: neither gzip nor brotli grows, and the sizes are reported', async () => {
  const src = Array.from({ length: 30 }, (_, k) => `export function fn${k}(firstArgument, secondArgument) { const localSum = firstArgument + secondArgument * ${k}; return localSum > ${k} ? localSum : secondArgument }`).join('\n')
  const r = await rename(src, { target: 'both', maxPasses: 2 })
  assert.deepEqual(Object.keys(r.report.inputSizes).sort(), ['brotli', 'gzip'])
  for (const k of ['gzip', 'brotli']) assert.ok(r.report.outputSizes[k] <= r.report.inputSizes[k], k)
  assert.equal(r.report.output, r.report.outputSizes.gzip + r.report.outputSizes.brotli)
  await assert.rejects(rename(src, { target: 'zstd' }), /target must be one of/)
})
