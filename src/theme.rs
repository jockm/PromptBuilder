use eframe::egui;
use std::fs;
use std::sync::Arc;

pub struct Palette {
    pub accent: egui::Color32,
    pub danger: egui::Color32,
    pub success: egui::Color32,
    pub user_badge_bg: egui::Color32,
    pub user_badge_fg: egui::Color32,
    pub llm_badge_bg: egui::Color32,
    pub llm_badge_fg: egui::Color32,
    pub user_card_bg: egui::Color32,
    pub llm_card_bg: egui::Color32,
    pub card_stroke: egui::Color32,
}

pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            accent: egui::Color32::from_rgb(56, 132, 255),
            danger: egui::Color32::from_rgb(235, 87, 87),
            success: egui::Color32::from_rgb(74, 210, 128),
            user_badge_bg: egui::Color32::from_rgb(30, 58, 102),
            user_badge_fg: egui::Color32::from_rgb(147, 197, 253),
            llm_badge_bg: egui::Color32::from_rgb(26, 66, 46),
            llm_badge_fg: egui::Color32::from_rgb(134, 239, 172),
            user_card_bg: egui::Color32::from_rgb(29, 34, 44),
            llm_card_bg: egui::Color32::from_rgb(30, 32, 38),
            card_stroke: egui::Color32::from_rgb(48, 52, 62),
        }
    } else {
        Palette {
            accent: egui::Color32::from_rgb(0, 112, 243),
            danger: egui::Color32::from_rgb(200, 40, 40),
            success: egui::Color32::from_rgb(22, 140, 62),
            user_badge_bg: egui::Color32::from_rgb(219, 234, 254),
            user_badge_fg: egui::Color32::from_rgb(29, 78, 216),
            llm_badge_bg: egui::Color32::from_rgb(220, 252, 231),
            llm_badge_fg: egui::Color32::from_rgb(21, 128, 61),
            user_card_bg: egui::Color32::from_rgb(239, 246, 255),
            llm_card_bg: egui::Color32::from_rgb(255, 255, 255),
            card_stroke: egui::Color32::from_rgb(218, 222, 230),
        }
    }
}

fn load_first_existing_font(paths: &[&str]) -> Option<Vec<u8>> {
    for path in paths {
        if let Ok(bytes) = fs::read(path) {
            if !bytes.is_empty() {
                return Some(bytes);
            }
        }
    }
    None
}

pub fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();

    let ui_candidates: &[&str] = if cfg!(target_os = "macos") {
        &[
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/SFNSText.ttf",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
        ]
    } else if cfg!(target_os = "windows") {
        &[
            "C:\\Windows\\Fonts\\segoeui.ttf",
            "C:\\Windows\\Fonts\\arial.ttf",
        ]
    } else {
        &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/opentype/noto/NotoSans-Regular.ttf",
        ]
    };

    let mono_candidates: &[&str] = if cfg!(target_os = "macos") {
        &[
            "/System/Library/Fonts/SFNSMono.ttf",
            "/Library/Fonts/JetBrainsMono-Regular.ttf",
            "/System/Library/Fonts/Supplemental/Courier New.ttf",
        ]
    } else if cfg!(target_os = "windows") {
        &[
            "C:\\Windows\\Fonts\\CascadiaMono.ttf",
            "C:\\Windows\\Fonts\\consola.ttf",
        ]
    } else {
        &[
            "/usr/share/fonts/TTF/JetBrainsMono-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        ]
    };

    if let Some(bytes) = load_first_existing_font(ui_candidates) {
        fonts.font_data.insert(
            "system_ui".to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        if let Some(fam) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
            fam.insert(0, "system_ui".to_owned());
        }
    }

    if let Some(bytes) = load_first_existing_font(mono_candidates) {
        fonts.font_data.insert(
            "system_mono".to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        if let Some(fam) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
            fam.insert(0, "system_mono".to_owned());
        }
    }

    ctx.set_fonts(fonts);
}

pub fn apply_theme(ctx: &egui::Context, dark: bool) {
    let pal = palette(dark);
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    let r_widget = egui::Rounding::same(6.0);
    visuals.window_rounding = egui::Rounding::same(10.0);
    visuals.menu_rounding = egui::Rounding::same(8.0);
    visuals.widgets.noninteractive.rounding = r_widget;
    visuals.widgets.inactive.rounding = r_widget;
    visuals.widgets.hovered.rounding = r_widget;
    visuals.widgets.active.rounding = r_widget;
    visuals.widgets.open.rounding = r_widget;

    if dark {
        visuals.panel_fill = egui::Color32::from_rgb(23, 25, 30);
        visuals.window_fill = egui::Color32::from_rgb(29, 31, 37);
        visuals.extreme_bg_color = egui::Color32::from_rgb(17, 19, 23);
        visuals.faint_bg_color = egui::Color32::from_rgb(31, 34, 41);

        visuals.window_stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(54, 58, 70));
        visuals.widgets.noninteractive.bg_stroke =
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(44, 48, 58));
        visuals.widgets.noninteractive.fg_stroke =
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(220, 224, 234));

        visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(36, 39, 47);
        visuals.widgets.inactive.weak_bg_fill = egui::Color32::from_rgb(36, 39, 47);
        visuals.widgets.inactive.bg_stroke =
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(54, 58, 70));
        visuals.widgets.inactive.fg_stroke =
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(225, 229, 238));

        visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(46, 50, 61);
        visuals.widgets.hovered.weak_bg_fill = egui::Color32::from_rgb(46, 50, 61);
        visuals.widgets.hovered.bg_stroke =
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(82, 136, 220));
        visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);

        visuals.widgets.active.bg_fill = egui::Color32::from_rgb(52, 60, 76);
        visuals.widgets.active.weak_bg_fill = egui::Color32::from_rgb(52, 60, 76);
        visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, pal.accent);
        visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);

        visuals.widgets.open.bg_fill = egui::Color32::from_rgb(42, 46, 56);
        visuals.widgets.open.weak_bg_fill = egui::Color32::from_rgb(42, 46, 56);
        visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0_f32, pal.accent);

        visuals.selection.bg_fill = egui::Color32::from_rgba_unmultiplied(56, 132, 255, 70);
        visuals.selection.stroke = egui::Stroke::new(1.0_f32, pal.accent);
    } else {
        visuals.panel_fill = egui::Color32::from_rgb(245, 246, 248);
        visuals.window_fill = egui::Color32::from_rgb(255, 255, 255);
        visuals.extreme_bg_color = egui::Color32::from_rgb(255, 255, 255);
        visuals.faint_bg_color = egui::Color32::from_rgb(236, 239, 244);

        visuals.window_stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(212, 217, 226));
        visuals.widgets.noninteractive.bg_stroke =
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(222, 226, 234));
        visuals.widgets.noninteractive.fg_stroke =
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(30, 34, 42));

        visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(255, 255, 255);
        visuals.widgets.inactive.weak_bg_fill = egui::Color32::from_rgb(255, 255, 255);
        visuals.widgets.inactive.bg_stroke =
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(208, 213, 222));
        visuals.widgets.inactive.fg_stroke =
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(34, 38, 48));

        visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(242, 245, 250);
        visuals.widgets.hovered.weak_bg_fill = egui::Color32::from_rgb(242, 245, 250);
        visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, pal.accent);
        visuals.widgets.hovered.fg_stroke =
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(16, 20, 28));

        visuals.widgets.active.bg_fill = egui::Color32::from_rgb(228, 236, 248);
        visuals.widgets.active.weak_bg_fill = egui::Color32::from_rgb(228, 236, 248);
        visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, pal.accent);
        visuals.widgets.active.fg_stroke =
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(12, 16, 24));

        visuals.widgets.open.bg_fill = egui::Color32::from_rgb(236, 241, 249);
        visuals.widgets.open.weak_bg_fill = egui::Color32::from_rgb(236, 241, 249);
        visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0_f32, pal.accent);

        visuals.selection.bg_fill = egui::Color32::from_rgba_unmultiplied(0, 112, 243, 45);
        visuals.selection.stroke = egui::Stroke::new(1.0_f32, pal.accent);
    }

    ctx.set_visuals(visuals);

    ctx.style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
        style.spacing.window_margin = egui::Margin::same(12.0);
        style.spacing.combo_height = 240.0;
        style.spacing.interact_size.y = 24.0;
        style.spacing.scroll.bar_width = 6.0;

        style.text_styles.insert(
            egui::TextStyle::Heading,
            egui::FontId::new(17.0, egui::FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Body,
            egui::FontId::new(13.5, egui::FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Button,
            egui::FontId::new(13.0, egui::FontFamily::Proportional),
        );
        style.text_styles.insert(
            egui::TextStyle::Monospace,
            egui::FontId::new(12.5, egui::FontFamily::Monospace),
        );
        style.text_styles.insert(
            egui::TextStyle::Small,
            egui::FontId::new(11.5, egui::FontFamily::Proportional),
        );
    });
}

pub fn draw_role_pill(ui: &mut egui::Ui, label: &str, bg: egui::Color32, fg: egui::Color32) {
    egui::Frame::none()
        .fill(bg)
        .rounding(egui::Rounding::same(5.0))
        .inner_margin(egui::Margin::symmetric(7.0, 2.0))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(label).small().strong().color(fg));
        });
}
