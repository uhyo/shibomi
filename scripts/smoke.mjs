#!/usr/bin/env node
// Installs shibomi the way users get it and runs it: node scripts/smoke.mjs [platform-package-dir]
// Packs this repository (and the platform package made by platform-package.mjs, if given), installs the tarballs
// into an empty project, and checks that the CLI and the plugin entry load, that the search runs in Rust when the
// platform package is there (in JS when it is not), and that the renamed program prints the same as the input.
import { execFileSync, spawnSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import assert from 'node:assert/strict'

const root = fileURLToPath(new URL('..', import.meta.url))
const platformDir = process.argv[2]
const win = process.platform === 'win32'
const npm = (args, cwd) => execFileSync(win ? 'npm.cmd' : 'npm', args, { cwd, encoding: 'utf8', shell: win, stdio: ['ignore', 'pipe', 'inherit'] })

const work = mkdtempSync(join(tmpdir(), 'shibomi-smoke-'))
const pack = (dir) => join(work, JSON.parse(npm(['pack', '--json', '--pack-destination', work], dir))[0].filename)
const tarballs = [pack(root), ...(platformDir ? [pack(platformDir)] : [])]
const app = join(work, 'app')
mkdirSync(app)
writeFileSync(join(app, 'package.json'), JSON.stringify({ name: 'smoke', private: true, type: 'module' }))
npm(['install', '--no-audit', '--no-fund', ...tarballs], app)

// A small program that prints what it computes, so input and output can be compared by running them.
const input = 'function t(e,n){let r=[];for(let o=0;o<e.length;o++){let l=e[o];n(l,o)&&r.push(l)}return r}function u(e,n){let r=0;for(let o of e)r+=n(o);return r}function c(e){return t(e,(n,r)=>r%2===0)}console.log(JSON.stringify([c([5,6,7,8,9]),u([1,2,3],e=>e*e),t("abcdef".split(""),(e,n)=>n>2).join("")]));\n'
writeFileSync(join(app, 'in.js'), input)
const env = { ...process.env }
delete env.SHIBOMI_NATIVE
const node = (args) => {
  const r = spawnSync(process.execPath, args, { cwd: app, env, encoding: 'utf8' })
  if (r.status !== 0) throw new Error(`node ${args.join(' ')} failed:\n${r.stderr}`)
  return r
}
const cli = join(app, 'node_modules', 'shibomi', 'bin', 'shibomi.mjs')
const r = node([cli, 'in.js', '-o', 'out.js', '--passes', '2', '--source-type', 'script'])
console.log(r.stderr.trim())
const engine = platformDir ? 'native' : 'js'
assert.match(r.stderr, new RegExp(`search: ${engine}`), `expected the search to run in ${engine}`)
assert.equal(node(['out.js']).stdout, node(['in.js']).stdout)
assert.ok(readFileSync(join(app, 'out.js'), 'utf8').length > 0)

// The library and the plugin load from the installed package and agree on where the search runs.
writeFileSync(join(app, 'lib.mjs'), `
  import { findNative, rename } from 'shibomi'
  import shibomi from 'shibomi/plugin'
  const r = await rename(${JSON.stringify(input)}, { native: 'auto', maxPasses: 1, sourceType: 'script' })
  console.log(JSON.stringify({ found: findNative() !== null, engine: r.report.engine, plugin: shibomi().name }))
`)
const lib = node(['lib.mjs'])
assert.deepEqual(JSON.parse(lib.stdout), { found: !!platformDir, engine, plugin: 'shibomi' })
console.log(`smoke test passed (${engine})`)
