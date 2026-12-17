#!/usr/bin/env node
// Run by the release workflow before publishing: node scripts/release-prepare.mjs <tag>
// Checks that the tag is v<version of package.json> and lists every platform package, at this version, in
// optionalDependencies, so that npm installs the matching binary with shibomi. The change is not committed:
// in the repository the platform packages stay out of package.json, because they exist only once published.
import { readFileSync, writeFileSync } from 'node:fs'
import { platforms } from '../src/platforms.mjs'

const tag = process.argv[2]
const url = new URL('../package.json', import.meta.url)
const pkg = JSON.parse(readFileSync(url, 'utf8'))
if (tag !== undefined && tag !== `v${pkg.version}`) {
  console.error(`the tag ${tag} does not match package.json's version ${pkg.version} (expected v${pkg.version})`)
  process.exit(1)
}
if (pkg.private) { console.error('package.json has "private": true, so it cannot be published'); process.exit(1) }
pkg.optionalDependencies = { ...pkg.optionalDependencies }
for (const p of platforms) pkg.optionalDependencies[p.pkg] = pkg.version
writeFileSync(url, JSON.stringify(pkg, null, 2) + '\n')
console.log(`shibomi@${pkg.version}: optionalDependencies ${Object.keys(pkg.optionalDependencies).join(', ')}`)
