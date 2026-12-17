// Scope analysis: finds every renamable binding, every place its name is written, and which other bindings it must
// not share a name with.
import { parse } from '@babel/parser'
import _traverse from '@babel/traverse'
const traverse = _traverse.default ?? _traverse

export const KEYWORDS = new Set(('do if in for let new try var case else enum eval null this true void with await break ' +
  'catch class const false super throw while yield delete export import public return static switch typeof default ' +
  'extends finally package private continue debugger function arguments interface protected implements instanceof ' +
  'undefined NaN Infinity of as async get set from').split(' '))

export const isModuleSource = (ast) => ast.program.body.some((s) => /^(Import|Export)/.test(s.type))

/**
 * @returns {{ code, sourceType, bindings, conf, freeNames, fixedReasons }}
 * bindings[i] = { i, name, refs, ids: [{ start, end, kind }], fixed: string|null }
 * kind: 'plain' | 'shorthand' (write `orig:new`) | 'export' (write `new as orig`) | 'import' (write `orig as new`)
 */
export function analyze(code, { sourceType = 'auto' } = {}) {
  let ast
  if (sourceType === 'auto') {
    ast = parse(code, { sourceType: 'unambiguous', errorRecovery: false })
    sourceType = isModuleSource(ast) ? 'module' : 'script'
  } else ast = parse(code, { sourceType })
  const bindings = [], byB = new Map(), free = new Set()
  const evalScopes = new Set() // scopes that contain a direct eval or a with statement
  const add = (b, n, kind, sc) => {
    let rec = byB.get(b)
    if (!rec) { rec = { name: b.identifier.name, scope: b.scope, ids: [], refs: 0, fixed: null }; byB.set(b, rec); bindings.push(rec) }
    rec.ids.push({ start: n.start, end: n.end, kind, scope: sc }); rec.refs++
  }
  traverse(ast, {
    WithStatement(path) { evalScopes.add(path.scope) },
    CallExpression(path) { const c = path.node.callee; if (c.type === 'Identifier' && c.name === 'eval' && !path.scope.getBinding('eval')) evalScopes.add(path.scope) },
    Identifier(path) {
      const n = path.node, p = path.parent
      if ((p.type === 'MemberExpression' || p.type === 'OptionalMemberExpression') && p.property === n && !p.computed) return
      if (/^(ObjectProperty|ObjectMethod|ClassProperty|ClassMethod|ClassAccessorProperty|ClassPrivateProperty|ClassPrivateMethod)$/.test(p.type) && p.key === n && !p.computed && !p.shorthand) return
      if (p.type === 'ObjectProperty' && p.shorthand && p.key === n && p.value !== n) return // the value side is handled
      if (/^(LabeledStatement|BreakStatement|ContinueStatement|MetaProperty|PrivateName)$/.test(p.type)) return
      if (p.type === 'ExportSpecifier' && p.exported === n && p.local !== n) return
      if ((p.type === 'ImportSpecifier') && p.imported === n && p.local !== n) return
      if (p.type === 'ExportNamespaceSpecifier' || p.type === 'ImportAttribute') return
      const declId = (p.type === 'FunctionDeclaration' || p.type === 'ClassDeclaration') && p.id === n
      const sc = declId ? path.parentPath.parentPath.scope : path.scope
      const b = sc.getBinding(n.name)
      if (!b) { free.add(n.name); return }
      let kind = 'plain'
      const gp = path.parentPath.parent
      if (p.type === 'ObjectProperty' && p.shorthand && p.value === n) kind = 'shorthand'
      else if (p.type === 'AssignmentPattern' && p.left === n && gp?.type === 'ObjectProperty' && gp.shorthand && gp.value === p) kind = 'shorthand'
      else if (p.type === 'ExportSpecifier' && p.local === n && p.exported.type === 'Identifier' && p.exported.name === n.name && p.exported.start === n.start) kind = 'export'
      else if (p.type === 'ImportSpecifier' && p.local === n && p.imported.type === 'Identifier' && p.imported.name === n.name && p.imported.start === n.start) kind = 'import'
      add(b, n, kind, sc)
    },
  })
  // Scope tree and fixed bindings
  const scopes = new Map(); let sid = 0
  const info = (s) => { let i = scopes.get(s); if (!i) { i = { id: sid++, s, parent: s.parent ? info(s.parent) : null, decl: [] }; scopes.set(s, i) } return i }
  const tainted = new Set() // scopes whose bindings a direct eval/with can see
  for (const s of evalScopes) for (let x = s; x; x = x.parent) tainted.add(x)
  bindings.forEach((b, i) => {
    b.i = i; b.si = info(b.scope); b.si.decl.push(i)
    const binding = b.scope.getBinding(b.name), path = binding?.path
    if (tainted.has(b.scope)) b.fixed = 'eval-or-with'
    else if (sourceType === 'script' && b.scope.path.isProgram()) b.fixed = 'script-global'
    // `export function f`, `export class C`, `export const x` (not the parameters of an exported function)
    else if (binding?.kind !== 'param' && (path?.parentPath?.isExportNamedDeclaration() || (path?.isVariableDeclarator() && path.parentPath?.parentPath?.isExportNamedDeclaration()))) b.fixed = 'export-declaration'
    else if (b.name === 'arguments') b.fixed = 'arguments'
    delete b.scope
  })
  const conf = bindings.map(() => new Set())
  for (const b of bindings) {
    for (const j of b.si.decl) if (j !== b.i) conf[b.i].add(j)
    for (const id of b.ids) {
      for (let s = info(id.scope); s && s !== b.si; s = s.parent) for (const j of s.decl) if (j !== b.i) { conf[b.i].add(j); conf[j].add(b.i) }
      delete id.scope
    }
  }
  for (const b of bindings) delete b.si
  const fixedReasons = {}
  for (const b of bindings) if (b.fixed) fixedReasons[b.fixed] = (fixedReasons[b.fixed] ?? 0) + 1
  return { code, sourceType, bindings, conf, freeNames: free, fixedReasons }
}

/**
 * The text changes that `names` make, sorted by position and without overlaps. Each is
 * { start, end, text, kind, from, to, at }: replace code[start..end) by text; `at` is where the new name starts in text.
 * Occurrences whose binding keeps its name are left out.
 */
export function edits({ bindings }, names) {
  const out = []
  for (const b of bindings) {
    const nn = names[b.i]
    if (nn === b.name) continue
    for (const id of b.ids) {
      const [text, at] = id.kind === 'shorthand' ? [`${b.name}:${nn}`, b.name.length + 1] : id.kind === 'export' ? [`${nn} as ${b.name}`, 0] : id.kind === 'import' ? [`${b.name} as ${nn}`, b.name.length + 4] : [nn, 0]
      out.push({ start: id.start, end: id.end, text, kind: id.kind, from: b.name, to: nn, at })
    }
  }
  out.sort((a, b) => a.start - b.start)
  const kept = []
  for (const e of out) if (!kept.length || e.start >= kept[kept.length - 1].end) kept.push(e)
  return kept
}

export function emit(A, names) {
  let out = '', last = 0
  for (const e of edits(A, names)) { out += A.code.slice(last, e.start) + e.text; last = e.end }
  return out + A.code.slice(last)
}

/** Candidate names, shortest first. Free (global) names and keywords are never used. */
export function nameList(freeNames, max = 4000) {
  const first = 'etnrisoaulcdfhpmgvybwxkqjzETSNRAOIMCLDPFHUBGWVKQXYJZ_$'.split('')
  const rest = first.concat('0123456789'.split(''))
  const out = []
  const ok = (s) => !KEYWORDS.has(s) && !freeNames.has(s)
  for (const a of first) if (ok(a)) out.push(a)
  for (const a of first) for (const b of rest) if (ok(a + b)) out.push(a + b)
  for (const a of first) for (const b of rest) for (const c of rest) { if (out.length >= max) return out; if (ok(a + b + c)) out.push(a + b + c) }
  return out
}
