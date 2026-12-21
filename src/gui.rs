//! Member 3: Desktop GUI built with `egui` / `eframe` and native file dialogs via `rfd`.
//!
//! File compression and decompression run on a background thread so the UI
//! remains responsive. Results are sent back over an `mpsc::Receiver` and
//! applied strictly on the GUI thread.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use eframe::egui;
use rfd::FileDialog;

use crate::file_manager::{
    compress_file, decompress_file, suggest_compressed_path, suggest_decompressed_path,
    FileManagerError, OperationSummary,
};
use crate::statistics::{format_bytes, format_duration, CompressionStats};

enum WorkerOutcome {
    CompressDone(Result<OperationSummary, FileManagerError>),
    DecompressDone(Result<OperationSummary, FileManagerError>),
}

#[derive(Debug, Clone)]
enum StatusMessage {
    Idle,
    Running(&'static str),
    Success(String),
    Error(String),
}

/// Main application state for RustZip.
pub struct RustZipApp {
    compress_input: Option<PathBuf>,
    compress_output: Option<PathBuf>,
    compress_result: Option<String>,

    decompress_input: Option<PathBuf>,
    decompress_output: Option<PathBuf>,
    decompress_result: Option<String>,

    last_stats: Option<CompressionStats>,
    status: StatusMessage,
    worker_rx: Option<Receiver<WorkerOutcome>>,
}

impl Default for RustZipApp {
    fn default() -> Self {
        Self {
            compress_input: None,
            compress_output: None,
            compress_result: None,
            decompress_input: None,
            decompress_output: None,
            decompress_result: None,
            last_stats: None,
            status: StatusMessage::Idle,
            worker_rx: None,
        }
    }
}

impl RustZipApp {
    fn is_busy(&self) -> bool {
        self.worker_rx.is_some()
    }

    fn poll_worker(&mut self) {
        let Some(rx) = self.worker_rx.as_ref() else {
            return;
        };

        match rx.try_recv() {
            Ok(outcome) => {
                self.worker_rx = None;
                match outcome {
                    WorkerOutcome::CompressDone(Ok(summary)) => {
                        let msg = format!(
                            "Compressed successfully to: {}",
                            summary.output_path.display()
                        );
                        self.compress_result = Some(msg.clone());
                        self.last_stats = Some(summary.stats);
                        self.status = StatusMessage::Success(msg);
                    }
                    WorkerOutcome::CompressDone(Err(err)) => {
                        let msg = err.to_string();
                        self.compress_result = Some(format!("Error: {msg}"));
                        self.status = StatusMessage::Error(msg);
                    }
                    WorkerOutcome::DecompressDone(Ok(summary)) => {
                        let msg = format!(
                            "Decompressed successfully to: {}",
                            summary.output_path.display()
                        );
                        self.decompress_result = Some(msg.clone());
                        self.last_stats = Some(summary.stats);
                        self.status = StatusMessage::Success(msg);
                    }
                    WorkerOutcome::DecompressDone(Err(err)) => {
                        let msg = err.to_string();
                        self.decompress_result = Some(format!("Error: {msg}"));
                        self.status = StatusMessage::Error(msg);
                    }
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.worker_rx = None;
                self.status =
                    StatusMessage::Error("Background worker terminated unexpectedly.".to_string());
            }
        }
    }

    fn start_compression(&mut self, ctx: &egui::Context) {
        let (Some(input), Some(output)) =
            (self.compress_input.clone(), self.compress_output.clone())
        else {
            return;
        };

        let (tx, rx) = mpsc::channel();
        let repaint_ctx = ctx.clone();

        self.worker_rx = Some(rx);
        self.compress_result = None;
        self.status = StatusMessage::Running("Compressing file...");

        thread::spawn(move || {
            let result = compress_file(&input, &output);
            let _ = tx.send(WorkerOutcome::CompressDone(result));
            repaint_ctx.request_repaint();
        });
    }

    fn start_decompression(&mut self, ctx: &egui::Context) {
        let (Some(input), Some(output)) = (
            self.decompress_input.clone(),
            self.decompress_output.clone(),
        ) else {
            return;
        };

        let (tx, rx) = mpsc::channel();
        let repaint_ctx = ctx.clone();

        self.worker_rx = Some(rx);
        self.decompress_result = None;
        self.status = StatusMessage::Running("Decompressing archive...");

        thread::spawn(move || {
            let result = decompress_file(&input, &output);
            let _ = tx.send(WorkerOutcome::DecompressDone(result));
            repaint_ctx.request_repaint();
        });
    }

    fn render_compression_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let busy = self.is_busy();

        ui.group(|ui| {
            ui.set_width(ui.available_width());
            ui.heading("Compress File");
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!busy, egui::Button::new("Select File"))
                    .clicked()
                {
                    if let Some(path) = FileDialog::new()
                        .set_title("Select File to Compress")
                        .pick_file()
                    {
                        let suggested = suggest_compressed_path(&path);
                        self.compress_input = Some(path);
                        self.compress_output = Some(suggested);
                        self.compress_result = None;
                    }
                }

                if ui
                    .add_enabled(
                        !busy && self.compress_input.is_some(),
                        egui::Button::new("Choose Output Path"),
                    )
                    .clicked()
                {
                    let mut dialog = FileDialog::new()
                        .set_title("Save Compressed .rz Archive")
                        .add_filter("RustZip Archive", &["rz"]);
                    if let Some(suggested) = self.compress_output.as_ref() {
                        if let Some(name) = suggested.file_name().and_then(|n| n.to_str()) {
                            dialog = dialog.set_file_name(name);
                        }
                    }
                    if let Some(path) = dialog.save_file() {
                        self.compress_output = Some(path);
                    }
                }
            });

            ui.add_space(4.0);
            ui.label(format!(
                "Input: {}",
                self.compress_input
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "None selected".to_string())
            ));
            ui.label(format!(
                "Output: {}",
                self.compress_output
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "None selected".to_string())
            ));

            ui.add_space(6.0);
            let can_compress =
                !busy && self.compress_input.is_some() && self.compress_output.is_some();
            if ui
                .add_enabled(can_compress, egui::Button::new("Compress"))
                .clicked()
            {
                self.start_compression(ctx);
            }

            if let Some(result) = &self.compress_result {
                ui.add_space(4.0);
                ui.label(result);
            }
        });
    }

    fn render_decompression_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let busy = self.is_busy();

        ui.group(|ui| {
            ui.set_width(ui.available_width());
            ui.heading("Decompress Archive");
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!busy, egui::Button::new("Select .rz File"))
                    .clicked()
                {
                    if let Some(path) = FileDialog::new()
                        .set_title("Select RustZip Archive")
                        .add_filter("RustZip Archive", &["rz"])
                        .pick_file()
                    {
                        let suggested = suggest_decompressed_path(&path);
                        self.decompress_input = Some(path);
                        self.decompress_output = Some(suggested);
                        self.decompress_result = None;
                    }
                }

                if ui
                    .add_enabled(
                        !busy && self.decompress_input.is_some(),
                        egui::Button::new("Choose Output Path"),
                    )
                    .clicked()
                {
                    let mut dialog = FileDialog::new().set_title("Save Decompressed File");
                    if let Some(suggested) = self.decompress_output.as_ref() {
                        if let Some(name) = suggested.file_name().and_then(|n| n.to_str()) {
                            dialog = dialog.set_file_name(name);
                        }
                    }
                    if let Some(path) = dialog.save_file() {
                        self.decompress_output = Some(path);
                    }
                }
            });

            ui.add_space(4.0);
            ui.label(format!(
                "Archive: {}",
                self.decompress_input
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "None selected".to_string())
            ));
            ui.label(format!(
                "Output: {}",
                self.decompress_output
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "None selected".to_string())
            ));

            ui.add_space(6.0);
            let can_decompress =
                !busy && self.decompress_input.is_some() && self.decompress_output.is_some();
            if ui
                .add_enabled(can_decompress, egui::Button::new("Decompress"))
                .clicked()
            {
                self.start_decompression(ctx);
            }

            if let Some(result) = &self.decompress_result {
                ui.add_space(4.0);
                ui.label(result);
            }
        });
    }

    fn render_statistics_section(&self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.set_width(ui.available_width());
            ui.heading("Statistics");
            ui.add_space(6.0);

            if let Some(stats) = &self.last_stats {
                egui::Grid::new("stats_grid")
                    .num_columns(2)
                    .spacing([18.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Last Operation:");
                        ui.label(stats.operation.label());
                        ui.end_row();

                        ui.label("Original Size:");
                        ui.label(format_bytes(stats.original_size));
                        ui.end_row();

                        ui.label("Compressed Size (incl. 2069-byte header):");
                        ui.label(format_bytes(stats.compressed_size));
                        ui.end_row();

                        ui.label("Compression Ratio:");
                        ui.label(stats.format_ratio());
                        ui.end_row();

                        ui.label("Space Savings:");
                        ui.label(stats.format_savings());
                        ui.end_row();

                        ui.label("Execution Time (incl. file I/O):");
                        ui.label(format_duration(stats.duration));
                        ui.end_row();
                    });
            } else {
                ui.label("No operation completed yet.");
            }
        });
    }

    fn render_status_section(&self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.set_width(ui.available_width());
            ui.heading("Status");
            ui.add_space(4.0);

            match &self.status {
                StatusMessage::Idle => {
                    ui.label("Ready.");
                }
                StatusMessage::Running(text) => {
                    ui.label(
                        egui::RichText::new(*text).color(egui::Color32::from_rgb(200, 150, 40)),
                    );
                }
                StatusMessage::Success(text) => {
                    ui.label(egui::RichText::new(text).color(egui::Color32::from_rgb(40, 160, 80)));
                }
                StatusMessage::Error(text) => {
                    ui.label(egui::RichText::new(text).color(egui::Color32::from_rgb(200, 50, 50)));
                }
            }
        });
    }
}

impl eframe::App for RustZipApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker();

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading("RustZip");
                ui.label("Huffman File Compression");
                ui.add_space(10.0);

                self.render_compression_section(ui, ctx);
                ui.add_space(10.0);

                self.render_decompression_section(ui, ctx);
                ui.add_space(10.0);

                self.render_statistics_section(ui);
                ui.add_space(10.0);

                self.render_status_section(ui);
            });
        });
    }
}
