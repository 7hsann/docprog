use eframe::egui;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

struct Row {
    address: String,
    file: String,
    line: usize,
    end: usize,
    info: crate::links::Info,
}

type Update = Result<(Vec<Row>, String), String>;

#[derive(Default)]
pub struct App {
    rx: Option<mpsc::Receiver<Update>>,
    rows: Vec<Row>,
    search: String,
    status: String,
    path: String,
    builds: usize,
    watch: Arc<AtomicBool>,
    selected: Option<String>,
    note: Option<(String, String)>, // function address, note text
    notice: Option<(String, std::time::Instant)>,
    project: Option<String>,
    database: String,
    paste: Option<String>, // pasted AI reply
    update: Arc<std::sync::Mutex<(bool, String)>>, // is new, hover text
    show_database: bool,
    refresh: Arc<AtomicBool>,
}

fn rows(
    files: &[crate::links::FileMap],
    info: &std::collections::HashMap<String, crate::links::Info>,
) -> Vec<Row> {
    files
        .iter()
        .flat_map(|f| {
            f.items.iter().filter(|e| e.kind == "fn").map(move |e| Row {
                address: e.address.clone(),
                file: f.path.clone(),
                line: e.start,
                end: e.end,
                info: info.get(&e.address).cloned().unwrap_or_default(),
            })
        })
        .collect()
}

fn editor(default: &str, file: &std::path::Path, line: usize) -> (&'static str, Vec<std::ffi::OsString>) {
    let mut at = file.as_os_str().to_owned();
    at.push(format!(":{line}"));
    match default {
        "code.desktop" => ("code", vec!["-g".into(), at]),
        "codium.desktop" => ("codium", vec!["-g".into(), at]),
        "xed.desktop" | "org.x.editor.desktop" => ("xed", vec![format!("+{line}").into(), file.into()]),
        _ => ("xdg-open", vec![file.into()]),
    }
}

fn open(file: &std::path::Path, line: usize) -> Result<(), String> {
    let default = std::process::Command::new("xdg-mime")
        .args(["query", "default", "text/plain"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let (program, args) = editor(default.trim(), file, line);
    let mut child = std::process::Command::new(program)
        .args(args)
        .spawn()
        .map_err(|e| format!("cannot open {program}: {e}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

type Notes = std::collections::BTreeMap<String, String>;

// a missing file is empty, any other error must stop us before we overwrite
fn read_text(path: &std::path::Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", path.display())),
        text => Ok(text.unwrap_or_default()),
    }
}

fn write_text(path: &std::path::Path, text: &str) -> Result<(), String> {
    path.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(path, text))
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn read_notes(root: &std::path::Path) -> Result<Notes, String> {
    let json = read_text(&root.join(".docprog/notes.json"))?;
    if json.trim().is_empty() {
        return Ok(Notes::new());
    }
    serde_json::from_str(&json).map_err(|e| format!("notes.json: {e}"))
}

fn save_note(root: &std::path::Path, address: &str, note: &str) -> Result<(), String> {
    let mut notes = read_notes(root)?;
    if note.trim().is_empty() {
        notes.remove(address);
    } else {
        notes.insert(address.to_string(), note.to_string());
    }
    let json = serde_json::to_string_pretty(&notes).map_err(|e| e.to_string())?;
    write_text(&root.join(".docprog/notes.json"), &json)
}

fn cut_lines(text: &str, start: usize, end: usize) -> String {
    let count = (end + 1).saturating_sub(start);
    text.lines().skip(start.saturating_sub(1)).take(count).collect::<Vec<_>>().join("\n")
}

fn wanted<'a>(reply: &str, known: &[&'a str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    for word in reply.split(|c: char| c.is_whitespace() || ",;()[]{}<>\"'*".contains(c)) {
        let word = word.trim_end_matches(['.', ':', '?', '!']);
        let quoted = word.starts_with('`');
        let word = word.trim_matches('`').trim_end_matches(['.', ':']);
        let Some(&hit) = known.iter().find(|a| **a == word) else { continue };
        // a plain word like "main" counts only in backticks
        if (quoted || hit.contains("::")) && !out.contains(&hit) {
            out.push(hit);
        }
    }
    out
}

fn newer(latest: &str, current: &str) -> bool {
    let nums = |v: &str| v.trim_start_matches('v').split('.').map(|n| n.parse().unwrap_or(0)).collect::<Vec<u32>>();
    nums(latest) > nums(current)
}

fn check_update(state: Arc<std::sync::Mutex<(bool, String)>>, ctx: egui::Context) {
    *state.lock().unwrap() = (false, "Checking for update".into());
    std::thread::spawn(move || {
        let json = std::process::Command::new("curl")
            .args(["-sfL", "--max-time", "10", "https://api.github.com/repos/7hsann/docprog/releases/latest"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok());
        let current = env!("CARGO_PKG_VERSION");
        *state.lock().unwrap() = match json.as_ref().and_then(|j| j["tag_name"].as_str()) {
            Some(tag) if newer(tag, current) => (true, format!("New version {tag}. Click to download")),
            Some(_) => (false, format!("Up to date ({current}). Click to check again")),
            None => (false, "Update check failed. Click to retry".into()),
        };
        ctx.request_repaint();
    });
}

// the map already has this text, so show it instead of passing the schema around
fn database_section(map: &str) -> &str {
    let start = map.rfind("\n## Database\n").map_or(map.len(), |i| i + 1);
    let rest = &map[start..];
    &rest[..rest.find("\n## Registry\n").unwrap_or(rest.len())]
}

const ACCENT: egui::Color32 = egui::Color32::from_rgb(77, 163, 255);
const BG: egui::Color32 = egui::Color32::from_rgb(12, 18, 36);
const LINE: egui::Color32 = egui::Color32::from_rgb(40, 52, 84);
const ORANGE: egui::Color32 = egui::Color32::from_rgb(240, 165, 60);
const GREEN: egui::Color32 = egui::Color32::from_rgb(47, 184, 76);


pub fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut fonts = egui::FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 4.0);
        s.spacing.button_padding = egui::vec2(4.0, 4.0);
        s.spacing.interact_size.y = 28.0;
        s.visuals.panel_fill = BG;
        s.visuals.window_fill = egui::Color32::from_rgb(20, 28, 52); // popup
        s.visuals.extreme_bg_color = egui::Color32::from_rgb(7, 11, 24); // code box
        s.visuals.hyperlink_color = egui::Color32::from_rgb(140, 190, 255);
        s.visuals.selection.bg_fill = ACCENT.gamma_multiply(0.3);
        s.visuals.selection.stroke.color = ACCENT;
        s.visuals.weak_text_color = Some(egui::Color32::from_rgb(160, 160, 174));
        s.visuals.widgets.noninteractive.bg_stroke.color = LINE;
        let w = &mut s.visuals.widgets;
        for v in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            v.weak_bg_fill = egui::Color32::TRANSPARENT;
            v.bg_stroke = egui::Stroke::NONE;
        }
        w.hovered.fg_stroke.color = ACCENT;
        w.active.fg_stroke.color = egui::Color32::from_rgb(232, 232, 238);
        w.noninteractive.fg_stroke.color = egui::Color32::from_rgb(232, 232, 238);
    });
}

fn tab(ui: &mut egui::Ui, active: bool, icon: &str, hint: &str) -> bool {
    let visuals = ui.visuals();
    let color = if active { ACCENT } else { visuals.weak_text_color() };
    let text = egui::RichText::new(icon).size(16.0).color(color);
    let response = ui.add(egui::Button::new(text).frame(false)).on_hover_text(hint);
    if active {
        let line = egui::Stroke::new(2.0, ACCENT);
        ui.painter().hline(response.rect.x_range(), response.rect.bottom(), line);
    }
    response.clicked()
}

// module path dim, function name bright
fn name_job(ui: &egui::Ui, address: &str, on: bool) -> egui::text::LayoutJob {
    let cut = address.rfind("::").map_or(0, |i| i + 2);
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let dim = ui.visuals().weak_text_color();
    let bright = if on { ACCENT } else { ui.visuals().strong_text_color() };
    let mut job = egui::text::LayoutJob::default();
    job.append(&address[..cut], 0.0, egui::TextFormat::simple(font.clone(), dim));
    job.append(&address[cut..], 0.0, egui::TextFormat::simple(font, bright));
    job
}

fn filter_tables(section: &str, needle: &str) -> String {
    let mut blocks = section.split("\n### ");
    let mut out = blocks.next().unwrap_or_default().to_string();
    for block in blocks.filter(|b| b.to_lowercase().contains(needle)) {
        out.push_str("\n### ");
        out.push_str(block);
    }
    out
}

fn icon_button(ui: &mut egui::Ui, enabled: bool, icon: &str, hint: &str, on: bool) -> bool {
    let text = egui::RichText::new(icon).size(16.0);
    let text = if on { text.color(ACCENT) } else { text };
    ui.add_enabled(enabled, egui::Button::new(text))
        .on_hover_text(hint)
        .on_disabled_hover_text(hint)
        .clicked()
}

impl App {
    fn list(&mut self, ui: &mut egui::Ui, next: &mut Option<String>) {
        use egui_phosphor::regular as icon;
        let tables = self.database.matches("\n### ").count();
        let mut all = None;
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.weak(format!("{} {}   {} {}", icon::FUNCTION, self.rows.len(), icon::DATABASE, tables))
                .on_hover_text("Total functions and tables");
            if icon_button(ui, true, icon::ARROWS_OUT_LINE_VERTICAL, "Expand all", false) {
                all = Some(true);
            }
            if icon_button(ui, true, icon::ARROWS_IN_LINE_VERTICAL, "Collapse all", false) {
                all = Some(false);
            }
            if self.rx.is_some() {
                let map = std::path::Path::new(&self.path).join(".docprog/CONTEXT.md");
                if let Ok(m) = std::fs::metadata(map) {
                    ui.weak(format!("{} {} KB", icon::FILE_TEXT, m.len().div_ceil(1024)))
                        .on_hover_text(format!("CONTEXT.md size, about {} tokens", m.len() / 4));
                }
            }
        });
        ui.horizontal(|ui| {
            if tab(ui, !self.show_database, icon::FUNCTION, "Functions") {
                self.show_database = false;
            }
            if tab(ui, self.show_database, icon::DATABASE, "Database") {
                self.show_database = true;
            }
        });
        ui.add_space(12.0);
        let needle = self.search.to_lowercase();
        // searching opens every group
        let open = if needle.is_empty() { all } else { Some(true) };
        egui::ScrollArea::vertical()
            .id_salt(self.show_database)
            .auto_shrink(false)
            .show(ui, |ui| {
                if self.show_database {
                    let text = filter_tables(&self.database, &needle);
                    let mut blocks = text.split("\n### ");
                    ui.weak(blocks.next().unwrap_or_default().trim_start_matches("## Database\n"));
                    for block in blocks {
                        let (name, body) = block.split_once('\n').unwrap_or((block, ""));
                        egui::CollapsingHeader::new(name)
                            .id_salt((name, needle.is_empty()))
                            .open(open)
                            .show(ui, |ui| ui.monospace(body.trim_end()));
                    }
                    return;
                }
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                let shown: Vec<&Row> = self
                    .rows
                    .iter()
                    .filter(|r| r.address.to_lowercase().contains(&needle))
                    .collect();
                for group in shown.chunk_by(|a, b| a.file == b.file) {
                    let file = &group[0].file;
                    egui::CollapsingHeader::new(format!("{file}  ({})", group.len()))
                        .id_salt((file, needle.is_empty()))
                        .open(open)
                        .show(ui, |ui| {
                            for row in group {
                                let on = self.selected.as_ref() == Some(&row.address);
                                let short = row.address.rsplit("::").next().unwrap_or(&row.address);
                                let name = name_job(ui, short, on);
                                if ui.add(egui::Button::new(name)).on_hover_text(&row.address).clicked() {
                                    *next = Some(row.address.clone());
                                }
                            }
                        });
                }
            });
    }
    fn scan(&mut self, ctx: egui::Context) {
        let Some(root) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        // the old folder stops rebuilding, the new one starts with watch off
        self.watch.store(false, Ordering::Relaxed);
        self.watch = Arc::default();
        let watch = self.watch.clone();
        self.refresh = Arc::default();
        let refresh = self.refresh.clone();
        let (tx, rx) = mpsc::channel::<Update>();
        self.rx = Some(rx);
        self.rows.clear();
        self.selected = None;
        self.project = None;
        self.note = None;
        self.database.clear();
        self.path = root.display().to_string();
        self.builds = 0;
        self.status = "scanning".to_string();
        std::thread::spawn(move || {
            let run = || -> Result<(), Box<dyn std::error::Error>> {
                let root = std::fs::canonicalize(&root)?;
                crate::watch(&root, &watch, &refresh, |files, info, names| {
                    tx.send(Ok((rows(files, &info), names))).ok();
                    ctx.request_repaint();
                })
            };
            if let Err(e) = run() {
                tx.send(Err(e.to_string())).ok();
                ctx.request_repaint();
            }
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        while let Some(update) = self.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            match update {
                Ok((rows, names)) => {
                    if !names.is_empty() {
                        self.notice = Some((names, std::time::Instant::now()));
                    }
                    self.status.clear();
                    self.rows = rows;
                    let file = std::path::Path::new(&self.path).join(".docprog/CONTEXT.md");
                    let map = read_text(&file).unwrap_or_default();
                    self.database = database_section(&map).to_string();
                }
                Err(e) => self.status = e,
            }
        }
        let width = ui.available_width();
        let mut next = None;

                egui::Panel::top("title").show_separator_line(false).show(ui, |ui| {
            use egui_phosphor::regular as icon;
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.heading("docprog");
                ui.add_space(12.0);
                ui.scope(|ui| {
                    ui.set_max_width(width * 0.3);
                    ui.add(egui::Label::new(&self.path).truncate());
                });
                let scanned = self.rx.is_some();
                let on = self.watch.load(Ordering::Relaxed);
                if icon_button(ui, true, icon::FOLDER_OPEN, "Scan a folder", false) {
                    self.scan(ui.ctx().clone());
                }
                if icon_button(ui, scanned, icon::NOTE_PENCIL, "Project notes", false) {
                    self.paste = None;
                    self.note = None;   // <-- add only this line
                    let file = std::path::Path::new(&self.path).join(".docprog/NOTES.md");
                    match read_text(&file) {
                        Ok(text) => self.project = Some(text),
                        Err(e) => self.status = e,
                    }
                }
                if icon_button(ui, scanned, icon::CLIPBOARD_TEXT, "Paste AI request", self.paste.is_some()) {
                    self.paste = match self.paste {
                        Some(_) => None,
                        None => Some(arboard::Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_default()),
                    };
                }
                if icon_button(ui, scanned, icon::ARROWS_CLOCKWISE, "Refresh", false) {
                    self.refresh.store(true, Ordering::Relaxed);
                }
                let eye = if on { icon::EYE } else { icon::EYE_SLASH };
                let hint = if on { "Watch is on" } else { "Watch is off" };
                if icon_button(ui, scanned, eye, hint, on) {
                    self.watch.store(!on, Ordering::Relaxed);
                }
                let (new, hint) = self.update.lock().unwrap().clone();
                if hint.is_empty() {
                    check_update(self.update.clone(), ui.ctx().clone());
                }
                if icon_button(ui, true, icon::DOWNLOAD_SIMPLE, &hint, new) {
                    if new {
                        let page = "https://github.com/7hsann/docprog/releases/latest";
                        if let Err(e) = std::process::Command::new("xdg-open").arg(page).spawn() {
                            self.status = e.to_string();
                        }
                    } else {
                        check_update(self.update.clone(), ui.ctx().clone());
                    }
                }
                let (rect, dot) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 4.0, if on { GREEN } else { LINE });
                dot.on_hover_text(if on { "Live" } else { "Not live" });
                self.notice.take_if(|n| n.1.elapsed().as_secs() >= 5);
                let mut close = false;
                if let Some((names, _)) = &self.notice {
                    egui::Area::new(egui::Id::unique("notice"))
                        .order(egui::Order::Foreground)
                        .fixed_pos(rect.left_bottom() + egui::vec2(-32.0, 12.0))
                        .show(ui.ctx(), |ui| {
                            egui::Frame::popup(ui.style()).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(names.as_str());
                                    close = icon_button(ui, true, egui_phosphor::regular::X, "Close", false);
                                });
                            });
                        });
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
                }
                if close {
                    self.notice = None;
                }
                ui.add_space(12.0);
                ui.label(egui::RichText::new(icon::MAGNIFYING_GLASS).size(16.0));
                ui.add_sized(
                    [ui.available_width() - 32.0, ui.spacing().interact_size.y],
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("search functions and tables")
                        .frame(egui::Frame::NONE)
                        .align(egui::Align2::LEFT_CENTER)
                );
                if !self.search.is_empty() && icon_button(ui, true, icon::X, "Clear search", false) {
                    self.search.clear();
                }
            });
            if !self.status.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &self.status);
            }
            ui.add_space(8.0);
        });

        egui::Panel::right("detail").exact_size(width * 0.7).show(ui, |ui| {
            use egui_phosphor::regular as icon;
            ui.add_space(8.0);
            if let Some(reply) = &mut self.paste {
                let root = std::path::Path::new(&self.path);
                let known: Vec<&str> = self.rows.iter().map(|r| r.address.as_str()).collect();
                let found = wanted(reply, &known);
                let changed = |p: std::path::PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
                let built = changed(root.join(".docprog/CONTEXT.md"));
                let picked: Vec<(&Row, String)> = self
                    .rows
                    .iter()
                    .filter(|r| found.contains(&r.address.as_str()))
                    .map(|r| {
                        let code = std::fs::read_to_string(root.join(&r.file))
                            .map(|t| cut_lines(&t, r.line, r.end))
                            .unwrap_or_else(|e| e.to_string());
                        (r, code)
                    })
                    .collect();
                let mut close = false;
                ui.horizontal(|ui| {
                    ui.strong(format!("{} found", picked.len()));
                    if picked.iter().any(|(r, _)| changed(root.join(&r.file)) > built) {
                        ui.colored_label(ORANGE, icon::WARNING).on_hover_text("File changed. Refresh first");
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close = icon_button(ui, true, icon::X, "Close", false);
                        if icon_button(ui, !picked.is_empty(), icon::COPY, "Copy all", false) {
                            let out: String = picked
                                .iter()
                                .map(|(r, code)| format!("### {}  ({}:{})\n```\n{code}\n```\n\n", r.address, r.file, r.line))
                                .collect();
                            ui.ctx().copy_text(out);
                        }
                    });
                });
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    egui::CollapsingHeader::new("pasted reply").default_open(true).show(ui, |ui| {
                        ui.add(egui::TextEdit::multiline(reply).desired_width(f32::INFINITY));
                    });
                    for (r, code) in &picked {
                        ui.add_space(12.0);
                        ui.strong(&r.address);
                        ui.weak(format!("{}:{}", r.file, r.line));
                        ui.add(egui::TextEdit::multiline(&mut code.as_str()).code_editor().desired_width(f32::INFINITY));
                    }
                });
                if close {
                    self.paste = None;
                }
                return;
            }
            let selected = self.selected.as_deref();
            let Some(row) = self.rows.iter().find(|r| Some(r.address.as_str()) == selected) else {
                return;
            };
            let root = std::path::Path::new(&self.path);
            let file = root.join(&row.file);
            let (module, name) = row.address.rsplit_once("::").unwrap_or(("", &row.address));
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(ui, true, icon::ARROW_SQUARE_OUT, "Open in editor", false) {
                        if let Err(e) = open(&file, row.line) {
                            self.status = e;
                        }
                    }
                    if icon_button(ui, true, icon::NOTE, "Function note", false) {
                        self.paste = None;
                        match read_notes(root) {
                            Ok(notes) => {
                                let text = notes.get(&row.address).cloned().unwrap_or_default();
                                self.note = Some((row.address.clone(), text));
                            }
                            Err(e) => self.status = e,
                        }
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(name).size(18.0).strong()).truncate());
                    });
                });
            });
            ui.label(egui::RichText::new(format!("{}:{}", row.file, row.line)).size(13.0).weak());
            ui.label(egui::RichText::new(module).size(13.0).weak());
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.add_space(12.0);
                let code = std::fs::read_to_string(&file)
                    .map(|text| cut_lines(&text, row.line, row.end))
                    .unwrap_or_else(|e| e.to_string());
                let changed = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
                ui.horizontal(|ui| {
                    if icon_button(ui, true, icon::COPY, "Copy code", false) {
                        ui.ctx().copy_text(code.clone());
                    }
                    if changed(&file) > changed(&root.join(".docprog/CONTEXT.md")) {
                        ui.colored_label(ui.visuals().error_fg_color, icon::WARNING)
                            .on_hover_text("File changed. Refresh first, lines may be wrong");
                    }
                });
                ui.add(
                    egui::TextEdit::multiline(&mut code.as_str())
                        .code_editor()
                        .desired_width(f32::INFINITY),
                );
                for (mark, color, hint, list) in [
                    (icon::ARROW_RIGHT, ACCENT, "Calls", &row.info.calls),
                    (icon::ARROW_LEFT, GREEN, "Called by", &row.info.called_by),
                ] {
                    ui.add_space(12.0);
                    ui.colored_label(color, mark).on_hover_text(hint);
                    for item in list {
                        if ui.link(item).clicked() {
                            next = Some(item.trim_end_matches(" ?").to_string());
                        }
                    }
                }
                ui.add_space(12.0);
                ui.colored_label(ORANGE, icon::DATABASE).on_hover_text("Database");
                for item in &row.info.db {
                    ui.label(item);
                }
                ui.add_space(24.0);
            });
        });

        // takes what is left, about 40%
        egui::CentralPanel::default().show(ui, |ui| {
            use egui_phosphor::regular as icon;
            
            if let Some((address, text)) = &mut self.note {
                ui.add_space(12.0);
                ui.weak(address.as_str());
                ui.add(egui::TextEdit::multiline(text).hint_text("write a note").desired_width(f32::INFINITY));
                let (save, close) = ui
                    .horizontal(|ui| (
                        icon_button(ui, true, icon::FLOPPY_DISK, "Save note", false),
                        icon_button(ui, true, icon::X, "Close", false),
                    ))
                    .inner;
                if save {
                    match save_note(std::path::Path::new(&self.path), address, text) {
                        Ok(()) => self.refresh.store(true, Ordering::Relaxed),
                        Err(e) => self.status = e,
                    }
                }
                if close {
                    self.note = None;
                }
                return;
            }
            if let Some(text) = &mut self.project {
                ui.add_space(12.0);
                ui.weak("project notes");
                ui.add(egui::TextEdit::multiline(text).hint_text("write a note").desired_width(f32::INFINITY));
                let (save, close) = ui
                    .horizontal(|ui| (
                        icon_button(ui, true, icon::FLOPPY_DISK, "Save note", false),
                        icon_button(ui, true, icon::X, "Close", false),
                    ))
                    .inner;
                if save {
                    let file = std::path::Path::new(&self.path).join(".docprog/NOTES.md");
                    match write_text(&file, text) {
                        Ok(()) => self.refresh.store(true, Ordering::Relaxed),
                        Err(e) => self.status = e,
                    }
                }
                if close {
                    self.project = None;
                }
                return;
            }
            self.list(ui, &mut next);
        });

        if let Some(address) = next {
            self.paste = None;
            self.selected = Some(address);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn search_keeps_matching_tables() {
        let section = "## Database\n### users\ncolumns: id\n### logs\ncolumns: at";
        assert_eq!(super::filter_tables(section, "user"), "## Database\n### users\ncolumns: id");
    }
    #[test]
    fn picks_editor_command() {
        let (program, args) = super::editor("code.desktop", std::path::Path::new("a.rs"), 7);
        assert_eq!((program, args[1].to_str()), ("code", Some("a.rs:7")));
    }
    #[test]
    fn finds_wanted_functions() {
        let found = super::wanted("Send `main` and a::b. add more", &["main", "a::b", "x::add"]);
        assert_eq!(found, ["main", "a::b"]);
    }
    #[test]
    fn compares_versions() {
        assert!(super::newer("v0.1.10", "0.1.9"));
        assert!(!super::newer("v0.2.0", "0.2.0"));
    }
    #[test]
    fn cuts_function_lines() {
        assert_eq!(super::cut_lines("a\nb\nc\nd", 2, 3), "b\nc");
    }
    #[test]
    fn cuts_out_database_section() {
        let map = "notes\n## Database\nold\n## Files\n\n## Database\nusers\n## Registry\nx";
        assert_eq!(super::database_section(map), "## Database\nusers");
    }
    #[test]
    fn saving_a_note_keeps_the_others() {
        let root = std::env::temp_dir().join(format!("docprog-notes-{}", std::process::id()));
        super::save_note(&root, "a", "one").unwrap();
        super::save_note(&root, "b", "two").unwrap();
        assert_eq!(super::read_notes(&root).unwrap().len(), 2);
        std::fs::write(root.join(".docprog/notes.json"), "broken").unwrap();
        assert!(super::save_note(&root, "c", "three").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
