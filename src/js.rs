use crate::links::Body;
use crate::php::{doc, finish, flat, Found};
use crate::scan::Entry;
use std::collections::HashMap;
use std::path::Path;
use tree_sitter::{Node, Parser};

// keeps ".js", so app.js and app.php do not share an address
pub fn module(rel: &Path) -> String {
    let parts: Vec<_> = rel.iter().map(|p| p.to_string_lossy()).collect();
    parts.join("::")
}

pub fn scan_source(code: &str, module: &str) -> Option<(Vec<Entry>, HashMap<usize, Body>)> {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_javascript::LANGUAGE.into()).ok()?;
    let tree = parser.parse(code, None)?;
    if tree.root_node().has_error() {
        return None;
    }
    let mut found = Found::default();
    walk(tree.root_node(), code, module, 0, &mut found);
    Some(finish(found, code, module))
}

fn walk(node: Node, code: &str, owner: &str, mut function: usize, found: &mut Found) {
    let line = node.start_position().row + 1;
    let source = |n: Node| &code[n.byte_range()];
    let text = |field: &str| node.child_by_field_name(field).map(source);
    match node.kind() {
        "string" | "template_string" => {
            let sql = source(node).trim_matches(['"', '\'', '`']);
            if crate::db::is_query(sql) {
                let body = found.body(function, line);
                body.steps.push(format!("query: {}", flat(sql)));
                body.sql.push(sql.to_string());
            }
        }
        "call_expression" => {
            if let Some(target) = node.child_by_field_name("function") {
                if target.kind() == "identifier" {
                    found.body(function, line).call(source(target).to_string(), None, false);
                } else if let Some(name) = target.child_by_field_name("property") {
                    let this = target.child_by_field_name("object").is_some_and(|o| o.kind() == "this");
                    let own = this.then(|| "Self".to_string());
                    found.body(function, line).call(source(name).to_string(), own, true);
                }
            }
        }
        "if_statement" | "switch_statement" | "while_statement" => {
            let word = node.kind().trim_end_matches("_statement");
            let condition = flat(text("condition").or_else(|| text("value")).unwrap_or_default());
            found.body(function, line).steps.push(format!("{word} {condition}"));
        }
        "for_statement" | "for_in_statement" => {
            let head = flat(source(node).lines().next().unwrap_or_default());
            found.body(function, line).steps.push(head);
        }
        "return_statement" => {
            found.body(function, line).steps.push(flat(source(node)));
        }
        _ => {}
    }

    // (kind, name, the node that holds the body)
    let item = match node.kind() {
        "function_declaration" | "generator_function_declaration" | "method_definition" => {
            node.child_by_field_name("name").map(|n| ("fn", n, node))
        }
        "class_declaration" => node.child_by_field_name("name").map(|n| ("class", n, node)),
        // const a = () => {}, { a: function () {} }, window.a = () => {}
        "variable_declarator" | "pair" | "assignment_expression" => {
            let (name, value) = match node.kind() {
                "variable_declarator" => ("name", "value"),
                "pair" => ("key", "value"),
                _ => ("left", "right"),
            };
            let value = node
                .child_by_field_name(value)
                .filter(|v| matches!(v.kind(), "arrow_function" | "function_expression"));
            node.child_by_field_name(name)
                .map(|n| n.child_by_field_name("property").unwrap_or(n))
                .zip(value)
                .map(|(n, v)| ("fn", n, v))
        }
        _ => None,
    };

    let mut owner = owner.to_string();
    if let Some((kind, name, holder)) = item {
        owner = format!("{owner}::{}", source(name));
        let start = name.start_position().row + 1;
        let body = holder.child_by_field_name("body").map_or(node.end_byte(), |b| b.start_byte());
        let sig = if kind == "fn" {
            function = start;
            let words: Vec<&str> = code[node.start_byte()..body].split_whitespace().collect();
            words.join(" ")
        } else {
            String::new()
        };
        // the /** */ block sits above "export const", not above the name
        let mut outer = node;
        while let Some(parent) = outer.parent().filter(|p| {
            matches!(
                p.kind(),
                "export_statement" | "lexical_declaration" | "variable_declaration" | "expression_statement"
            )
        }) {
            outer = parent;
        }
        found.items.push(Entry {
            kind,
            address: owner.clone(),
            start,
            end: node.end_position().row + 1,
            sig,
            why: doc(outer, code),
        });
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk(child, code, &owner, function, found);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_arrows_and_methods() {
        let code = "/** Saves. */\nexport const save = async (a) => { load(); };\nclass User { name() { return this.id(); } }\n";
        let (items, _) = super::scan_source(code, "m").unwrap();
        let names: Vec<&str> = items.iter().map(|e| e.address.as_str()).collect();
        assert_eq!(names, ["m::save", "m::User", "m::User::name"]);
        assert_eq!((items[0].start, items[0].why.as_str()), (2, "Saves."));
    }
}
