mod links;
mod scan;

use std::{error::Error, fmt::Write, fs, path::PathBuf};

const INSTRUCTIONS: &str = "This is a map, not the source. Before writing new code, search the registry for something reusable. If a function may fit, ask the user for that function only, by address. Do not guess what its body does. A `?` marks an uncertain link. Add a `///` line to new functions.";

fn main() -> Result<(), Box<dyn Error>> {
    let root = PathBuf::from(std::env::args().nth(1).ok_or("usage: docprog <project folder>")?);
    if !root.is_dir() {
        return Err(format!("not a folder: {}", root.display()).into());
    }

    let mut files = Vec::new();
    let mut failed = String::new();

    // hidden folders (.git, .docprog) are skipped by default
    let walker = ignore::WalkBuilder::new(&root)
        .require_git(false)
        .sort_by_file_path(|a, b| a.cmp(b))
        .filter_entry(|e| e.file_name() != "target")
        .build();

    for entry in walker {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let rel = path.strip_prefix(&root)?;
        let parsed = fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|code| {
                let items = scan::scan_source(&code, &scan::module_path(rel))
                    .map_err(|e| e.to_string())?;
                let (role, bodies) = links::bodies(&code).map_err(|e| e.to_string())?;
                Ok(links::FileMap { path: rel.display().to_string(), role, items, bodies })
            });
        match parsed {
            Ok(file) => files.push(file),
            Err(e) => writeln!(failed, "- {}: {e}", rel.display())?,
        }
    }

    let mut out = format!("# Project map\n\n{INSTRUCTIONS}\n\n{}", links::render(&files));
    if !failed.is_empty() {
        write!(out, "\n## Files not parsed\n{failed}")?;
    }

    let dir = root.join(".docprog");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("CONTEXT.md"), out)?;
    println!("wrote {}", dir.join("CONTEXT.md").display());
    Ok(())
}
