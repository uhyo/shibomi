// The prebuilt shibomi-native binaries. Each one is its own npm package, listed in the main package's
// optionalDependencies at release time; npm installs only the one whose `os` and `cpu` match the machine.
// Linux binaries are static (musl), so one package per CPU serves glibc and musl systems alike.

/** @type {{ pkg: string, os: string, cpu: string, rust: string }[]} */
export const platforms = [
  { pkg: '@shibomi/linux-x64', os: 'linux', cpu: 'x64', rust: 'x86_64-unknown-linux-musl' },
  { pkg: '@shibomi/linux-arm64', os: 'linux', cpu: 'arm64', rust: 'aarch64-unknown-linux-musl' },
  { pkg: '@shibomi/darwin-x64', os: 'darwin', cpu: 'x64', rust: 'x86_64-apple-darwin' },
  { pkg: '@shibomi/darwin-arm64', os: 'darwin', cpu: 'arm64', rust: 'aarch64-apple-darwin' },
  { pkg: '@shibomi/win32-x64', os: 'win32', cpu: 'x64', rust: 'x86_64-pc-windows-msvc' },
  { pkg: '@shibomi/win32-arm64', os: 'win32', cpu: 'arm64', rust: 'aarch64-pc-windows-msvc' },
]

/** File name of the binary inside a platform package. */
export const binaryName = (os) => (os === 'win32' ? 'shibomi-native.exe' : 'shibomi-native')

/** The platform entry for this machine, or undefined. */
export const currentPlatform = (os = process.platform, cpu = process.arch) => platforms.find((p) => p.os === os && p.cpu === cpu)
