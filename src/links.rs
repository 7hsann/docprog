use crate::scan::{self, Entry};
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;
use syn::{punctuated::Punctuated, spanned::Spanned, visit::{self, Visit}, Expr, Token};

struct Call {
    name: String,
    qualifier: Option<String>,
    method: bool,
}

#[derive(Default)]
pub struct Body {
    calls: Vec<Call>,
    pub steps: Vec<String>,
    pub sql: Vec<String>,
}

#[derive(Clone, Default)]
pub struct Info {
    pub calls: Vec<String>,
    pub called_by: Vec<String>,
    pub db: Vec<String>,
}

pub struct FileMap {
    pub path: String,
    pub role: String,
    pub items: Vec<Entry>,
    pub bodies: HashMap<usize, Body>,
}

/// File role (`//!` line) and every function body, keyed by its start line.
// shortcut: two functions on one line share a key, use line+column if that ever matters
pub fn bodies(code: &str) -> syn::Result<(String, HashMap<usize, Body>)> {
    let file = syn::parse_file(code)?;
    let mut finder = Finder::default();
    finder.visit_file(&file);
    Ok((scan::doc(&file.attrs), finder.0))
}

#[derive(Default)]
struct Finder(HashMap<usize, Body>);

impl Finder {
    fn add(&mut self, sig: &syn::Signature, block: &syn::Block) {
        let start = sig.span().start().line;
        let mut body = Body::default();
        body.visit_block(block);
        if block.brace_token.span.close().end().line - start < 40 {
            body.steps.clear();
        }
        self.0.insert(start, body);
    }
}

impl<'ast> Visit<'ast> for Finder {
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        self.add(&f.sig, &f.block);
        visit::visit_item_fn(self, f);
    }
    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        self.add(&f.sig, &f.block);
        visit::visit_impl_item_fn(self, f);
    }
    fn visit_trait_item_fn(&mut self, f: &'ast syn::TraitItemFn) {
        if let Some(block) = &f.default {
            self.add(&f.sig, block);
        }
        visit::visit_trait_item_fn(self, f);
    }
}

fn short(span: proc_macro2::Span) -> String {
    scan::text(span).chars().take(60).collect()
}

impl Body {
    pub fn call(&mut self, name: String, qualifier: Option<String>, method: bool) {
        self.steps.push(format!("{name}()"));
        self.calls.push(Call { name, qualifier, method });
    }
}

impl<'ast> Visit<'ast> for Body {
    // nested items get their own entry
    // doc comments are strings too, skip them
    fn visit_attribute(&mut self, _: &'ast syn::Attribute) {}
    fn visit_lit_str(&mut self, s: &'ast syn::LitStr) {
        let text = s.value();
        if crate::db::is_query(&text) {
            let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
            self.steps.push(format!("query: {}", flat.chars().take(60).collect::<String>()));
            self.sql.push(text);
        }
    }
    fn visit_item(&mut self, _: &'ast syn::Item) {}

    fn visit_expr_call(&mut self, e: &'ast syn::ExprCall) {
        if let Expr::Path(p) = &*e.func {
            let mut parts = p.path.segments.iter().rev().map(|s| s.ident.to_string());
            if let Some(name) = parts.next() {
                // skip Some(..), Ok(..), tuple structs
                if !name.starts_with(char::is_uppercase) {
                    self.call(name, parts.next(), false);
                }
            }
        }
        visit::visit_expr_call(self, e);
    }

    fn visit_expr_method_call(&mut self, e: &'ast syn::ExprMethodCall) {
        self.visit_expr(&e.receiver);
        let on_self = matches!(&*e.receiver, Expr::Path(p) if p.path.is_ident("self"));
        self.call(e.method.to_string(), on_self.then(|| "Self".to_string()), true);
        for arg in &e.args {
            self.visit_expr(arg);
        }
    }

    // calls inside println!, format!, vec!, assert!
    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        if let Ok(args) = m.parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated) {
            for arg in &args {
                self.visit_expr(arg);
            }
        }
    }

    fn visit_expr_if(&mut self, e: &'ast syn::ExprIf) {
        self.steps.push(format!("if {}", short(e.cond.span())));
        visit::visit_expr_if(self, e);
    }
    fn visit_expr_match(&mut self, e: &'ast syn::ExprMatch) {
        self.steps.push(format!("match {}", short(e.expr.span())));
        visit::visit_expr_match(self, e);
    }
    fn visit_expr_for_loop(&mut self, e: &'ast syn::ExprForLoop) {
        self.steps.push(format!("for {} in {}", short(e.pat.span()), short(e.expr.span())));
        visit::visit_expr_for_loop(self, e);
    }
    fn visit_expr_while(&mut self, e: &'ast syn::ExprWhile) {
        self.steps.push(format!("while {}", short(e.cond.span())));
        visit::visit_expr_while(self, e);
    }
    fn visit_expr_loop(&mut self, e: &'ast syn::ExprLoop) {
        self.steps.push("loop".to_string());
        visit::visit_expr_loop(self, e);
    }
    fn visit_expr_return(&mut self, e: &'ast syn::ExprReturn) {
        self.steps.push(short(e.span()));
        visit::visit_expr_return(self, e);
    }
}

/// "a::B::c" -> ("a::B", "c")
fn split(address: &str) -> (&str, &str) {
    address.rsplit_once("::").unwrap_or(("", address))
}

fn is_type(owner: &str) -> bool {
    owner.contains('<') || split(owner).1.starts_with(char::is_uppercase)
}

fn type_name(owner: &str) -> &str {
    match owner.split_once('<') {
        Some((_, rest)) => rest.split(" as ").next().unwrap_or(rest),
        None => split(owner).1,
    }
}

/// Targets of one call, with `true` when the link is a guess.
fn resolve<'a>(call: &Call, caller: &str, fns: &[&'a str]) -> Vec<(&'a str, bool)> {
    let named = fns.iter().copied().filter(|a| split(a).1 == call.name);
    let owner = split(caller).0;
    let qualifier = call.qualifier.as_deref();
    if qualifier == Some("Self") {
        return named.filter(|a| split(a).0 == owner).map(|a| (a, false)).collect();
    }
    let hits: Vec<&str> = if call.method {
        named.filter(|a| is_type(split(a).0)).collect()
    } else if let Some(q) = qualifier.filter(|q| !matches!(*q, "crate" | "self" | "super")) {
        named.filter(|a| type_name(split(a).0) == q).collect()
    } else {
        let free: Vec<&str> = named.filter(|a| !is_type(split(a).0)).collect();
        let near: Vec<&str> = free.iter().copied().filter(|a| split(a).0 == owner).collect();
        if near.is_empty() { free } else { near }
    };
    // a method on an unknown type may be from std, so it is always a guess
    let unsure = call.method || hits.len() > 1;
    hits.into_iter().map(|a| (a, unsure)).collect()
}

pub fn render(files: &[FileMap], notes: &std::collections::BTreeMap<String, String>, schema: &crate::db::Schema) -> (String, HashMap<String, Info>) {
    let mut file_of: HashMap<&str, usize> = HashMap::new();
    for (i, f) in files.iter().enumerate() {
        for item in f.items.iter().filter(|e| e.kind == "fn" && e.sig != "(page code)") {
            file_of.insert(&item.address, i);
        }
    }
    let fns: Vec<&str> = file_of.keys().copied().collect::<BTreeSet<_>>().into_iter().collect();

    let mut calls: HashMap<&str, Vec<String>> = HashMap::new();
    let mut called_by: HashMap<&str, BTreeSet<String>> = HashMap::new();
    let mut uses = vec![BTreeSet::new(); files.len()];
    let mut used_by = vec![BTreeSet::new(); files.len()];
    let mut used = std::collections::BTreeMap::<(&str, &str), BTreeSet<&str>>::new();
    let mut touched: HashMap<&str, BTreeSet<String>> = HashMap::new();

    for (i, f) in files.iter().enumerate() {
        for item in f.items.iter().filter(|e| e.kind == "fn") {
            let Some(body) = f.bodies.get(&item.start) else { continue };
            let caller = item.address.as_str();
            for sql in &body.sql {
                for (mode, table) in schema.uses(sql) {
                    used.entry((table, mode)).or_default().insert(caller);
                    touched.entry(caller).or_default().insert(format!("{mode} {table}"));
                }
            }
            for call in &body.calls {
                let mut hits = resolve(call, caller, &fns);
                let language = |path: &str| path.rsplit('.').next().map(str::to_owned);
                hits.retain(|(t, _)| language(&files[file_of[*t]].path) == language(&f.path));
                let single = hits.len() == 1;
                for (target, unsure) in hits {
                    let mark = if unsure { " ?" } else { "" };
                    let label = format!("{target}{mark}");
                    let list = calls.entry(caller).or_default();
                    if !list.contains(&label) {
                        list.push(label);
                    }
                    called_by.entry(target).or_default().insert(format!("{caller}{mark}"));
                    let j = file_of[target];
                    if single && i != j {
                        uses[i].insert(files[j].path.as_str());
                        used_by[j].insert(files[i].path.as_str());
                    }
                }
            }
        }
    }

    let list = |set: &BTreeSet<&str>| set.iter().copied().collect::<Vec<_>>().join(", ");
    let mut tree = String::new();
    let mut registry = String::new();
    let mut detail = String::new();
    let mut info = HashMap::new();

    for (i, f) in files.iter().enumerate() {
        let _ = writeln!(tree, "- {} {}", f.path, f.role);
        if !uses[i].is_empty() {
            let _ = writeln!(tree, "  uses: {}", list(&uses[i]));
        }
        if !used_by[i].is_empty() {
            let _ = writeln!(tree, "  used by: {}", list(&used_by[i]));
        }
        if f.items.is_empty() {
            continue;
        }
        let _ = writeln!(registry, "\n### {}", f.path);
        for e in &f.items {
            let _ = write!(registry, "- {} `{}` L{}-L{}", e.kind, e.address, e.start, e.end);
            if !e.sig.is_empty() {
                let _ = write!(registry, " `{}`", e.sig);
            }
            if !e.why.is_empty() {
                let _ = write!(registry, " : {}", e.why);
            }
            if let Some(note) = notes.get(&e.address) {
                let _ = write!(registry, " (note: {})", note.replace('\n', " "));
            }
            registry.push('\n');

            if e.kind != "fn" {
                continue;
            }
            let out = calls.get(e.address.as_str());
            let inc = called_by.get(e.address.as_str());
            let steps = f.bodies.get(&e.start).map_or(&[][..], |b| &b.steps[..]);
            let db = touched.get(e.address.as_str());
            info.insert(e.address.clone(), Info {
                calls: out.cloned().unwrap_or_default(),
                called_by: inc.into_iter().flatten().cloned().collect(),
                db: db.into_iter().flatten().cloned().collect(),
            });
            if out.is_none() && inc.is_none() && db.is_none() && steps.is_empty() {
                continue;
            }
            let _ = writeln!(detail, "\n### {}  ({})", e.address, f.path);
            if let Some(out) = out {
                let _ = writeln!(detail, "calls: {}", out.join(", "));
            }
            if let Some(inc) = inc {
                let inc: Vec<&str> = inc.iter().map(String::as_str).collect();
                let _ = writeln!(detail, "called by: {}", inc.join(", "));
            }
            if let Some(db) = db {
                let db: Vec<&str> = db.iter().map(String::as_str).collect();
                let _ = writeln!(detail, "db: {}", db.join(", "));
            }
            if !steps.is_empty() {
                let _ = writeln!(detail, "steps:");
                for (n, step) in steps.iter().enumerate() {
                    let _ = writeln!(detail, "  {}. {step}", n + 1);
                }
            }
        }
    }

    (format!("## Files\n{tree}\n{}\n## Registry\n{registry}\n## Detail\n{detail}", schema.render(&used)), info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_calls_both_ways() {
        let code = "fn a() { b(); x.go(); }\nfn b() {}\nstruct X;\nimpl X { fn go(&self) {} }";
        let (role, bodies) = bodies(code).unwrap();
        let items = scan::scan_source(code, "m").unwrap();
        let out = render(&[FileMap { path: "m.rs".into(), role, items, bodies }], &Default::default(), &Default::default()).0;
        assert!(out.contains("calls: m::b, m::X::go ?"), "{out}");
        assert!(out.contains("called by: m::a"), "{out}");
    }
}
