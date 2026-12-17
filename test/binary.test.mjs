import { test } from 'node:test'
import assert from 'node:assert/strict'
import { platforms, currentPlatform, binaryName } from '../src/platforms.mjs'
import { findNative, resolveNative } from '../src/binary.mjs'
import { rename } from '../src/index.mjs'

const withEnv = (value, f) => {
  const old = process.env.SHIBOMI_NATIVE
  if (value === undefined) delete process.env.SHIBOMI_NATIVE; else process.env.SHIBOMI_NATIVE = value
  try { return f() } finally { if (old === undefined) delete process.env.SHIBOMI_NATIVE; else process.env.SHIBOMI_NATIVE = old }
}

test('platform table: one package per os and cpu, names match', () => {
  const keys = platforms.map((p) => `${p.os}-${p.cpu}`)
  assert.equal(new Set(keys).size, keys.length)
  for (const p of platforms) assert.equal(p.pkg, `@shibomi/${p.os}-${p.cpu}`)
  assert.equal(currentPlatform('linux', 'x64').rust, 'x86_64-unknown-linux-musl')
  assert.equal(currentPlatform('freebsd', 'x64'), undefined)
  assert.equal(binaryName('win32'), 'shibomi-native.exe')
})

test('SHIBOMI_NATIVE overrides the search for a binary', () => {
  withEnv('/some/where/shibomi-native', () => assert.equal(findNative(), '/some/where/shibomi-native'))
  withEnv('0', () => assert.equal(findNative(), null))
  withEnv('', () => assert.equal(findNative(), null))
})

test('resolveNative: off, paths, and auto with options that need the JS search', () => {
  assert.equal(resolveNative(undefined), undefined)
  assert.equal(resolveNative(false), undefined)
  assert.equal(resolveNative('off'), undefined)
  assert.equal(resolveNative('/x/shibomi-native'), '/x/shibomi-native')
  withEnv('/x/bin', () => {
    assert.equal(resolveNative('auto'), '/x/bin')
    assert.equal(resolveNative(true), '/x/bin')
    assert.equal(resolveNative('auto', { seconds: 5 }), undefined)
    assert.equal(resolveNative('auto', { starts: ['input', 'terser'] }), undefined)
  })
  withEnv('0', () => assert.equal(resolveNative('auto'), undefined))
})

test('rename with native auto and no binary falls back to the JS search', async () => {
  const code = 'export function f(a,b){return a+b+a*b}'
  const r = await withEnv('0', () => rename(code, { native: 'auto', maxPasses: 1, starts: ['input'] }))
  assert.equal(r.report.engine, 'js')
})
