//! Member 3: desktop workflow, background jobs and statistics.
use crate::file_manager::{
    decompress_file, prepare_archive, suggest_compressed_path, suggest_decompressed_path,
    verify_restored_file, OperationSummary, PreparedArchive,
};
use crate::statistics::{format_bytes, format_duration, CompressionStats};
use eframe::egui::{self, vec2, Button, Color32 as Color, Frame, RichText as Text, Stroke, Ui};
use rfd::FileDialog;
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

const ORANGE: Color = Color::from_rgb(255, 143, 80);
const BG: Color = Color::from_rgb(17, 20, 26);
const PANEL: Color = Color::from_rgb(29, 34, 43);
const BORDER: Color = Color::from_rgb(57, 65, 79);
const MUTED: Color = Color::from_rgb(173, 184, 201);
const GREEN: Color = Color::from_rgb(104, 222, 186);
const RED: Color = Color::from_rgb(255, 135, 135);

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Mode {
    #[default]
    Compress,
    Decompress,
}
impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Compress => "Compress",
            Self::Decompress => "Decompress",
        }
    }
    fn destination(self, input: &Path) -> PathBuf {
        match self {
            Self::Compress => suggest_compressed_path(input),
            Self::Decompress => {
                let mut path = suggest_decompressed_path(input);
                if path.exists() {
                    let mut name = path.file_stem().unwrap_or_default().to_owned();
                    name.push(".restored");
                    if let Some(ext) = path.extension() {
                        name.push(".");
                        name.push(ext);
                    }
                    path.set_file_name(name);
                }
                path
            }
        }
    }
}
enum Outcome {
    Confirm(Box<PreparedArchive>),
    Saved(OperationSummary),
    Verified(bool),
}
#[derive(Default)]
struct Task {
    pending: Option<Box<PreparedArchive>>,
    input: Option<PathBuf>,
    output: Option<PathBuf>,
    saved: Option<PathBuf>,
    stats: Option<CompressionStats>,
    notice: Option<(Color, String)>,
}
impl Task {
    fn select(&mut self, mode: Mode, path: PathBuf) {
        if !path.is_file() {
            self.notice = Some((RED, "Choose one local file.".into()));
            return;
        }
        *self = Self {
            output: Some(mode.destination(&path)),
            input: Some(path),
            ..Self::default()
        };
    }
    fn finish(&mut self, result: Result<Outcome, String>) {
        self.notice = Some(match result {
            Ok(Outcome::Confirm(archive)) => {
                let (original, total) = archive.sizes();
                self.pending = Some(archive);
                (ORANGE,format!("This archive would grow from {original} to {total} bytes (+{} bytes). Save it anyway?",total-original))
            }
            Ok(Outcome::Saved(summary)) => {
                self.stats = Some(summary.stats);
                self.saved = Some(summary.output_path.clone());
                (GREEN, format!("Saved to {}", summary.output_path.display()))
            }
            Ok(Outcome::Verified(true)) => {
                (GREEN, "Verified. The files match byte for byte.".into())
            }
            Ok(Outcome::Verified(false)) => (RED, "Verification failed. The files differ.".into()),
            Err(error) => (RED, error),
        });
    }
}
fn compare(original: &Path, restored: &Path) -> Result<Outcome, String> {
    if let (Ok(a), Ok(b)) = (original.canonicalize(), restored.canonicalize()) {
        if a == b {
            return Err("Select the original file instead of the restored copy.".into());
        }
    }
    verify_restored_file(original, restored)
        .map(Outcome::Verified)
        .map_err(|e| e.to_string())
}

#[derive(Default)]
pub struct RustZipApp {
    mode: Mode,
    tasks: [Task; 2],
    worker: Option<Receiver<Result<Outcome, String>>>,
    activity: &'static str,
}
impl RustZipApp {
    fn task(&mut self) -> &mut Task {
        &mut self.tasks[self.mode as usize]
    }
    fn start(
        &mut self,
        ctx: &egui::Context,
        label: &'static str,
        job: impl FnOnce() -> Result<Outcome, String> + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.worker = Some(rx);
        self.activity = label;
        self.task().notice = None;
        thread::spawn(move || {
            let _ = tx.send(job());
            ctx.request_repaint();
        });
    }
    fn poll(&mut self) {
        let Some(rx) = &self.worker else { return };
        let result = match rx.try_recv() {
            Ok(value) => value,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                Err("The background task stopped unexpectedly.".into())
            }
        };
        self.worker = None;
        self.task().finish(result);
    }
    fn process(&mut self, ctx: &egui::Context) {
        let mode = self.mode;
        let task = self.task();
        let (Some(input), Some(output)) = (task.input.clone(), task.output.clone()) else {
            return;
        };
        task.saved = None;
        task.stats = None;
        self.start(
            ctx,
            if mode == Mode::Compress {
                "Compressing…"
            } else {
                "Decompressing…"
            },
            move || {
                match mode {
                    Mode::Compress => {
                        let archive =
                            prepare_archive(&input, &output).map_err(|e| e.to_string())?;
                        let (original, total) = archive.sizes();
                        if total > original {
                            return Ok(Outcome::Confirm(Box::new(archive)));
                        }
                        archive.save()
                    }
                    Mode::Decompress => decompress_file(&input, &output),
                }
                .map(Outcome::Saved)
                .map_err(|e| e.to_string())
            },
        );
    }
    fn controls(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            let w = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0_f32;
            for m in [Mode::Compress, Mode::Decompress] {
                let active = m == self.mode;
                let tab = Button::new(
                    Text::new(m.label())
                        .size(16.0_f32)
                        .strong()
                        .color(if active { ORANGE } else { MUTED }),
                )
                .fill(if active {
                    Color::from_rgb(62, 43, 36)
                } else {
                    PANEL
                })
                .stroke(Stroke::new(1.0_f32, if active { ORANGE } else { BORDER }))
                .rounding(9.0_f32);
                if ui.add_sized([w, 40.0_f32], tab).clicked() {
                    self.mode = m;
                }
            }
        });
        ui.add_space(6.0_f32);
        let mode = self.mode;
        let task = self.task();
        let hover = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 142.0_f32), egui::Sense::click());
        let hot = hover || response.hovered();
        let p = ui.painter();
        p.rect(
            rect,
            12.0_f32,
            if hot {
                Color::from_rgb(49, 39, 36)
            } else {
                PANEL
            },
            Stroke::new(1.0_f32, if hot { ORANGE } else { BORDER }),
        );
        let c = rect.center_top() + vec2(0.0_f32, 34.0_f32);
        p.circle_filled(c, 20.0_f32, Color::from_rgb(70, 48, 38));
        let s = Stroke::new(2.0_f32, ORANGE);
        for (a, b) in [
            ((0.0_f32, 5.0_f32), (0.0_f32, -9.0_f32)),
            ((-6.0_f32, -3.0_f32), (0.0_f32, -9.0_f32)),
            ((6.0_f32, -3.0_f32), (0.0_f32, -9.0_f32)),
            ((-9.0_f32, 5.0_f32), (-9.0_f32, 10.0_f32)),
            ((9.0_f32, 5.0_f32), (9.0_f32, 10.0_f32)),
            ((-9.0_f32, 10.0_f32), (9.0_f32, 10.0_f32)),
        ] {
            p.line_segment([c + vec2(a.0, a.1), c + vec2(b.0, b.1)], s);
        }
        let title = if hover {
            "Release to select"
        } else if let Some(path) = &task.input {
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Selected file")
        } else if mode == Mode::Compress {
            "Drop a file here"
        } else {
            "Drop a .rz archive here"
        };
        let galley = p.layout(
            title.to_owned(),
            egui::FontId::proportional(18.0_f32),
            Color::WHITE,
            rect.width() - 32.0_f32,
        );
        let mut clipped = p.with_clip_rect(rect.shrink(8.0_f32));
        clipped.set_clip_rect(clipped.clip_rect().intersect(egui::Rect::from_min_size(
            rect.min + vec2(8.0_f32, 61.0_f32),
            vec2(rect.width() - 16.0_f32, 26.0_f32),
        )));
        clipped.galley(
            egui::pos2(
                rect.center().x - galley.size().x / 2.0_f32,
                rect.top() + 62.0_f32,
            ),
            galley,
            Color::WHITE,
        );
        p.text(
            rect.center_top() + vec2(0.0_f32, 108.0_f32),
            egui::Align2::CENTER_CENTER,
            if task.input.is_some() {
                "Choose another file"
            } else {
                "Browse files"
            },
            egui::FontId::proportional(15.0_f32),
            ORANGE,
        );
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        if let Some(input) = &task.input {
            response.clone().on_hover_text(input.display().to_string());
        }
        if response.clicked() {
            let mut dialog = FileDialog::new();
            if mode == Mode::Decompress {
                dialog = dialog
                    .add_filter("RustZip archive", &["rz"])
                    .add_filter("All files", &["*"]);
            }
            if let Some(path) = dialog.pick_file() {
                task.select(mode, path);
            }
        }
        ui.add_space(4.0_f32);
        ui.label(Text::new("Save to").strong());
        ui.horizontal(|ui| {
            let w = ui.available_width() - 106.0_f32;
            let label = task
                .output
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "Select an input file first".into());
            ui.allocate_ui_with_layout(
                vec2(w, 34.0_f32),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.add(egui::Label::new(Text::new(&label).color(MUTED)).truncate())
                        .on_hover_text(label);
                },
            );
            if ui
                .add_enabled(
                    task.input.is_some(),
                    Button::new("Change…").min_size(vec2(94.0_f32, 34.0_f32)),
                )
                .clicked()
            {
                let mut dialog = FileDialog::new().set_title("Choose a new output file");
                if let Some(path) = &task.output {
                    if let Some(dir) = path.parent() {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(name) = path.file_name() {
                        dialog = dialog.set_file_name(name.to_string_lossy());
                    }
                }
                if let Some(path) = dialog.save_file() {
                    task.output = Some(path);
                    task.notice = None;
                    task.saved = None;
                    task.stats = None;
                }
            }
        });
        let ready = task.input.is_some() && task.output.is_some();
        let action = if mode == Mode::Compress {
            "Compress file"
        } else {
            "Decompress archive"
        };
        if ui
            .add_enabled(
                ready,
                Button::new(Text::new(action).size(16.0_f32).strong().color(BG))
                    .min_size(vec2(ui.available_width(), 44.0_f32))
                    .fill(ORANGE)
                    .rounding(9.0_f32),
            )
            .clicked()
        {
            self.process(ctx);
        }
        if mode == Mode::Decompress {
            if let Some(restored) = self.task().saved.clone() {
                if ui
                    .add(
                        Button::new("Verify against original…")
                            .min_size(vec2(ui.available_width(), 36.0_f32)),
                    )
                    .clicked()
                {
                    if let Some(original) = FileDialog::new()
                        .set_title("Select the original file to compare")
                        .pick_file()
                    {
                        self.start(ctx, "Comparing files…", move || {
                            compare(&original, &restored)
                        });
                    }
                }
            }
        }
    }
}
fn stats_panel(ui: &mut Ui, stats: CompressionStats) {
    Frame::none()
        .fill(PANEL)
        .rounding(12.0_f32)
        .inner_margin(18.0_f32)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.columns(3, |cols| {
                for (col, (label, value)) in cols.iter_mut().zip([
                    ("Space saved", stats.format_savings()),
                    ("Ratio", stats.format_ratio()),
                    ("Elapsed", format_duration(stats.duration)),
                ]) {
                    col.label(Text::new(label).color(MUTED));
                    col.label(Text::new(value).size(21.0_f32).strong());
                }
            });
            ui.add_space(5.0_f32);
            let max = stats.original_size.max(stats.compressed_size).max(1);
            for (name, size, color) in [
                ("Original", stats.original_size, MUTED),
                ("Archive", stats.compressed_size, ORANGE),
            ] {
                ui.horizontal(|ui| {
                    ui.label(name);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(Text::new(format_bytes(size)).color(MUTED));
                    });
                });
                let (rect, _) = ui
                    .allocate_exact_size(vec2(ui.available_width(), 7.0_f32), egui::Sense::hover());
                ui.painter().rect_filled(rect, 4.0_f32, BORDER);
                if size > 0 {
                    let mut bar = rect;
                    bar.set_width(rect.width() * size as f32 / max as f32);
                    ui.painter().rect_filled(bar, 4.0_f32, color);
                }
            }
            if stats.compressed_size > stats.original_size {
                ui.label(
                    Text::new("The encoded data and header together exceed the original size.")
                        .color(MUTED),
                );
            }
        });
}

impl RustZipApp {
    fn screen(&mut self, ctx: &egui::Context) {
        self.poll();
        let pending = self.task().pending.is_some();
        let busy = self.worker.is_some() || pending;
        if !busy {
            let dropped = ctx.input(|i| i.raw.dropped_files.clone());
            let mode = self.mode;
            if !dropped.is_empty() {
                match dropped.as_slice() {
                    [file] if file.path.is_some() => {
                        self.task().select(mode, file.path.clone().unwrap())
                    }
                    _ => self.task().notice = Some((RED, "Drop one local file at a time.".into())),
                }
            }
        }
        let mut visuals = egui::Visuals::dark();
        visuals.override_text_color = Some(Color::from_rgb(237, 240, 246));
        visuals.widgets.inactive.bg_fill = BORDER;
        visuals.widgets.hovered.bg_fill = Color::from_rgb(76, 86, 104);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ORANGE);
        ctx.set_visuals(visuals);
        egui::CentralPanel::default()
            .frame(Frame::none().fill(BG).inner_margin(24.0_f32))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(10.0_f32, 9.0_f32);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(
                                vec2(36.0_f32, 36.0_f32),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(r, 9.0_f32, ORANGE);
                            for i in 0..5 {
                                let x = if i % 2 == 0 { -6.0_f32 } else { 0.0_f32 };
                                ui.painter().rect_filled(
                                    egui::Rect::from_min_size(
                                        r.center() + vec2(x, i as f32 * 4.0_f32 - 10.0_f32),
                                        vec2(6.0_f32, 4.0_f32),
                                    ),
                                    0.0_f32,
                                    BG,
                                );
                            }
                            ui.label(Text::new("RustZip").size(26.0_f32).strong());
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(Text::new("Huffman compression").color(MUTED));
                                },
                            );
                        });
                        ui.add_space(10.0_f32);
                        ui.add_enabled_ui(!busy, |ui| self.controls(ui, ctx));
                        if self.worker.is_some() {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(self.activity);
                            });
                        } else if let Some((color, message)) = &self.task().notice {
                            ui.label(Text::new(message).color(*color));
                        } else {
                            ui.label(
                                Text::new("Use a new output name. Existing files are protected.")
                                    .color(MUTED),
                            );
                        }
                        if pending {
                            ui.horizontal(|ui| {
                                if ui.button("Cancel").clicked() {
                                    self.task().pending = None;
                                    self.task().notice =
                                        Some((MUTED, "Cancelled. No archive was written.".into()));
                                } else if ui.button("Save anyway").clicked() {
                                    if let Some(archive) = self.task().pending.take() {
                                        self.start(ctx, "Saving…", move || {
                                            archive
                                                .save()
                                                .map(Outcome::Saved)
                                                .map_err(|e| e.to_string())
                                        });
                                    }
                                }
                            });
                        }
                        if let Some(stats) = self.task().stats {
                            stats_panel(ui, stats);
                        }
                    });
            });
    }
}
impl eframe::App for RustZipApp {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.screen(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verify_three_outcomes() {
        let mut task = Task::default();
        for (value, color) in [
            (Ok(Outcome::Verified(true)), GREEN),
            (Ok(Outcome::Verified(false)), RED),
            (Err("Read failed".into()), RED),
        ] {
            task.finish(value);
            assert_eq!(task.notice.as_ref().unwrap().0, color);
        }
    }
    #[test]
    fn reject_self_comparison() {
        let file = Path::new("Cargo.toml");
        assert!(compare(file, file).is_err());
    }
    #[test]
    fn tabs_keep_separate_paths() {
        let mut app = RustZipApp::default();
        app.task().select(Mode::Compress, "Cargo.toml".into());
        app.mode = Mode::Decompress;
        assert!(app.task().input.is_none());
        assert_eq!(
            Mode::Decompress.destination(Path::new("Cargo.toml.rz")),
            PathBuf::from("Cargo.restored.toml")
        );
        app.mode = Mode::Compress;
        assert_eq!(
            app.task().output.as_deref(),
            Some(Path::new("Cargo.toml.rz"))
        );
    }
    #[test]
    fn drop_and_render() {
        let ctx = egui::Context::default();
        let mut app = RustZipApp::default();
        let mut input = egui::RawInput::default();
        input.dropped_files.push(egui::DroppedFile {
            path: Some("Cargo.toml".into()),
            ..Default::default()
        });
        let _ = ctx.run(input, |ctx| app.screen(ctx));
        assert_eq!(app.task().input.as_deref(), Some(Path::new("Cargo.toml")));
    }
    #[test]
    fn background_round_trip_and_verification() {
        let ctx = egui::Context::default();
        let mut app = RustZipApp::default();
        let dir = std::env::temp_dir().join(format!(
            "rustzip-ui-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let original = dir.join("input.bin");
        std::fs::write(&original, [0, 1, 255, 0, 1, 2]).unwrap();
        let wait = |app: &mut RustZipApp| {
            let limit = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while app.worker.is_some() {
                assert!(std::time::Instant::now() < limit);
                app.poll();
                thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        app.task().select(Mode::Compress, original.clone());
        app.process(&ctx);
        wait(&mut app);
        let prepared = app
            .task()
            .pending
            .take()
            .expect("tiny file needs confirmation");
        assert!(!app.task().output.as_ref().unwrap().exists());
        app.task()
            .finish(Ok(Outcome::Saved(prepared.save().unwrap())));
        let archive = app.task().saved.clone().unwrap();
        app.mode = Mode::Decompress;
        app.task().select(Mode::Decompress, archive);
        app.process(&ctx);
        wait(&mut app);
        let restored = app.task().saved.clone().unwrap();
        assert_ne!(original, restored);
        for expected in [GREEN, RED] {
            let a = original.clone();
            let b = restored.clone();
            app.start(&ctx, "Checking", move || compare(&a, &b));
            wait(&mut app);
            assert_eq!(app.task().notice.as_ref().unwrap().0, expected);
            if expected == GREEN {
                std::fs::write(&restored, b"different").unwrap();
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
