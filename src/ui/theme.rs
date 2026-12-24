use std::{env, fs, path::PathBuf, sync::LazyLock};

use eframe::egui::{
    Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Shadow, Stroke, SystemTheme,
    Theme, ViewportCommand,
};

pub const BLACK: Color32 = Color32::from_rgb(0x10, 0x10, 0x0f);
pub const WHITE: Color32 = Color32::from_rgb(0xf9, 0xf7, 0xf0);

pub const SIDEBAR: f32 = 216.0;
pub const GUTTER: f32 = 32.0;
pub const INSET: f32 = 16.0;
pub const GAP: f32 = 8.0;
pub const CONTROL: f32 = 40.0;
pub const RADIUS: u8 = 8;
pub const COMPACT: u8 = 6;
pub const TOOL: f32 = 32.;
pub const TOOLBAR: f32 = 56.;
pub const ROW: f32 = 76.;
pub const SHORT_ROW: f32 = 60.;
pub const FILE_ICON: f32 = 25.;
pub const TRACK: f32 = 4.;
pub const HAIR: f32 = 1.;
pub const STATUS: f32 = 44.;
pub const META: FontId = FontId::proportional(13.);
pub const FOOT: FontId = FontId::proportional(12.);
pub const PANEL: f32 = 170.;
pub const PANEL_RADIUS: u8 = 13;

pub const CAPTION: FontId = FontId::monospace(12.0);
pub const SMALL: FontId = FontId::proportional(14.0);
pub const BODY: FontId = FontId::proportional(15.0);
pub const UNIT: FontId = FontId::monospace(17.0);
pub const SPEED: FontId = FontId::proportional(46.0);
pub const HEADING: f32 = 31.0;
pub const BRAND: f32 = 22.0;
pub const TITLE: f32 = 21.0;
pub const BUTTON: f32 = 14.;

static SEMIBOLD: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name("Semibold".into()));

pub fn strong(size: f32) -> FontId {
    FontId::new(size, SEMIBOLD.clone())
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub base: Color32,
    pub surface: Color32,
    pub text: Color32,
    pub secondary: Color32,
    pub muted: Color32,
    pub line: Color32,
    pub border: Color32,
    pub hover: Color32,
    pub selected: Color32,
}

impl Palette {
    pub fn new(theme: Theme) -> Self {
        let (base, text) = match theme {
            Theme::Dark => (BLACK, WHITE),
            Theme::Light => (WHITE, BLACK),
        };
        let shade = |weight| base.lerp_to_gamma(text, weight);
        Self {
            base,
            surface: shade(0.023),
            text,
            secondary: shade(0.74),
            muted: shade(0.64),
            line: shade(0.13),
            border: shade(0.22),
            hover: shade(0.09),
            selected: shade(0.165),
        }
    }
}

pub fn fonts() -> FontDefinitions {
    // Use the local Windows typefaces when present, with eframe's fonts as fallbacks.
    let mut fonts = FontDefinitions::default();
    let regular = FontFamily::Proportional;
    fonts
        .families
        .insert(SEMIBOLD.clone(), fonts.families[&regular].clone());
    if let Some(root) = env::var_os("WINDIR") {
        let folder = PathBuf::from(root).join("Fonts");
        for (family, file) in [(regular, "segoeui.ttf"), (SEMIBOLD.clone(), "seguisb.ttf")] {
            if let Ok(bytes) = fs::read(folder.join(file)) {
                fonts
                    .font_data
                    .insert(file.into(), FontData::from_owned(bytes).into());
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .insert(0, file.into());
            }
        }
    }
    fonts
}
pub fn install(ctx: &Context, theme: Theme, fonts: FontDefinitions) {
    ctx.set_fonts(fonts);

    for variant in [Theme::Dark, Theme::Light] {
        let colors = Palette::new(variant);
        ctx.style_mut_of(variant, |style| {
            style.spacing.menu_margin = eframe::egui::Margin::same(6);
            style.spacing.item_spacing.y = 4.;
            let visuals = &mut style.visuals;
            visuals.panel_fill = colors.surface;
            visuals.window_fill = colors.surface;
            visuals.window_shadow = Shadow::NONE;
            visuals.popup_shadow = Shadow::NONE;
            visuals.override_text_color = Some(colors.text);
            visuals.weak_text_color = Some(colors.muted);
            visuals.extreme_bg_color = colors.base;
            visuals.selection.bg_fill = colors.base.lerp_to_gamma(colors.text, 0.32);
            visuals.selection.stroke = Stroke::new(1.0, colors.text);
            visuals.text_cursor.stroke = Stroke::new(1.5, colors.text);
            visuals.text_cursor.blink = false;
            visuals.hyperlink_color = colors.text;
            visuals.warn_fg_color = colors.text;
            visuals.error_fg_color = colors.text;
            let widgets = &mut visuals.widgets;
            for widget in [
                &mut widgets.noninteractive,
                &mut widgets.inactive,
                &mut widgets.hovered,
                &mut widgets.active,
                &mut widgets.open,
            ] {
                widget.fg_stroke = Stroke::new(1.0, colors.text);
                widget.bg_fill = colors.selected;
                widget.weak_bg_fill = colors.hover;
                widget.bg_stroke = Stroke::new(1.0, colors.border);
                widget.corner_radius = RADIUS.into();
                widget.expansion = 0.0;
            }
            widgets.hovered.weak_bg_fill = colors.selected;
            widgets.active.weak_bg_fill = colors.border;
        });
    }
    apply(ctx, theme);
}

pub fn apply(ctx: &Context, theme: Theme) {
    ctx.set_theme(theme);
    ctx.send_viewport_cmd(ViewportCommand::SetTheme(match theme {
        Theme::Light => SystemTheme::Light,
        Theme::Dark => SystemTheme::Dark,
    }));
}
