mod app;
mod config;
mod directives;
mod highlight;
mod history;
mod markdown;
mod ollama;
mod runner;
mod secrets;
mod theme;
mod tree;

use eframe::egui;

pub const APP_VERSION: &str = "0.3";

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1340.0, 880.0])
            .with_min_inner_size([880.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        &format!("PromptBuilder {APP_VERSION}"),
        options,
        Box::new(|_cc| Ok(Box::new(app::PromptBuilderApp::new()))),
    )
}
