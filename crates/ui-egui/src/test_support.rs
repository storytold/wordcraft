//! The runtime setup and per-pass input the app's tests need, shared by the crate's unit tests and its integration
//! tests (which cannot reach the `cfg(test)` harness in `test_harness`).

use craft::ui::InstallSpec;

use crate::WordApp;

/// The install spec the app's tests run on: the framework's test spec (the running build's shell, no OS windows or
/// services) without the gallery stories' command sets. `craft::ui::testing::install_spec` loads those sets
/// (`InstallSpec::stories`), and their default chords then hold app chords in every test window: the palette story's
/// Search takes Mod+F from Find. The app installs no stories, so neither do its tests.
pub(crate) fn install_spec() -> InstallSpec {
    InstallSpec::new(craft::host::target::ShellInfo::default(), std::sync::Arc::new(craft::ui::testing::windows::NoWindows))
}

/// Installs the craft runtime with [`install_spec`] on `ctx`, before its first frame.
pub fn install(ctx: &egui::Context) {
    install_with(ctx, install_spec());
}

/// Installs the craft runtime with `spec` on `ctx`, before its first frame.
#[allow(clippy::panic)]
pub(crate) fn install_with(ctx: &egui::Context, spec: InstallSpec) {
    // A frame may draw a file name or language name in CJK on its first pass; a CI runner has no CJK font.
    cjk_stand_in(ctx);
    if let Err(error) = craft::ui::shell::embed::install(ctx, spec, &crate::ui_fonts(crate::i18n::Lang::EN)) {
        panic!("the craft runtime installs on a fresh test context: {error}");
    }
    // The pre-framework widgets name `medium` and `semibold` families; add them without replacing the craft fonts.
    install_legacy_fonts(ctx);
}

/// Hands the runtime the app's input before a pass, as eframe's raw-input hook does: the command catalog, each
/// command's state and the fired commands. A harness that steps itself must call this before each `step`, or a
/// clicked control's command never runs.
pub fn input(ctx: &egui::Context, app: &mut WordApp) {
    craft::ui::shell::embed::before_input(ctx, |out| app.frame_input(out));
}

/// Draws a one-pixel stand-in for CJK characters on `ctx`. Kittest's missing-glyph policy panics, which is right for
/// the characters the interface's own fonts must carry; but craft-fonts is optional and a CI Linux runner has no CJK
/// system font, while the language menu and the ribbon name languages in their own script (日本語, 中文…). Only
/// Han, kana, Hangul and CJK punctuation are stood in for; any other missing glyph still panics.
pub(crate) fn cjk_stand_in(ctx: &egui::Context) {
    fn cjk(c: char) -> bool {
        matches!(
            u32::from(c),
            0x1100..=0x11FF
                | 0x2E80..=0x2FDF
                | 0x3000..=0x30FF
                | 0x3130..=0x318F
                | 0x3400..=0x4DBF
                | 0x4E00..=0x9FFF
                | 0xA960..=0xA97F
                | 0xAC00..=0xD7FF
                | 0xF900..=0xFAFF
                | 0xFF00..=0xFFEF
                | 0x20000..=0x2FA1F
                | 0x1F000..=0x1FAFF
        )
    }
    ctx.add_glyph_rasterizer(egui::GlyphRasterizer::new("wordcraft::test_support::cjk", |req| {
        let wanted = !req.cluster.is_empty() && req.cluster.chars().all(cjk);
        wanted.then(|| egui::RasterizedGlyph {
            bitmap: egui::GlyphBitmap {
                image: egui::ColorImage::new([1, 1], vec![egui::Color32::WHITE]),
                offset_px: egui::vec2(0.0, 0.0),
                is_color: false,
            },
            advance_px: req.font_size_px.max(1.0),
        })
    }));
}

/// Installs the old interface fonts (`medium`, `semibold` families) after [`install`], for the widgets that predate the
/// framework's type roles (the chat panel and a live session's title bar). The craft fonts' fallbacks are replaced, so
/// a test that draws scripts outside Inter should not use it.
pub fn install_legacy_fonts(ctx: &egui::Context) {
    use egui::{FontData, FontFamily, FontInsert, FontPriority, InsertFontFamily};
    for (name, bytes, family) in [
        ("InterMedium", &include_bytes!("../../../assets/fonts/Inter-Medium.ttf")[..], "medium"),
        ("InterSemiBold", &include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf")[..], "semibold"),
    ] {
        ctx.add_font(FontInsert::new(
            name,
            FontData::from_static(bytes),
            vec![InsertFontFamily { family: FontFamily::Name(family.into()), priority: FontPriority::Highest }],
        ));
    }
}
