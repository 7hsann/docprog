use std::path::Path;
use syn::{spanned::Spanned, Attribute, Expr, ImplItem, Item, Lit, Meta, Signature, TraitItem};

pub struct Entry {
    pub kind: &'static str,
    pub address: String,
    pub start: usize,
    pub end: usize,
    pub sig: String,
    pub why: String,
}

/// src/user/service.rs -> user::service
pub fn module_path(rel: &Path) -> String {
    let mut parts: Vec<String> = rel
        .with_extension("")
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if let Some(i) = parts.iter().rposition(|p| p == "src") {
        parts.remove(i);
    }
    if matches!(parts.last().map(String::as_str), Some("main" | "lib" | "mod")) {
        parts.pop();
    }
    parts.join("::")
}

pub fn scan_source(code: &str, module: &str) -> syn::Result<Vec<Entry>> {
    let file = syn::parse_file(code)?;
    let mut out = Vec::new();
    walk(&file.items, module, &mut out);
    Ok(out)
}

fn walk(items: &[Item], module: &str, out: &mut Vec<Entry>) {
    for item in items {
        match item {
            Item::Fn(f) => {
                let end = f.block.brace_token.span.close().end().line;
                out.push(function(join(module, &f.sig.ident.to_string()), &f.sig, end, &f.attrs));
            }
            Item::Struct(s) => {
                let lines = (s.ident.span().start().line, s.span().end().line);
                out.push(type_entry("struct", join(module, &s.ident.to_string()), lines, &s.attrs));
            }
            Item::Enum(e) => {
                let lines = (e.ident.span().start().line, e.span().end().line);
                out.push(type_entry("enum", join(module, &e.ident.to_string()), lines, &e.attrs));
            }
            Item::Trait(t) => {
                let name = join(module, &t.ident.to_string());
                let lines = (t.ident.span().start().line, t.span().end().line);
                out.push(type_entry("trait", name.clone(), lines, &t.attrs));
                for i in &t.items {
                    if let TraitItem::Fn(f) = i {
                        let end = f.span().end().line;
                        out.push(function(join(&name, &f.sig.ident.to_string()), &f.sig, end, &f.attrs));
                    }
                }
            }
            Item::Impl(imp) => {
                let full = text(imp.self_ty.span());
                let ty = full.split('<').next().unwrap_or_default();
                let owner = match &imp.trait_ {
                    Some((_, path, _)) => format!("<{ty} as {}>", text(path.span())),
                    None => ty.to_string(),
                };
                let owner = join(module, &owner);
                for i in &imp.items {
                    if let ImplItem::Fn(f) = i {
                        let end = f.block.brace_token.span.close().end().line;
                        out.push(function(join(&owner, &f.sig.ident.to_string()), &f.sig, end, &f.attrs));
                    }
                }
            }
            Item::Mod(m) => {
                if let Some((_, items)) = &m.content {
                    walk(items, &join(module, &m.ident.to_string()), out);
                }
            }
            _ => {}
        }
    }
}

fn function(address: String, sig: &Signature, end: usize, attrs: &[Attribute]) -> Entry {
    Entry {
        kind: "fn",
        address,
        start: sig.span().start().line,
        end,
        sig: text(sig.span()),
        why: doc(attrs),
    }
}

fn type_entry(kind: &'static str, address: String, lines: (usize, usize), attrs: &[Attribute]) -> Entry {
    Entry { kind, address, start: lines.0, end: lines.1, sig: String::new(), why: doc(attrs) }
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}::{name}")
    }
}

/// Source text of a span, squeezed to one line.
pub fn text(span: proc_macro2::Span) -> String {
    let raw = span.source_text().unwrap_or_default();
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// First line of the `///` comment.
pub fn doc(attrs: &[Attribute]) -> String {
    for a in attrs {
        if let Meta::NameValue(nv) = &a.meta {
            if let (true, Expr::Lit(e)) = (nv.path.is_ident("doc"), &nv.value) {
                if let Lit::Str(s) = &e.lit {
                    return s.value().trim().to_string();
                }
            }
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_items_with_lines() {
        let code = "/// hi\nfn a() {\n}\nstruct S;\nimpl S { fn b(&self) {} }";
        let out = scan_source(code, "m").unwrap();
        let names: Vec<&str> = out.iter().map(|e| e.address.as_str()).collect();
        assert_eq!(names, ["m::a", "m::S", "m::S::b"]);
        assert_eq!((out[0].start, out[0].end), (2, 3));
        assert_eq!(out[0].sig, "fn a()");
        assert_eq!(out[0].why, "hi");
        assert_eq!(module_path(Path::new("src/user/service.rs")), "user::service");
    }
}
