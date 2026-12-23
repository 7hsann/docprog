use eframe::egui;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

struct Row {
    address: String,
    place: String,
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
}

fn rows(files: &[crate::links::FileMap]) -> Vec<Row> {
    files
        .iter()
        .flat_map(|f| {
            f.items.iter().filter(|e| e.kind == "fn").map(move |e| Row {
                address: e.address.clone(),
                place: format!("{}:{}", f.path, e.start),
            })
        })
        .collect()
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
        let (tx, rx) = mpsc::channel::<Update>();
        self.rx = Some(rx);
        self.rows.clear();
        self.path = root.display().to_string();
        self.builds = 0;
        self.status = "scanning".to_string();
        std::thread::spawn(move || {
            let run = || -> Result<(), Box<dyn std::error::Error>> {
                let root = std::fs::canonicalize(&root)?;
                crate::watch(&root, &watch, |files| {
                    tx.send(Ok(rows(files))).ok();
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
                    self.builds += 1;
                    self.status = format!("wrote {}/.docprog/CONTEXT.md (#{})", self.path, self.builds);
                    self.rows = rows;
                }
                Err(e) => self.status = e,
            }
        }

        egui::Panel::bottom("footer").show(ui, |ui| {
            let (label, color) = if self.watch.load(Ordering::Relaxed) {
                ("Watched", egui::Color32::from_rgb(204, 140, 30))
            } else {
                ("Not watched", ui.visuals().weak_text_color())
            };
            ui.vertical_centered(|ui| {
                ui.colored_label(color, label);
                ui.add(egui::Label::new(&self.status).truncate());
            });
        });

        egui::Panel::left("actions").default_size(160.0).show(ui, |ui| {
            if ui.button("Scan").clicked() {
                self.scan(ui.ctx().clone());
            }
            let on = self.watch.load(Ordering::Relaxed);
            let label = if on { "Watch: on" } else { "Watch: off" };
            let button = egui::Button::selectable(on, label);
            if ui.add_enabled(self.rx.is_some(), button).clicked() {
                self.watch.store(!on, Ordering::Relaxed);
            }
        });

        egui::CentralPanel::default().show(ui, |ui| {
            if !self.path.is_empty() {
                ui.label(&self.path);
                ui.label(format!("{} functions", self.rows.len()));
            }
            ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("search function name"));
            let needle = self.search.to_lowercase();
            let shown: Vec<&Row> = self
                .rows
                .iter()
                .filter(|r| r.address.to_lowercase().contains(&needle))
                .collect();
            let height = ui.text_style_height(&egui::TextStyle::Body);
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show_rows(ui, height, shown.len(), |ui, range| {
                    for row in &shown[range] {
                        ui.label(&row.address).on_hover_text(&row.place);
                    }
                });
        });
    }
}
