//! Simple DISPLAYBARCODE fields, QR subset of [MS-OI29500 §3.1.3.2.7](https://learn.microsoft.com/en-us/openspecs/office_standards/ms-oi29500/cbc893c0-9683-416d-84c6-407a92451c19).
//! The [field help](https://support.microsoft.com/en-us/word/field-codes-displaybarcode) also uses numeric correction levels.
use crate::display::Draw;
use qrcode::{Color, EcLevel, QrCode};
use wordcraft_doc::props::Rgb;
use wordcraft_geom::Rect;

pub(crate) type Symbols = std::collections::BTreeMap<usize, std::sync::Arc<Symbol>>;

const QUIET: f32 = 4.0; // clear modules around all four sides
const MODULE_PT: f32 = 3.0;

/// Encode once when shaping the paragraph. Keep each dark run as (column, row, length)
/// in modules so that repainting or exporting only has to translate the rectangles.
#[derive(Debug)]
pub(crate) struct Symbol {
    pub(crate) payload: String,
    width: usize,
    runs: Vec<(u8, u8, u8)>,
}

impl Symbol {
    pub(crate) fn from_field(instr: &str) -> Option<Self> {
        let (name, args) = instr.trim_start().split_once(char::is_whitespace)?;
        if !name.eq_ignore_ascii_case("DISPLAYBARCODE") {
            return None;
        }
        let (payload, rest) = args.trim_start().strip_prefix('"')?.split_once('"')?;
        // Bound encoding and draw-list growth. Leave ambiguous escapes, unsupported
        // switches and other symbologies to the existing saved-result path.
        if payload.is_empty() || payload.len() > 256 || payload.contains('\\') || !rest.starts_with(char::is_whitespace) {
            return None;
        }
        let mut words = rest.split_whitespace();
        if !words.next()?.eq_ignore_ascii_case("QR") {
            return None;
        }
        let mut level = None;
        while let Some(switch) = words.next() {
            let value = words.next()?;
            if switch.eq_ignore_ascii_case(r"\q") && level.is_none() {
                level = Some(match value {
                    "0" | "l" | "L" => EcLevel::L,
                    "1" | "m" | "M" => EcLevel::M,
                    "2" | "q" | "Q" => EcLevel::Q,
                    "3" | "h" | "H" => EcLevel::H,
                    _ => return None,
                });
            } else if switch != r"\*" || !value.eq_ignore_ascii_case("MERGEFORMAT") {
                return None;
            }
        }
        let code = QrCode::with_error_correction_level(payload.as_bytes(), level.unwrap_or(EcLevel::M)).ok()?;
        let width = code.width();
        let mut runs = Vec::new();
        for y in 0..width {
            let mut x = 0;
            while x < width {
                let start = x;
                while x < width && code[(x, y)] == Color::Dark {
                    x += 1;
                }
                if x > start {
                    // A QR symbol is at most 177 modules wide.
                    runs.push((start as u8, y as u8, (x - start) as u8));
                }
                x += 1;
            }
        }
        Some(Self { payload: payload.into(), width, runs })
    }

    pub(crate) fn side(&self) -> f32 {
        (self.width as f32 + 2.0 * QUIET) * MODULE_PT
    }

    pub(crate) fn draw(&self, rect: Rect, alpha: f32) -> Draw {
        let mut draws = Vec::with_capacity(self.runs.len() + 1);
        draws.push(Draw::Fill { rect, color: Rgb::WHITE, alpha, text_bg: false });
        for &(x, y, len) in &self.runs {
            let left = rect.x + (QUIET + f32::from(x)) * MODULE_PT;
            let top = rect.y + (QUIET + f32::from(y)) * MODULE_PT;
            let rect = Rect::new(left, top, f32::from(len) * MODULE_PT, MODULE_PT);
            draws.push(Draw::Fill { rect, color: Rgb::BLACK, alpha, text_bg: false });
        }
        Draw::Figure { alt: self.payload.clone(), kind: None, draws }
    }
}
