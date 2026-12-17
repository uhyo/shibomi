// Finds the shibomi-native binary for `native: 'auto'`.
import { existsSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { binaryName, currentPlatform } from './platforms.mjs'

const require = createRequire(import.meta.url)

/**
 * Path of the shibomi-native binary to use, or null when there is none (then the search runs in JS).
 * In order: the SHIBOMI_NATIVE environment variable (a path; `0` or empty means none), the platform package that
 * npm installed with shibomi, and a local build in a checkout of the repository (native/target/release).
 */
export function findNative() {
  const env = process.env.SHIBOMI_NATIVE
  if (env !== undefined) return env === '' || env === '0' ? null : env
  const p = currentPlatform()
  if (p) {
    try {
      const file = join(dirname(require.resolve(`${p.pkg}/package.json`)), binaryName(p.os))
      if (existsSync(file)) return file
    } catch {}
  }
  const local = fileURLToPath(new URL(`../native/target/release/${binaryName(process.platform)}`, import.meta.url))
  return existsSync(local) ? local : null
}

/**
 * Turns a `native` option into a path or undefined: 'auto' (or true) finds the binary, false or 'off' means JS.
 * 'auto' falls back to JS when there is no binary or when an option needs the JS search (`seconds`, the `terser`
 * start); an explicit path is used as given.
 */
export function resolveNative(native, options = {}) {
  if (native === undefined || native === null || native === false || native === 'off') return undefined
  if (native !== 'auto' && native !== true) return native
  if (options.seconds !== undefined && options.seconds !== Infinity) return undefined
  if (options.starts?.includes('terser')) return undefined
  return findNative() ?? undefined
}
