// Builds the documentation site from the Markdown files of docs/ into site/out/, one file to a page, so the site
// and the files GitHub shows never disagree. A file of docs/ that no page lists fails the build. A link to another
// file of docs/ goes to its page; a link to any other file of the repository goes to that file on GitHub.
// SITE_BASE is the path the site is served under (GitHub Pages: /shibomi/); it defaults to /.
import { copyFile, mkdir, readdir, readFile, rm, writeFile } from 'node:fs/promises'
import { posix } from 'node:path'
import GithubSlugger from 'github-slugger'
import { Marked } from 'marked'
import { createHighlighter } from 'shiki'

const repo = 'https://github.com/uhyo/shibomi'
const base = process.env.SITE_BASE ?? '/'
const siteUrl = new URL(base, process.env.SITE_ORIGIN ?? 'https://uhyo.github.io').href
const docs = new URL('../../docs/', import.meta.url)
const out = new URL('../out/', import.meta.url)

/** The pages, in the order of the navigation. `file` is in docs/. */
export const layout = [
  { slug: '', title: 'Usage', file: 'README.md' },
  { slug: 'how-it-works', title: 'How it works', file: 'how-it-works.md' },
]

const langs = ['js', 'sh', 'json', 'text']
const escape = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;')
const plain = (s) => s.replace(/`/g, '').replace(/\[([^\]]*)\]\([^)]*\)/g, '$1').replace(/\*\*?/g, '')

const files = (await readdir(docs)).filter((f) => f.endsWith('.md'))
const unplaced = files.filter((f) => !layout.some((p) => p.file === f))
if (unplaced.length) throw new Error(`Files of docs/ on no page (add them to layout in site/scripts/build.mjs): ${unplaced.join(', ')}`)

const pages = await Promise.all(layout.map(async (p) => ({ ...p, markdown: await readFile(new URL(p.file, docs), 'utf8') })))
const pageOfFile = new Map(pages.map((p) => [p.file, p]))
const href = (slug, hash = '') => `${base}${slug ? slug + '/' : ''}${hash}`
const highlighter = await createHighlighter({ themes: ['github-light', 'github-dark'], langs })

function render(page) {
  const slugger = new GithubSlugger()
  const toc = []
  let title, description
  const marked = new Marked({
    gfm: true,
    renderer: {
      heading({ tokens, depth, text }) {
        const id = slugger.slug(plain(text))
        if (depth === 1) { title = plain(text); return `<h1>${this.parser.parseInline(tokens)}</h1>\n` }
        if (depth === 2) toc.push({ id, text: plain(text) })
        return `<h${depth} id="${id}"><a class="anchor" href="#${id}" aria-label="Link to this section">#</a>${this.parser.parseInline(tokens)}</h${depth}>\n`
      },
      paragraph({ tokens, text }) {
        // The first paragraph is the page's description for search engines and link previews.
        description ??= plain(text).replace(/\s+/g, ' ')
        return false
      },
      code({ text, lang }) {
        const l = (lang ?? '').split(/\s/)[0]
        return highlighter.codeToHtml(text, {
          lang: langs.includes(l) ? l : 'text',
          themes: { light: 'github-light', dark: 'github-dark' },
          defaultColor: false,
        })
      },
      link({ href: target, title: linkTitle, tokens }) {
        let url = target
        if (!/^[a-z]+:/i.test(target) && !target.startsWith('#')) {
          const [path, hash = ''] = target.split('#')
          const resolved = posix.normalize(posix.join('docs', path))
          const other = resolved.startsWith('docs/') && pageOfFile.get(resolved.slice(5))
          if (other) url = href(other.slug, hash && '#' + hash)
          else if (resolved.startsWith('..')) throw new Error(`${page.file}: link outside the repository: ${target}`)
          else url = `${repo}/${resolved.endsWith('/') ? 'tree' : 'blob'}/master/${resolved}${hash && '#' + hash}`
        }
        const external = /^https?:/.test(url) && !url.startsWith(siteUrl)
        return `<a href="${escape(url)}"${linkTitle ? ` title="${escape(linkTitle)}"` : ''}${external ? ' rel="noopener"' : ''}>${this.parser.parseInline(tokens)}</a>`
      },
    },
  })
  // Wide tables scroll on their own instead of widening the page.
  const body = marked.parse(page.markdown).replace(/<table>/g, '<div class="table"><table>').replace(/<\/table>/g, '</table></div>')
  if (!title) throw new Error(`${page.file} has no # heading`)
  return { body, toc, title, description }
}

const nav = (current) => pages.map((p) => `<a href="${href(p.slug)}"${p === current ? ' aria-current="page"' : ''}>${escape(p.title)}</a>`).join('')

const pageTitle = (page) => page.slug ? `${page.title} · shibomi` : 'shibomi: smaller gzip and Brotli by renaming variables'

const documentOf = (page, { body, toc, description }) => `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${escape(pageTitle(page))}</title>
<meta name="description" content="${escape(description)}">
<link rel="canonical" href="${escape(siteUrl + (page.slug ? page.slug + '/' : ''))}">
<meta property="og:type" content="website">
<meta property="og:site_name" content="shibomi">
<meta property="og:title" content="${escape(pageTitle(page))}">
<meta property="og:description" content="${escape(description)}">
<meta property="og:url" content="${escape(siteUrl + (page.slug ? page.slug + '/' : ''))}">
<meta name="twitter:card" content="summary">
<link rel="icon" href="${base}favicon.svg" type="image/svg+xml">
<link rel="stylesheet" href="${base}style.css">
</head>
<body>
<header class="top">
  <a class="brand" href="${href('')}">shibomi</a>
  <nav>${nav(page)}<a href="${repo}" rel="noopener">GitHub</a></nav>
</header>
<div class="page">
<aside class="toc" aria-label="On this page">
  <p>On this page</p>
  <ul>${toc.map((t) => `<li><a href="#${t.id}">${escape(t.text)}</a></li>`).join('')}</ul>
</aside>
<main>
${body}
</main>
</div>
<footer>
  <p>shibomi is MIT licensed. <a href="${repo}" rel="noopener">Source on GitHub</a>${page.slug ? '' : ` · Next: <a href="${href('how-it-works')}">How it works</a>`}</p>
</footer>
</body>
</html>
`

await rm(out, { recursive: true, force: true })
await mkdir(out, { recursive: true })
for (const page of pages) {
  const dir = new URL(page.slug ? `${page.slug}/` : './', out)
  await mkdir(dir, { recursive: true })
  await writeFile(new URL('index.html', dir), documentOf(page, render(page)))
}
for (const f of ['style.css', 'favicon.svg']) await copyFile(new URL(`../public/${f}`, import.meta.url), new URL(f, out))
// Pages served from a project site do not need Jekyll; without this file, GitHub would skip files that start with _.
await writeFile(new URL('.nojekyll', out), '')
console.log(`Wrote ${pages.length} pages to site/out/ for ${siteUrl}`)
