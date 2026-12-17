#!/usr/bin/env node
// Runs apps built with and without shibomi in a real browser (Chrome or Chromium) and checks that they behave the
// same: node test/browser/run.mjs [--build-only]
//
// Each app is built with Vite several times: without shibomi, with the default options, with the JS search, and
// (when the Rust binary is there) with --shape and the Brotli target. Every build is served over HTTP, driven
// through the same steps, and the page's DOM after each step must match the build without shibomi. Errors on the
// page or in the console fail the test.
//
// The browser: CHROME_PATH if set, else the installed Google Chrome (playwright-core's `chrome` channel; GitHub's
// Ubuntu runners have it). playwright-core downloads no browser.
import { createServer } from 'node:http'
import { mkdtempSync, readFileSync, readdirSync, statSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { extname, join, normalize } from 'node:path'
import { fileURLToPath } from 'node:url'
import { gzipSync } from 'node:zlib'
import assert from 'node:assert/strict'
import { build } from 'vite'
import shibomi from '../../src/plugin.mjs'
import { findNative } from '../../src/binary.mjs'

const buildOnly = process.argv.includes('--build-only')
const here = fileURLToPath(new URL('.', import.meta.url))
const native = findNative()

const variants = {
  plain: null,
  default: { passes: 4 },
  js: { native: false, passes: 2, starts: ['frequency'] },
  ...(native ? { 'shape-brotli': { shape: true, target: 'brotli', passes: 4 } } : {}),
}
if (!native) console.warn('no shibomi-native binary: the shape and Brotli builds are skipped')

const apps = {
  'fixture-app': async (page) => {
    await page.waitForFunction(() => document.getElementById('out').textContent !== 'running')
    return [await page.textContent('#out')]
  },
  'react-app': async (page) => {
    const snap = async () => page.evaluate(() => `${document.title}\n${document.getElementById('root').innerHTML}`)
    const shots = []
    await page.waitForSelector('#count')
    shots.push(await snap())
    for (let i = 0; i < 3; i++) await page.click('#inc')
    await page.click('#dec')
    await page.waitForFunction(() => document.title === 'count 2')
    shots.push(await snap())
    for (const word of ['banana', 'apple', 'cherry']) { await page.fill('#text', word); await page.click('#add button[type=submit]') }
    await page.click('li[data-id="1"] .toggle')
    await page.click('li[data-id="3"] .toggle')
    shots.push(await snap())
    await page.click('#reverse')
    await page.click('#theme')
    shots.push(await snap())
    await page.fill('#filter', 'an')
    await page.waitForFunction(() => document.querySelectorAll('#items li').length === 1 && document.getElementById('items').getAttribute('aria-busy') === 'false')
    shots.push(await snap())
    await page.fill('#filter', '')
    await page.click('#details')
    await page.waitForSelector('#detail')
    shots.push(await snap())
    await page.click('li[data-id="2"] .remove')
    await page.click('#details')
    shots.push(await snap())
    shots.push(String(await page.evaluate(() => document.activeElement?.id)))
    return shots
  },
}

const jsFiles = (dir) => readdirSync(dir, { recursive: true }).filter((f) => /\.m?js$/.test(f)).sort()
const gz = (dir) => jsFiles(dir).reduce((s, f) => s + gzipSync(readFileSync(join(dir, f)), { level: 6 }).length, 0)

const builds = {}
for (const app of Object.keys(apps)) {
  builds[app] = {}
  for (const [variant, options] of Object.entries(variants)) {
    const outDir = mkdtempSync(join(tmpdir(), `shibomi-browser-${app}-${variant}-`))
    await build({
      root: join(here, app), base: './', logLevel: 'error', configFile: false,
      plugins: options ? [shibomi({ cache: false, log: false, ...options })] : [],
      build: { outDir, emptyOutDir: true, sourcemap: false },
    })
    builds[app][variant] = outDir
    console.log(`${app} ${variant}: ${jsFiles(outDir).length} JS files, gzip ${gz(outDir)} B`)
  }
  const plainCode = jsFiles(builds[app].plain).map((f) => readFileSync(join(builds[app].plain, f), 'utf8')).join('\n')
  for (const variant of Object.keys(variants).filter((v) => v !== 'plain')) {
    const code = jsFiles(builds[app][variant]).map((f) => readFileSync(join(builds[app][variant], f), 'utf8')).join('\n')
    assert.notEqual(code, plainCode, `${app} ${variant}: shibomi changed nothing, so the test would prove nothing`)
  }
}
if (buildOnly) process.exit(0)

const types = { '.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.css': 'text/css' }
function serve(dir) {
  const server = createServer((req, res) => {
    const path = normalize(decodeURIComponent(new URL(req.url, 'http://x').pathname)).replace(/^([/\\])+/, '')
    let file = join(dir, path)
    if (!file.startsWith(dir)) { res.writeHead(403); res.end(); return }
    try { if (statSync(file).isDirectory()) file = join(file, 'index.html') } catch {}
    try { const body = readFileSync(file); res.writeHead(200, { 'content-type': types[extname(file)] ?? 'application/octet-stream' }); res.end(body) } catch { res.writeHead(404); res.end() }
  })
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve(server)))
}

const { chromium } = await import('playwright-core')
const browser = await chromium.launch(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' })
console.log(`browser: ${browser.browserType().name()} ${browser.version()}`)
let failed = 0
try {
  for (const [app, drive] of Object.entries(apps)) {
    const results = {}
    for (const variant of Object.keys(variants)) {
      const server = await serve(builds[app][variant])
      const page = await browser.newPage()
      const errors = []
      page.on('pageerror', (e) => errors.push(`page error: ${e.message}`))
      page.on('console', (m) => { if (m.type() === 'error') errors.push(`console error: ${m.text()}`) })
      page.on('response', (r) => { if (r.status() >= 400) errors.push(`HTTP ${r.status()} for ${r.url()}`) })
      try {
        await page.goto(`http://127.0.0.1:${server.address().port}/index.html`)
        results[variant] = await drive(page)
      } catch (e) {
        errors.push(`driving the page failed: ${e.message}`)
      } finally {
        await page.close()
        server.close()
      }
      if (errors.length) { failed++; console.error(`FAIL ${app} ${variant}:\n  ${errors.join('\n  ')}`); continue }
      if (variant === 'plain') continue
      try {
        assert.deepEqual(results[variant], results.plain)
        console.log(`ok ${app} ${variant}: ${results[variant].length} snapshots match the build without shibomi`)
      } catch (e) {
        failed++
        console.error(`FAIL ${app} ${variant}: differs from the build without shibomi\n${e.message}`)
      }
    }
  }
} finally {
  await browser.close()
}
if (failed) process.exit(1)
