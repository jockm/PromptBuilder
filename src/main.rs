mod app;
mod config;
mod directives;
mod history;
mod ollama;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([840.0, 520.0]),
        ..Default::default()
    };

    eframe::run_native(
        "PromptBuilder",
        options,
        Box::new(|_cc| Ok(Box::new(app::PromptBuilderApp::new()))),
    )
}
