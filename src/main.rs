#![forbid(unsafe_code)]

//! Member 3: Application entry point launching the RustZip desktop GUI.

use eframe::egui;
use rustzip::gui::RustZipApp;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([760.0, 680.0])
            .with_min_inner_size([560.0, 480.0]),
        ..Default::default()
    };

    eframe::run_native(
        "RustZip — Huffman File Compression",
        options,
        Box::new(|_cc| Ok(Box::new(RustZipApp::default()))),
    )
}
