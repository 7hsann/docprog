use eframe::egui;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

struct Row {
    address: String,
    file: String,
    line: usize,
    info: crate::links::Info,
}

type Update = Result<Vec<Row>, String>;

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
    note: String,
    project: Option<String>,
    database: String,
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
                info: info.get(&e.address).cloned().unwrap_or_default(),
            })
        })
        .collect()
}

fn open(file: &std::path::Path, line: usize) -> Result<(), String> {
    let mut child = std::process::Command::new("xed")
        .arg(format!("+{line}"))
        .arg(file)
        .spawn()
        .map_err(|e| format!("cannot open xed: {e}"))?;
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

// the map already has this text, so show it instead of passing the schema around
fn database_section(map: &str) -> &str {
    let start = map.rfind("\n## Database\n").map_or(map.len(), |i| i + 1);
    let rest = &map[start..];
    &rest[..rest.find("\n## Registry\n").unwrap_or(rest.len())]
}

const ACCENT: egui::Color32 = egui::Color32::from_rgb(30, 144, 255);
const BG: egui::Color32 = egui::Color32::from_rgb(12, 18, 36);
const LINE: egui::Color32 = egui::Color32::from_rgb(40, 52, 84);
const GREEN: egui::Color32 = egui::Color32::from_rgb(47, 184, 76);
const PURPLE: egui::Color32 = egui::Color32::from_rgb(154, 76, 232);
const ORANGE: egui::Color32 = egui::Color32::from_rgb(240, 149, 26);

pub fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut fonts = egui::FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 4.0);
        s.spacing.button_padding = egui::vec2(4.0, 4.0);
        s.spacing.interact_size.y = 28.0;
        s.visuals.hyperlink_color = s.visuals.text_color();
        s.visuals.selection.bg_fill = ACCENT.gamma_multiply(0.3);
        s.visuals.selection.stroke.color = ACCENT;
        s.visuals.panel_fill = BG;
        s.visuals.extreme_bg_color = BG;
        s.visuals.widgets.noninteractive.bg_stroke.color = LINE;
        let w = &mut s.visuals.widgets;
        for v in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            v.weak_bg_fill = egui::Color32::TRANSPARENT;
            v.bg_stroke = egui::Stroke::NONE;
        }
        w.hovered.fg_stroke.color = ACCENT;
        w.active.fg_stroke.color = ACCENT;
    });
}

fn tab(ui: &mut egui::Ui, active: bool, label: &str) -> bool {
    let visuals = ui.visuals();
    let color = if active { visuals.strong_text_color() } else { visuals.weak_text_color() };
    let text = egui::RichText::new(label).color(color);
    let response = ui.add(egui::Button::new(text).frame(false));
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
    let text = egui::RichText::new(icon).size(18.0);
    let text = if on { text.color(ACCENT) } else { text };
    ui.add_enabled(enabled, egui::Button::new(text))
        .on_hover_text(hint)
        .on_disabled_hover_text(hint)
        .clicked()
}

impl App {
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
        self.database.clear();
        self.path = root.display().to_string();
        self.builds = 0;
        self.status = "scanning".to_string();
        std::thread::spawn(move || {
            let run = || -> Result<(), Box<dyn std::error::Error>> {
                let root = std::fs::canonicalize(&root)?;
                crate::watch(&root, &watch, &refresh, |files, info| {
                    tx.send(Ok(rows(files, &info))).ok();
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
                Ok(rows) => {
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
                if icon_button(ui, scanned, icon::NOTE_PENCIL, "Project notes", false) {
                    let file = std::path::Path::new(&self.path).join(".docprog/NOTES.md");
                    match read_text(&file) {
                        Ok(text) => self.project = Some(text),
                        Err(e) => self.status = e,
                    }
                }
                if icon_button(ui, true, icon::FOLDER_OPEN, "Scan a folder", false) {
                    self.scan(ui.ctx().clone());
                }
                if icon_button(ui, scanned, icon::ARROWS_CLOCKWISE, "Refresh", false) {
                    self.refresh.store(true, Ordering::Relaxed);
                }
                let eye = if on { icon::EYE } else { icon::EYE_SLASH };
                let hint = if on { "Watch is on" } else { "Watch is off" };
                if icon_button(ui, scanned, eye, hint, on) {
                    self.watch.store(!on, Ordering::Relaxed);
                }
                let (rect, dot) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 4.0, if on { GREEN } else { LINE });
                dot.on_hover_text(if on { "Live" } else { "Not live" });
                ui.add_space(12.0);
                ui.label(icon::MAGNIFYING_GLASS);
                ui.add_sized(
                    [ui.available_width(), ui.spacing().interact_size.y],
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("search functions and tables")
                        .frame(egui::Frame::NONE)
                );
            });
            if !self.status.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &self.status);
            }
            ui.add_space(8.0);
        });

        egui::Panel::right("detail").exact_size(width * 0.7).show(ui, |ui| {
            ui.add_space(8.0);
            let selected = self.selected.as_deref();
            let Some(row) = self.rows.iter().find(|r| Some(r.address.as_str()) == selected) else {
                return;
            };
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.strong(&row.address);
                ui.label(format!("{}:{}", row.file, row.line));
                if ui.button(egui::RichText::new("Open").color(ACCENT)).clicked() {
                    let file = std::path::Path::new(&self.path).join(&row.file);
                    if let Err(e) = open(&file, row.line) {
                        self.status = e;
                    }
                }
                for (title, color, list) in [("calls", ACCENT, &row.info.calls), ("called by", GREEN, &row.info.called_by)] {
                    ui.add_space(12.0);
                    ui.colored_label(color, title);
                    for item in list {
                        if ui.link(item).clicked() {
                            next = Some(item.trim_end_matches(" ?").to_string());
                        }
                    }
                }
                ui.add_space(12.0);
                ui.colored_label(ORANGE, "database");
                for item in &row.info.db {
                    ui.label(item);
                }
                ui.add_space(12.0);
                ui.colored_label(PURPLE, "note");
                ui.add(
                    egui::TextEdit::multiline(&mut self.note)
                        .hint_text("write a note")
                        .desired_width(f32::INFINITY)
                        .frame(egui::Frame::NONE.fill(LINE.gamma_multiply(0.4)).inner_margin(8)),
                );
                if ui.button("Save note").clicked() {
                    match save_note(std::path::Path::new(&self.path), &row.address, &self.note) {
                        Ok(()) => self.refresh.store(true, Ordering::Relaxed),
                        Err(e) => self.status = e,
                    }
                }
            });
        });

        // takes what is left, about 40%
        egui::CentralPanel::default().show(ui, |ui| {
                        if let Some(text) = &mut self.project {
                ui.add_space(12.0);
                ui.colored_label(PURPLE, "project notes");
                ui.add(
                    egui::TextEdit::multiline(text)
                        .hint_text("write a note")
                        .desired_width(f32::INFINITY)
                        .frame(egui::Frame::NONE.fill(LINE.gamma_multiply(0.4)).inner_margin(8)),
                );
                let (save, close) = ui
                    .horizontal(|ui| (ui.button("Save note").clicked(), ui.button("Close").clicked()))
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
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if tab(ui, !self.show_database, "Functions") {
                    self.show_database = false;
                }
                if tab(ui, self.show_database, "Database") {
                    self.show_database = true;
                }
            });
            ui.add_space(12.0);
            let needle = self.search.to_lowercase();
            if self.show_database {
                let text = filter_tables(&self.database, &needle);
                egui::ScrollArea::both()
                    .auto_shrink(false)
                    .show(ui, |ui| ui.monospace(text));
                return;
            }
            let shown: Vec<&Row> = self
                .rows
                .iter()
                .filter(|r| r.address.to_lowercase().contains(&needle))
                .collect();
            let height = ui.spacing().interact_size.y;
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show_rows(ui, height, shown.len(), |ui, range| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                    for row in &shown[range] {
                        let on = self.selected.as_ref() == Some(&row.address);
                        let name = name_job(ui, &row.address, on);
                        if ui.add(egui::Button::new(name)).clicked() {
                            next = Some(row.address.clone());
                        }
                    }
                });
        });

        if let Some(address) = next {
            self.note.clear();
            match read_notes(std::path::Path::new(&self.path)) {
                Ok(notes) => self.note = notes.get(&address).cloned().unwrap_or_default(),
                Err(e) => self.status = e,
            }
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
