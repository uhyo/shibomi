// Independent check (espree + eslint-scope, not Babel): two programs are the same except for the names of local
// variables. Every AST node is compared by type and literal value; every identifier that is a variable is compared
// by which variable it is (numbered by first appearance); every other identifier (property keys, labels, globals,
// import/export names) is compared by its text.
import * as espree from 'espree'
import * as eslintScope from 'eslint-scope'

export function signature(code, sourceType) {
  const ast = espree.parse(code, { ecmaVersion: 'latest', sourceType, range: true })
  const sm = eslintScope.analyze(ast, { ecmaVersion: 2026, sourceType })
  const varOf = new Map()
  let vid = 0
  for (const s of sm.scopes) for (const v of s.variables) {
    const id = vid++
    for (const d of v.identifiers) varOf.set(d, id)
    for (const r of v.references) varOf.set(r.identifier, id)
  }
  const canon = new Map(), out = []
  const walk = (n) => {
    if (Array.isArray(n)) { out.push('['); for (const c of n) walk(c); out.push(']'); return }
    if (!n || typeof n !== 'object' || typeof n.type !== 'string') { out.push(n === null ? 'null' : typeof n); return }
    out.push(n.type)
    if (n.type === 'Identifier') {
      if (varOf.has(n)) { const v = varOf.get(n); if (!canon.has(v)) canon.set(v, canon.size); out.push('#' + canon.get(v)) }
      else out.push('N:' + n.name)
      return
    }
    if (n.type === 'Literal') { out.push('L:' + (n.regex ? '/' + n.regex.pattern + '/' + n.regex.flags : typeof n.value === 'bigint' ? n.bigint + 'n' : JSON.stringify(n.value))); return }
    if (n.type === 'TemplateElement') { out.push('T:' + n.value.raw); return }
    if (n.type === 'PrivateIdentifier') { out.push('P:' + n.name); return }
    // Outside names and property keys are text, even where the parser shares one node between both sides.
    const text = (x) => 'N:' + (x.type === 'Identifier' ? x.name : JSON.stringify(x.value))
    if (n.type === 'ExportSpecifier') { out.push('local'); walk(n.local); out.push('exported', text(n.exported)); return }
    if (n.type === 'ImportSpecifier') { out.push('imported', text(n.imported), 'local'); walk(n.local); return }
    if ((n.type === 'Property' || n.type === 'MethodDefinition' || n.type === 'PropertyDefinition') && !n.computed && n.key.type === 'Identifier') {
      out.push('key', text(n.key))
      for (const k of Object.keys(n)) {
        if (/^(type|start|end|loc|range|parent|shorthand|raw|key)$/.test(k)) continue
        const v = n[k]; if (v && typeof v === 'object') { out.push(k); walk(v) } else out.push(k + '=' + String(v))
      }
      return
    }
    for (const k of Object.keys(n)) {
      if (k === 'type' || k === 'start' || k === 'end' || k === 'loc' || k === 'range' || k === 'parent' || k === 'shorthand' || k === 'raw') continue
      const v = n[k]
      if (v && typeof v === 'object') { out.push(k); walk(v) } else out.push(k + '=' + String(v))
    }
  }
  walk(ast)
  return out.join(' ')
}

/** Throws a SyntaxError if either side does not parse. */
export function sameProgram(a, b, sourceType) {
  return signature(a, sourceType) === signature(b, sourceType)
}
