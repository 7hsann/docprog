mod app;
mod db;
mod js;
mod links;
mod php;
mod scan;

use std::{error::Error, fmt::Write, fs};

const INSTRUCTIONS: &str = "This is a map, not the source. Before writing new code, search the registry for something reusable. If a function may fit, ask the user for that function only, by address. Do not guess what its body does. A `?` marks an uncertain link. Add a `///` line to new functions.";

fn main() -> Result<(), Box<dyn Error>> {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_app_id("docprog")
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/docprog.png"))?),
        ..Default::default()
    };
    eframe::run_native("docprog", options, Box::new(|cc| {
        app::style(&cc.egui_ctx);
        Ok(Box::new(app::App::default()))
    }))?;
    Ok(())
}

fn watch(
    root: &std::path::Path,
    on: &std::sync::atomic::AtomicBool,
    refresh: &std::sync::atomic::AtomicBool,
    mut on_build: impl FnMut(&[links::FileMap], std::collections::HashMap<String, links::Info>, String),
) -> Result<(), Box<dyn Error>> {
    let mut last = Vec::new();
    let (tx, rx) = std::sync::mpsc::channel::<notify::Result<notify::Event>>();
    let mut watcher = notify::recommended_watcher(tx)?;
    // shortcut: also watches target/, watch folder by folder if the inotify limit is hit
    notify::Watcher::watch(&mut watcher, root, notify::RecursiveMode::Recursive)?;
    let info = build(root, &mut last)?;
    on_build(&last, info, String::new());
    let mut names = std::collections::BTreeSet::new();

    let mut changed = false;
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(500)) {
            // access events come from our own file reads, so they would loop forever
            Ok(event) => {
                if let Ok(e) = event {
                    if !e.kind.is_access() {
                        for p in e.paths.iter().filter(|p| relevant(root, p)) {
                            changed = true;
                            names.insert(p.strip_prefix(root).unwrap_or(p).display().to_string());
                        }
                    }
                }
            }
            // quiet for 500 ms
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let forced = refresh.swap(false, std::sync::atomic::Ordering::Relaxed);
                if forced || (changed && on.load(std::sync::atomic::Ordering::Relaxed)) {
                    changed = false;
                    match build(root, &mut last) {
                        Ok(info) => {
                            let list: Vec<String> = std::mem::take(&mut names).into_iter().take(5).collect();
                            let watching = on.load(std::sync::atomic::Ordering::Relaxed);
                            on_build(&last, info, if watching { list.join("\n") } else { String::new() });
                        }
                        Err(e) => eprintln!("build failed: {e}"),
                    }
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
}

const STALE: &str = " [stale: last good copy]";

fn relevant(root: &std::path::Path, path: &std::path::Path) -> bool {
    let rel = path.strip_prefix(root).unwrap_or(path);
    if rel == std::path::Path::new(".docprog/NOTES.md") || rel == std::path::Path::new(".docprog/notes.json") {
        return true;
    }
    !rel.iter().any(|p| p == "target" || p == ".git" || p == ".docprog")
}

fn take_stale(last: &mut Vec<links::FileMap>, path: &str) -> Option<links::FileMap> {
    let i = last.iter().position(|f| f.path == path)?;
    let mut old = last.swap_remove(i);
    if !old.role.ends_with(STALE) {
        old.role.push_str(STALE);
    }
    Some(old)
}

fn build(root: &std::path::Path, last: &mut Vec<links::FileMap>) -> Result<std::collections::HashMap<String, links::Info>, Box<dyn Error>> {
    let mut schema = db::Schema::default();
    let mut files = Vec::new();
    let mut failed = String::new();

    // hidden folders (.git, .docprog) are skipped by default
    let walker = ignore::WalkBuilder::new(&root)
        .require_git(false)
        .sort_by_file_path(|a, b| a.cmp(b))
        .filter_entry(|e| !["target", "vendor", "node_modules"].iter().any(|d| e.file_name() == *d))
        .build();

    // .sql is read even when git skips it, dumps are often in .gitignore
    let sql_files = ignore::WalkBuilder::new(root)
        .git_ignore(false)
        .git_exclude(false)
        .git_global(false)
        .sort_by_file_path(|a, b| a.cmp(b))
        .filter_entry(|e| e.file_name() != "target")
        .build();
    for entry in sql_files {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "sql") {
            continue;
        }
        let rel = path.strip_prefix(root)?.display().to_string();
        match fs::read_to_string(path) {
            Ok(sql) => schema.add(&rel, &sql),
            Err(e) => writeln!(failed, "- {rel}: {e}")?,
        }
    }

    for entry in walker {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "html" || e == "css") {
            let path = path.strip_prefix(root)?.display().to_string();
            files.push(links::FileMap { path, role: String::new(), items: Vec::new(), bodies: Default::default() });
            continue;
        }
        if path.extension().is_none_or(|e| e != "rs" && e != "php" && e != "js") || path.to_string_lossy().ends_with(".min.js") {
            continue;
        }
        let rel = path.strip_prefix(&root)?;
        let parsed = fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|code| {
                if rel.extension().is_some_and(|e| e == "js") {
                    let (items, bodies) = js::scan_source(&code, &js::module(rel)).ok_or("JavaScript syntax error")?;
                    let path = rel.display().to_string();
                    return Ok(links::FileMap { path, role: String::new(), items, bodies });
                }
                if rel.extension().is_some_and(|e| e == "php") {
                    let (items, bodies) = php::scan_source(&code, &php::module(rel)).ok_or("PHP syntax error")?;
                    let path = rel.display().to_string();
                    return Ok(links::FileMap { path, role: String::new(), items, bodies });
                }
                let items = scan::scan_source(&code, &scan::module_path(rel))
                    .map_err(|e| e.to_string())?;
                let (role, bodies) = links::bodies(&code).map_err(|e| e.to_string())?;
                Ok(links::FileMap { path: rel.display().to_string(), role, items, bodies })
            });
        match parsed {
            Ok(file) => files.push(file),
            Err(e) => {
                writeln!(failed, "- {}: {e}", rel.display())?;
                files.extend(take_stale(last, &rel.display().to_string()));
            }
        }
    }

    let project = fs::read_to_string(root.join(".docprog/NOTES.md")).unwrap_or_default();
    let json = fs::read_to_string(root.join(".docprog/notes.json")).unwrap_or_default();
    let notes: std::collections::BTreeMap<String, String> = if json.trim().is_empty() {
        Default::default()
    } else {
        serde_json::from_str(&json).map_err(|e| format!("notes.json: {e}"))?
    };
    let (map, info) = links::render(&files, &notes, &schema);
    let mut out = format!(
        "# Project map\n\n{INSTRUCTIONS}\n\n## Project notes\n{}\n\n{}",
        project.trim(),
        map,
    );
    if !failed.is_empty() {
        write!(out, "\n## Files not parsed\n{failed}")?;
    }
    let lost: String = notes
        .iter()
        .filter(|(a, _)| !files.iter().flat_map(|f| &f.items).any(|e| &e.address == *a))
        .map(|(a, n)| format!("- {a}: {n}\n"))
        .collect();
    if !lost.is_empty() {
        write!(out, "\n## Lost notes\n{lost}")?;
    }
    *last = files;
    let dir = root.join(".docprog");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("CONTEXT.md"), out)?;
    println!("wrote {}", dir.join("CONTEXT.md").display());
    Ok(info)
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_gitignored_sql() {
        let root = std::env::temp_dir().join(format!("docprog-sql-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".gitignore"), "a.sql\n").unwrap();
        std::fs::write(root.join("a.sql"), "CREATE TABLE users (id int);").unwrap();
        super::build(&root, &mut Vec::new()).unwrap();
        let map = std::fs::read_to_string(root.join(".docprog/CONTEXT.md")).unwrap();
        assert!(map.contains("### users"), "{map}");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn ignores_own_output() {
        let root = std::path::Path::new("/p/target/app");
        assert!(super::relevant(root, &root.join("src/a.rs")));
        assert!(!super::relevant(root, &root.join(".docprog/CONTEXT.md")));
        assert!(super::relevant(root, &root.join(".docprog/NOTES.md")));
    }
}


