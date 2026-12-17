//! Scope analysis with oxc: every renamable binding, every place its name is written, and which other bindings it
//! must not share a name with. Mirrors src/analyze.mjs (the Babel version).

use oxc_allocator::Allocator;
use oxc_ast::ast::{BindingPattern, Expression, ModuleExportName};
use oxc_ast::AstKind;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use oxc_syntax::scope::ScopeId;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Plain,
    /// write `orig:new`
    Shorthand,
    /// write `new as orig`
    Export,
    /// write `orig as new`
    Import,
}

#[derive(Clone, Copy, Debug)]
pub struct Occ {
    pub start: u32,
    pub end: u32,
    pub kind: Kind,
}

#[derive(Debug)]
pub struct Binding {
    pub name: String,
    pub refs: u32,
    pub ids: Vec<Occ>,
    pub fixed: Option<&'static str>,
}

pub struct Analysis {
    pub code: String,
    pub module: bool,
    pub bindings: Vec<Binding>,
    /// conf[i]: sorted indices of bindings that must not share a name with binding i
    pub conf: Vec<Vec<u32>>,
    pub free: HashSet<String>,
}

pub const KEYWORDS: &[&str] = &[
    "do", "if", "in", "for", "let", "new", "try", "var", "case", "else", "enum", "eval", "null", "this", "true",
    "void", "with", "await", "break", "catch", "class", "const", "false", "super", "throw", "while", "yield",
    "delete", "export", "import", "public", "return", "static", "switch", "typeof", "default", "extends",
    "finally", "package", "private", "continue", "debugger", "function", "arguments", "interface", "protected",
    "implements", "instanceof", "undefined", "NaN", "Infinity", "of", "as", "async", "get", "set", "from",
];

/// `source_type`: "module", "script" or "auto" (a file with no import/export is a script).
pub fn analyze(code: String, source_type: &str) -> Result<Analysis, String> {
    let module = match source_type {
        "module" => true,
        "script" => false,
        _ => {
            let alloc = Allocator::default();
            let ret = Parser::new(&alloc, &code, SourceType::mjs()).parse();
            if ret.diagnostics.has_errors() {
                false
            } else {
                ret.program.body.iter().any(|s| s.is_module_declaration())
            }
        }
    };
    let alloc = Allocator::default();
    let st = if module { SourceType::mjs() } else { SourceType::cjs() };
    let ret = Parser::new(&alloc, &code, st).parse();
    if ret.diagnostics.has_errors() {
        return Err(format!("parse error: {:?}", ret.diagnostics.first()));
    }
    let program = alloc.alloc(ret.program);
    let sem = SemanticBuilder::new().with_build_nodes(true).build(program).semantic;
    let scoping = sem.scoping();
    let nodes = sem.nodes();

    let mut bindings: Vec<Binding> = Vec::new();
    let mut by_symbol: HashMap<u32, usize> = HashMap::new();
    let mut sym_of: Vec<oxc_syntax::symbol::SymbolId> = Vec::new();
    let mut occ_scope: Vec<Vec<ScopeId>> = Vec::new();
    let mut free: HashSet<String> = HashSet::new();
    let mut eval_scopes: Vec<ScopeId> = Vec::new();

    for node in nodes.iter() {
        let (symbol, span, name) = match node.kind() {
            AstKind::WithStatement(_) => {
                eval_scopes.push(node.scope_id());
                continue;
            }
            AstKind::CallExpression(c) => {
                if let Expression::Identifier(id) = &c.callee {
                    if id.name == "eval" && id.reference_id.get().map_or(true, |r| scoping.get_reference(r).symbol_id().is_none()) {
                        eval_scopes.push(node.scope_id());
                    }
                }
                continue;
            }
            AstKind::BindingIdentifier(b) => match b.symbol_id.get() {
                Some(s) => (s, b.span, b.name.as_str()),
                None => continue,
            },
            AstKind::IdentifierReference(r) => {
                match r.reference_id.get().and_then(|id| scoping.get_reference(id).symbol_id()) {
                    Some(s) => (s, r.span, r.name.as_str()),
                    None => {
                        free.insert(r.name.to_string());
                        continue;
                    }
                }
            }
            _ => continue,
        };
        let parent = nodes.parent_kind(node.id());
        let mut kind = Kind::Plain;
        // The name of a function or class declaration is looked up in the enclosing scope, not the function's own.
        let mut sc = node.scope_id();
        match parent {
            AstKind::ObjectProperty(p) if p.shorthand => kind = Kind::Shorthand,
            AstKind::BindingProperty(p) if p.shorthand => kind = Kind::Shorthand,
            AstKind::AssignmentTargetPropertyIdentifier(_) => kind = Kind::Shorthand,
            AstKind::AssignmentPattern(ap) => {
                let gp = nodes.parent_kind(nodes.parent_id(node.id()));
                if let (AstKind::BindingProperty(p), BindingPattern::BindingIdentifier(l)) = (gp, &ap.left) {
                    if p.shorthand && l.span == span {
                        kind = Kind::Shorthand;
                    }
                }
            }
            AstKind::ExportSpecifier(es) => {
                if let ModuleExportName::IdentifierName(e) = &es.exported {
                    if e.span == span && e.name == name {
                        kind = Kind::Export;
                    }
                }
            }
            AstKind::ImportSpecifier(is) => {
                if let ModuleExportName::IdentifierName(im) = &is.imported {
                    if im.span == span && im.name == name {
                        kind = Kind::Import;
                    }
                }
            }
            AstKind::Function(f) if f.is_declaration() => {
                if let Some(fs) = f.scope_id.get() {
                    if sc == fs {
                        sc = scoping.scope_parent_id(fs).unwrap_or(sc);
                    }
                }
            }
            AstKind::Class(c) if c.is_declaration() => {
                if let Some(cs) = c.scope_id.get() {
                    if sc == cs {
                        sc = scoping.scope_parent_id(cs).unwrap_or(sc);
                    }
                }
            }
            _ => {}
        }
        let key = symbol.index() as u32;
        let i = *by_symbol.entry(key).or_insert_with(|| {
            bindings.push(Binding { name: name.to_string(), refs: 0, ids: Vec::new(), fixed: None });
            sym_of.push(symbol);
            occ_scope.push(Vec::new());
            bindings.len() - 1
        });
        bindings[i].ids.push(Occ { start: span.start, end: span.end, kind });
        bindings[i].refs += 1;
        occ_scope[i].push(sc);
    }

    // Order bindings by first appearance, like the Babel traversal.
    let mut order: Vec<usize> = (0..bindings.len()).collect();
    order.sort_by_key(|&i| bindings[i].ids.iter().map(|o| o.start).min().unwrap_or(0));
    let mut bindings_sorted = Vec::with_capacity(bindings.len());
    let mut sym_sorted = Vec::with_capacity(bindings.len());
    let mut occ_sorted = Vec::with_capacity(bindings.len());
    {
        let mut b: Vec<Option<Binding>> = bindings.into_iter().map(Some).collect();
        let mut o: Vec<Option<Vec<ScopeId>>> = occ_scope.into_iter().map(Some).collect();
        for &i in &order {
            bindings_sorted.push(b[i].take().unwrap());
            sym_sorted.push(sym_of[i]);
            occ_sorted.push(o[i].take().unwrap());
        }
    }
    let mut bindings = bindings_sorted;

    // Fixed bindings
    let mut tainted: HashSet<ScopeId> = HashSet::new();
    for s in &eval_scopes {
        for a in scoping.scope_ancestors(*s) {
            tainted.insert(a);
        }
    }
    let root = scoping.root_scope_id();
    let n = bindings.len();
    let mut decl: HashMap<ScopeId, Vec<u32>> = HashMap::new();
    let mut bscope: Vec<ScopeId> = Vec::with_capacity(n);
    for (i, b) in bindings.iter_mut().enumerate() {
        let sym = sym_sorted[i];
        let s = scoping.symbol_scope_id(sym);
        bscope.push(s);
        decl.entry(s).or_default().push(i as u32);
        let dnode = scoping.symbol_declaration(sym);
        let p = nodes.parent_kind(dnode);
        // `export function f`, `export class C`, `export const x` / `export let {a}`. oxc puts an ExportDeclaration
        // node between the export and the declaration.
        let is_export = |k: AstKind| matches!(k, AstKind::ExportNamedDeclaration(_) | AstKind::ExportDeclaration(_));
        let exported = is_export(p)
            || (matches!(nodes.kind(dnode), AstKind::VariableDeclarator(_))
                && is_export(nodes.parent_kind(nodes.parent_id(dnode))));
        if tainted.contains(&s) {
            b.fixed = Some("eval-or-with");
        } else if !module && s == root {
            b.fixed = Some("script-global");
        } else if exported {
            b.fixed = Some("export-declaration");
        } else if b.name == "arguments" {
            b.fixed = Some("arguments");
        }
    }

    // Conflicts: same scope, and every scope between a use and the binding's own scope.
    let mut conf: Vec<Vec<u32>> = vec![Vec::new(); n];
    for i in 0..n {
        if let Some(d) = decl.get(&bscope[i]) {
            for &j in d {
                if j as usize != i {
                    conf[i].push(j);
                }
            }
        }
        for &os in &occ_sorted[i] {
            let mut s = Some(os);
            while let Some(x) = s {
                if x == bscope[i] {
                    break;
                }
                if let Some(d) = decl.get(&x) {
                    for &j in d {
                        if j as usize != i {
                            conf[i].push(j);
                            conf[j as usize].push(i as u32);
                        }
                    }
                }
                s = scoping.scope_parent_id(x);
            }
        }
    }
    for c in conf.iter_mut() {
        c.sort_unstable();
        c.dedup();
    }
    drop(sem);
    Ok(Analysis { code, module, bindings, conf, free })
}

pub fn piece(b: &Binding, kind: Kind, nn: &str, out: &mut Vec<u8>) {
    if nn == b.name {
        out.extend_from_slice(nn.as_bytes());
        return;
    }
    match kind {
        Kind::Plain => out.extend_from_slice(nn.as_bytes()),
        Kind::Shorthand => {
            out.extend_from_slice(b.name.as_bytes());
            out.push(b':');
            out.extend_from_slice(nn.as_bytes());
        }
        Kind::Export => {
            out.extend_from_slice(nn.as_bytes());
            out.extend_from_slice(b" as ");
            out.extend_from_slice(b.name.as_bytes());
        }
        Kind::Import => {
            out.extend_from_slice(b.name.as_bytes());
            out.extend_from_slice(b" as ");
            out.extend_from_slice(nn.as_bytes());
        }
    }
}

/// Candidate names, shortest first. Free (global) names and keywords are never used.
pub fn name_list(free: &HashSet<String>, max: usize) -> Vec<String> {
    let first: Vec<char> = "etnrisoaulcdfhpmgvybwxkqjzETSNRAOIMCLDPFHUBGWVKQXYJZ_$".chars().collect();
    let mut rest = first.clone();
    rest.extend("0123456789".chars());
    let kw: HashSet<&str> = KEYWORDS.iter().copied().collect();
    let ok = |s: &str| !kw.contains(s) && !free.contains(s);
    let mut out = Vec::new();
    for &a in &first {
        let s = a.to_string();
        if ok(&s) {
            out.push(s);
        }
    }
    for &a in &first {
        for &b in &rest {
            let s: String = [a, b].iter().collect();
            if ok(&s) {
                out.push(s);
            }
        }
    }
    for &a in &first {
        for &b in &rest {
            for &c in &rest {
                if out.len() >= max {
                    return out;
                }
                let s: String = [a, b, c].iter().collect();
                if ok(&s) {
                    out.push(s);
                }
            }
        }
    }
    out
}
