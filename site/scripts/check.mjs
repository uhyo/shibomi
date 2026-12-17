// Checks the built site in site/out/: every link to a page of the site leads to a page that exists, every #anchor to a
// heading that exists, and every link to a file of the repository on GitHub to a file that exists here.
// Run after `npm run build`, with the same SITE_BASE.
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'

const base = process.env.SITE_BASE ?? '/'
const out = fileURLToPath(new URL('../out/', import.meta.url))
const root = fileURLToPath(new URL('../../', import.meta.url))
const repoBlob = /^https:\/\/github\.com\/uhyo\/shibomi\/(?:blob|tree)\/master\/([^#]*)/

const htmlFiles = (dir) => readdirSync(dir).flatMap((f) => {
  const p = join(dir, f)
  return statSync(p).isDirectory() ? htmlFiles(p) : p.endsWith('.html') ? [p] : []
})
const pages = new Map(htmlFiles(out).map((f) => {
  const html = readFileSync(f, 'utf8')
  const path = base + relative(out, f).replace(/index\.html$/, '')
  return [path, { file: f, html, ids: new Set([...html.matchAll(/\sid="([^"]+)"/g)].map((m) => m[1])) }]
}))

const problems = []
for (const [path, page] of pages) {
  for (const [, raw] of page.html.matchAll(/\shref="([^"]+)"/g)) {
    const href = raw.replace(/&amp;/g, '&')
    const [target, hash] = href.split('#')
    if (target === '' && hash !== undefined) {
      if (!page.ids.has(hash)) problems.push(`${path}: no heading #${hash}`)
    } else if (target.startsWith(base)) {
      const linked = pages.get(target)
      if (linked) { if (hash && !linked.ids.has(hash)) problems.push(`${path}: ${target} has no heading #${hash}`) }
      else if (!existsSync(join(out, target.slice(base.length)))) problems.push(`${path}: no page or file ${target}`)
    } else if (repoBlob.test(target)) {
      const file = repoBlob.exec(target)[1]
      if (!existsSync(join(root, file))) problems.push(`${path}: ${file} is not in the repository`)
    } else if (!/^https?:\/\//.test(target)) problems.push(`${path}: unexpected link ${href}`)
  }
}
if (problems.length) {
  console.error(problems.join('\n'))
  process.exit(1)
}
console.log(`${pages.size} pages, all links lead somewhere`)
