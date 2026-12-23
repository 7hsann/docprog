use crate::links::Body;
use crate::scan::Entry;
use std::collections::HashMap;
use std::path::Path;
use tree_sitter::{Node, Parser};

// PHP has no module tree, so the file path is the address
pub fn module(rel: &Path) -> String {
    let path = rel.with_extension("");
    let parts: Vec<_> = path.iter().map(|p| p.to_string_lossy()).collect();
    parts.join("::")
}

#[derive(Default)]
pub struct Found {
    pub items: Vec<Entry>,
    // keyed by function start line, 0 is page code
    pub bodies: HashMap<usize, Body>,
    page: Option<usize>,
}

impl Found {
    pub fn body(&mut self, function: usize, line: usize) -> &mut Body {
        if function == 0 {
            self.page.get_or_insert(line);
        }
        self.bodies.entry(function).or_default()
    }
}

// None means broken file, the caller keeps the last good copy
pub fn scan_source(code: &str, module: &str) -> Option<(Vec<Entry>, HashMap<usize, Body>)> {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_php::LANGUAGE_PHP.into()).ok()?;
    let tree = parser.parse(code, None)?;
    if tree.root_node().has_error() {
        return None;
    }
    let mut found = Found::default();
    walk(tree.root_node(), code, module, 0, &mut found);
    Some(finish(found, code, module))
}

// adds the page code entry, keeps steps only for functions over 40 lines
pub fn finish(mut found: Found, code: &str, module: &str) -> (Vec<Entry>, HashMap<usize, Body>) {
    if let Some(start) = found.page {
        found.items.push(Entry {
            kind: "fn",
            address: module.to_string(),
            start,
            end: code.lines().count(),
            sig: "(page code)".to_string(),
            why: String::new(),
        });
        if let Some(body) = found.bodies.remove(&0) {
            found.bodies.insert(start, body);
        }
    }
    for item in &found.items {
        if let Some(body) = found.bodies.get_mut(&item.start) {
            if item.end.saturating_sub(item.start) < 40 {
                body.steps.clear();
            }
        }
    }
    (found.items, found.bodies)
}

pub fn flat(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.join(" ").chars().take(60).collect()
}

fn walk(node: Node, code: &str, owner: &str, mut function: usize, found: &mut Found) {
    let line = node.start_position().row + 1;
    let text = |field: &str| node.child_by_field_name(field).map(|n| &code[n.byte_range()]);
    match node.kind() {
        "string" | "encapsed_string" | "heredoc" | "nowdoc" => {
            let value = node.child_by_field_name("value").unwrap_or(node);
            let sql = code[value.byte_range()].trim_matches(['"', '\'']);
            if crate::db::is_query(sql) {
                let body = found.body(function, line);
                body.steps.push(format!("query: {}", flat(sql)));
                body.sql.push(sql.to_string());
            }
            return;
        }
        "function_call_expression" => {
            // $fn() cannot be linked
            if let Some(name) = text("function").filter(|n| !n.starts_with('$')) {
                let name = name.rsplit('\\').next().unwrap_or(name);
                found.body(function, line).call(name.to_string(), None, false);
            }
        }
        "member_call_expression" | "nullsafe_member_call_expression" => {
            if let Some(name) = text("name") {
                let own = (text("object") == Some("$this")).then(|| "Self".to_string());
                found.body(function, line).call(name.to_string(), own, true);
            }
        }
        "scoped_call_expression" => {
            if let (Some(scope), Some(name)) = (text("scope"), text("name")) {
                let scope = match scope {
                    "self" | "static" => "Self",
                    other => other.rsplit('\\').next().unwrap_or(other),
                };
                found.body(function, line).call(name.to_string(), Some(scope.to_string()), false);
            }
        }
        "if_statement" | "switch_statement" | "while_statement" => {
            let word = node.kind().trim_end_matches("_statement");
            let condition = flat(text("condition").unwrap_or_default());
            found.body(function, line).steps.push(format!("{word} {condition}"));
        }
        "for_statement" | "foreach_statement" => {
            let head = flat(code[node.byte_range()].lines().next().unwrap_or_default());
            found.body(function, line).steps.push(head);
        }
        "return_statement" => {
            let step = flat(&code[node.byte_range()]);
            found.body(function, line).steps.push(step);
        }
        _ => {}
    }

    let kind = match node.kind() {
        "function_definition" | "method_declaration" => Some("fn"),
        "class_declaration" => Some("class"),
        "interface_declaration" => Some("interface"),
        "trait_declaration" => Some("trait"),
        "enum_declaration" => Some("enum"),
        _ => None,
    };
    let mut owner = owner.to_string();
    if let (Some(kind), Some(name)) = (kind, node.child_by_field_name("name")) {
        owner = format!("{owner}::{}", &code[name.byte_range()]);
        let body = node.child_by_field_name("body").map_or(node.end_byte(), |b| b.start_byte());
        let start = name.start_position().row + 1;
        let sig = if kind == "fn" {
            function = start;
            let words: Vec<&str> = code[node.start_byte()..body].split_whitespace().collect();
            words.join(" ").trim_end_matches(';').to_string()
        } else {
            String::new()
        };
        found.items.push(Entry {
            kind,
            address: owner.clone(),
            start,
            end: node.end_position().row + 1,
            sig,
            why: doc(node, code),
        });
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk(child, code, &owner, function, found);
    }
}

// first text line of the /** */ block above
pub fn doc(node: Node, code: &str) -> String {
    let Some(comment) = node.prev_named_sibling().filter(|n| n.kind() == "comment") else {
        return String::new();
    };
    let Some(text) = code[comment.byte_range()].strip_prefix("/**") else {
        return String::new();
    };
    text.trim_end_matches("*/")
        .lines()
        .map(|l| l.trim().trim_start_matches('*').trim())
        .find(|l| !l.is_empty() && !l.starts_with('@'))
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_functions_and_methods() {
        let code = "<p>hi</p>\n<?php\n/** Saves. */\nfunction save($a) {}\nclass User { public function name() {} }\n";
        let (out, _) = super::scan_source(code, "m").unwrap();
        let names: Vec<&str> = out.iter().map(|e| e.address.as_str()).collect();
        assert_eq!(names, ["m::save", "m::User", "m::User::name"]);
        assert_eq!((out[0].start, out[0].why.as_str()), (4, "Saves."));
        assert!(super::scan_source("<?php function (", "m").is_none());
    }

    #[test]
    fn splits_page_and_function_queries() {
        let code = "<?php\n$q = \"SELECT * FROM users\";\nfunction log_it() {\n  $s = 'INSERT INTO logs VALUES (1)';\n}\n";
        let (items, bodies) = super::scan_source(code, "m").unwrap();
        let page = items.iter().find(|e| e.address == "m").unwrap();
        assert_eq!(bodies[&page.start].sql, ["SELECT * FROM users"]);
        assert_eq!(bodies[&3].sql, ["INSERT INTO logs VALUES (1)"]);
    }
}
