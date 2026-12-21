#[cfg(feature = "gui")]
mod app;
mod config;
mod core;
mod directives;
mod highlight;
mod history;
mod markdown;
mod ollama;
mod runner;
mod secrets;
#[cfg(feature = "gui")]
mod theme;
mod tree;
#[cfg(feature = "tui")]
mod tui;

#[cfg(feature = "gui")]
use eframe::egui;

pub const APP_VERSION: &str = "0.3";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = parse_cli_args();
    let use_tui = cli.tui || !cfg!(feature = "gui");
    if use_tui {
        #[cfg(feature = "tui")]
        {
            if let Err(e) = tui::run(cli.dir) {
                eprintln!("TUI error: {e}");
                std::process::exit(1);
            }
            return Ok(());
        }
        #[cfg(not(feature = "tui"))]
        {
            eprintln!("Error: PromptBuilder was compiled without the `tui` feature.");
            std::process::exit(1);
        }
    }
    #[cfg(feature = "gui")]
    {
        let initial_dir = cli.dir;

        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([1340.0, 880.0])
                .with_min_inner_size([880.0, 560.0]),
            ..Default::default()
        };

        eframe::run_native(
            &format!("PromptBuilder {APP_VERSION}"),
            options,
            Box::new(move |_cc| Ok(Box::new({
                    let mut app = app::PromptBuilderApp::new();
                    if let Some(dir) = initial_dir.clone() {
                        app.set_initial_dir(dir);
                    }
                    app
                }))),
        )?;
        return Ok(());
    }
    #[cfg(not(feature = "gui"))]
    {
        unreachable!();
    }
}

struct CliArgs {
    tui: bool,
    dir: Option<std::path::PathBuf>,
}

fn print_usage() {
    println!(
        "PromptBuilder {}\n\n\
         Usage: promptbuilder [OPTIONS]\n\n\
         Options:\n\
         \x20 -t, --tui          Launch in terminal UI mode\n\
         \x20 -d, --dir <PATH>   Open project directory on startup\n\
         \x20 -h, --help         Show this help message\n\
         \x20 -V, --version      Show version",
        env!("CARGO_PKG_VERSION")
    );
}

fn parse_cli_args() -> CliArgs {
    let mut tui = false;
    let mut dir: Option<std::path::PathBuf> = None;
    let mut args = std::env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-t" | "--tui" => tui = true,
            "-d" | "--dir" => {
                let Some(path) = args.next() else {
                    eprintln!("Error: {arg} requires a directory path.");
                    std::process::exit(2);
                };
                dir = Some(std::path::PathBuf::from(path));
            }
            s if s.starts_with("--dir=") => {
                let path = &s["--dir=".len()..];
                if path.is_empty() {
                    eprintln!("Error: --dir= requires a directory path.");
                    std::process::exit(2);
                }
                dir = Some(std::path::PathBuf::from(path));
            }
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("promptbuilder {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            other => {
                eprintln!("Unknown option: {other}\n");
                print_usage();
                std::process::exit(2);
            }
        }
    }

    CliArgs { tui, dir }
}
