use sqlparser::ast::{AlterTableOperation as Op, ObjectName, ObjectType, Statement, TableConstraint};
use sqlparser::dialect::MySqlDialect;
use sqlparser::parser::Parser;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

#[derive(Default)]
struct Table {
    columns: Vec<(String, String)>,
    links: Vec<String>,
}

#[derive(Default)]
pub struct Schema {
    tables: BTreeMap<String, Table>,
    skipped: Vec<String>,
}

fn name(n: &ObjectName) -> String {
    n.to_string().replace('`', "")
}

fn words(sql: &str) -> Vec<String> {
    sql.replace('`', "")
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

pub fn is_query(sql: &str) -> bool {
    let w = words(sql);
    let verbs = ["select", "insert", "update", "delete", "replace", "with"];
    w.first().is_some_and(|v| verbs.contains(&v.as_str()))
        && w.iter().any(|k| ["from", "into", "set"].contains(&k.as_str()))
}

impl Table {
    fn constraint(&mut self, c: &TableConstraint) {
        let text = c.to_string().replace('`', "");
        if text.contains("FOREIGN KEY") {
            self.links.push(text);
        }
    }
}

impl Schema {
    pub fn add(&mut self, file: &str, sql: &str) {
        let mut buf = String::new();
        for line in sql.lines() {
            let t = line.trim();
            if t.starts_with("--") || t.starts_with('#') {
                continue;
            }
            buf.push_str(line);
            buf.push('\n');
            if t.ends_with(';') {
                self.statement(file, &buf);
                buf.clear();
            }
        }
        self.statement(file, &buf);
    }

    // one statement at a time, so one bad line does not lose the whole file
    fn statement(&mut self, file: &str, sql: &str) {
        match Parser::parse_sql(&MySqlDialect {}, sql) {
            Ok(list) => list.iter().for_each(|s| self.apply(file, s)),
            Err(e) => {
                let up = sql.to_uppercase();
                if ["CREATE TABLE", "ALTER TABLE", "DROP TABLE"].iter().any(|k| up.contains(k)) {
                    self.skipped.push(format!("{file}: {e}"));
                }
            }
        }
    }

    fn apply(&mut self, file: &str, statement: &Statement) {
        match statement {
            Statement::CreateTable(c) => {
                let mut table = Table::default();
                for col in &c.columns {
                    table.columns.push((col.name.value.clone(), col.data_type.to_string()));
                }
                c.constraints.iter().for_each(|k| table.constraint(k));
                self.tables.insert(name(&c.name), table);
            }
            Statement::AlterTable(a) => {
                let Some(table) = self.tables.get_mut(&name(&a.name)) else {
                    self.skipped.push(format!("{file}: alter of unknown table {}", name(&a.name)));
                    return;
                };
                for op in &a.operations {
                    match op {
                        Op::AddColumn { column_def: col, .. } => {
                            table.columns.push((col.name.value.clone(), col.data_type.to_string()));
                        }
                        Op::DropColumn { column_names, .. } => {
                            table.columns.retain(|c| !column_names.iter().any(|d| d.value == c.0));
                        }
                        Op::AddConstraint { constraint, .. } => table.constraint(constraint),
                        Op::RenameColumn { .. }
                        | Op::ChangeColumn { .. }
                        | Op::RenameTable { .. }
                        | Op::DropForeignKey { .. } => self.skipped.push(format!("{file}: {op}")),
                        _ => {}
                    }
                }
            }
            Statement::Drop { object_type: ObjectType::Table, names, .. } => {
                for n in names {
                    self.tables.remove(&name(n));
                }
            }
            _ => {}
        }
    }

    // shortcut: "FROM a, b" only sees a, use sqlparser here if that matters
    pub fn uses(&self, sql: &str) -> BTreeSet<(&'static str, &str)> {
        let w = words(sql);
        let mut out = BTreeSet::new();
        let mut delete = w.first().is_some_and(|v| v == "delete");
        for (i, key) in w.iter().enumerate() {
            let mode = match key.as_str() {
                "from" if delete => {
                    delete = false;
                    "write"
                }
                "from" | "join" => "read",
                "into" | "update" => "write",
                _ => continue,
            };
            let Some(next) = w[i + 1..].iter().find(|n| *n != "ignore" && *n != "low_priority") else {
                continue;
            };
            let next = next.rsplit('.').next().unwrap_or(next);
            let found = self.tables.keys().find(|t| {
                t.rsplit('.').next().is_some_and(|t| t.eq_ignore_ascii_case(next))
            });
            if let Some(table) = found {
                out.insert((mode, table.as_str()));
            }
        }
        out
    }

    pub fn render(&self, used: &BTreeMap<(&str, &str), BTreeSet<&str>>) -> String {
        let mut out = String::from("## Database\nQueries built from pieces may be missed.\n");
        if self.tables.is_empty() {
            out.push_str("No tables found in .sql files.\n");
        }
        for (table, t) in &self.tables {
            let columns: Vec<String> = t.columns.iter().map(|(n, ty)| format!("{n} {ty}")).collect();
            let _ = writeln!(out, "\n### {table}\ncolumns: {}", columns.join(", "));
            for link in &t.links {
                let _ = writeln!(out, "link: {link}");
            }
            for mode in ["read", "write"] {
                if let Some(fns) = used.get(&(table.as_str(), mode)) {
                    let fns: Vec<&str> = fns.iter().copied().collect();
                    let _ = writeln!(out, "{mode} by: {}", fns.join(", "));
                }
            }
        }
        if !self.skipped.is_empty() {
            let _ = writeln!(out, "\nSkipped SQL:\n- {}", self.skipped.join("\n- "));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_table_use() {
        let mut s = super::Schema::default();
        s.add("a.sql", "CREATE TABLE users (id int);\nCREATE TABLE logs (id int);");
        let out: Vec<_> = s.uses("INSERT INTO logs SELECT id FROM `users`").into_iter().collect();
        assert_eq!(out, [("read", "users"), ("write", "logs")]);
    }
    #[test]
    fn reads_create_and_alter() {
        let mut schema = super::Schema::default();
        schema.add(
            "a.sql",
            "CREATE TABLE `users` (`id` int);\nCREATE TABLE posts (user_id int);\n\
             ALTER TABLE `users` ADD COLUMN name text;\n\
             ALTER TABLE posts ADD FOREIGN KEY (user_id) REFERENCES users (id);",
        );
        let out = schema.render(&Default::default());
        assert!(out.to_lowercase().contains("columns: id int, name text"), "{out}");
        assert!(out.contains("link: FOREIGN KEY"), "{out}");
    }
}
