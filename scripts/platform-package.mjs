#!/usr/bin/env node
// Makes the npm package for one prebuilt binary: node scripts/platform-package.mjs <rust-target> <binary> <out-dir>
// The version is the main package's. The directory can then be published or packed with npm.
import { chmodSync, copyFileSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { platforms, binaryName } from '../src/platforms.mjs'

const [rustTarget, binary, outDir] = process.argv.slice(2)
const p = platforms.find((x) => x.rust === rustTarget)
if (!p || !binary || !outDir) {
  console.error(`usage: platform-package.mjs <${platforms.map((x) => x.rust).join('|')}> <binary> <out-dir>`)
  process.exit(2)
}
const main = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'))
mkdirSync(outDir, { recursive: true })
const file = binaryName(p.os)
copyFileSync(binary, join(outDir, file))
chmodSync(join(outDir, file), 0o755)
const pkg = {
  name: p.pkg,
  version: main.version,
  description: `The ${p.os}-${p.cpu} binary of shibomi's Rust search. Installed by shibomi; not meant to be used directly.`,
  ...(main.license ? { license: main.license } : {}),
  repository: main.repository,
  os: [p.os],
  cpu: [p.cpu],
  files: [file],
  preferUnplugged: true,
}
if (main.license) copyFileSync(new URL('../LICENSE', import.meta.url), join(outDir, 'LICENSE'))
writeFileSync(join(outDir, 'package.json'), JSON.stringify(pkg, null, 2) + '\n')
writeFileSync(join(outDir, 'README.md'), `# ${p.pkg}\n\nThe ${p.os}-${p.cpu} binary of [shibomi](https://github.com/uhyo/shibomi)'s Rust search (Rust target \`${p.rust}\`).\nnpm installs it together with \`shibomi\` on matching machines; install \`shibomi\` instead of this package.\n`)
console.log(`${p.pkg}@${main.version} in ${outDir}`)
