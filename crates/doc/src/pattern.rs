//! A pattern page background (Design › Page Background › Fill Effects › Pattern, the VML
//! `v:fill type="pattern"` Word writes): two colours in one of Word's preset patterns.
//!
//! The geometry of each preset is kept here, in a unit tile that both renderers repeat, so the
//! screen, the page and a PDF draw the same pattern.

use serde::{Deserialize, Serialize};

use crate::props::Rgb;

/// A pattern fill for the page background.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PagePattern {
    /// The pattern's name (`v:fill/@pattern`: `pct20`, `ltDnDiag`, `smGrid`…).
    pub preset: String,
    /// The pattern's ink (`v:fill/@color`).
    pub fore: Rgb,
    /// The paper behind it (`v:fill/@color2`).
    pub back: Rgb,
    /// How much of the fill shows through, percent (100 = invisible), as Word's Fill Effects
    /// transparency.
    pub transparency: f32,
}

impl Default for PagePattern {
    fn default() -> Self {
        PagePattern { preset: "ltDnDiag".into(), fore: Rgb::BLACK, back: Rgb::WHITE, transparency: 0.0 }
    }
}

/// A pattern preset Word writes in `v:fill/@pattern`, with the label our pane shows.
pub struct PatternPreset {
    pub name: &'static str,
    pub label: &'static str,
}

/// The presets the pane offers and the file formats round-trip.
pub const PATTERN_PRESETS: &[PatternPreset] = &[
    PatternPreset { name: "pct5", label: "5%" },
    PatternPreset { name: "pct10", label: "10%" },
    PatternPreset { name: "pct20", label: "20%" },
    PatternPreset { name: "pct25", label: "25%" },
    PatternPreset { name: "pct30", label: "30%" },
    PatternPreset { name: "pct40", label: "40%" },
    PatternPreset { name: "pct50", label: "50%" },
    PatternPreset { name: "pct60", label: "60%" },
    PatternPreset { name: "pct70", label: "70%" },
    PatternPreset { name: "pct75", label: "75%" },
    PatternPreset { name: "pct80", label: "80%" },
    PatternPreset { name: "pct90", label: "90%" },
    PatternPreset { name: "ltHorz", label: "Light horizontal" },
    PatternPreset { name: "dkHorz", label: "Dark horizontal" },
    PatternPreset { name: "ltVert", label: "Light vertical" },
    PatternPreset { name: "dkVert", label: "Dark vertical" },
    PatternPreset { name: "ltDnDiag", label: "Light downward diagonal" },
    PatternPreset { name: "dkDnDiag", label: "Dark downward diagonal" },
    PatternPreset { name: "ltUpDiag", label: "Light upward diagonal" },
    PatternPreset { name: "dkUpDiag", label: "Dark upward diagonal" },
    PatternPreset { name: "smGrid", label: "Small grid" },
    PatternPreset { name: "lgGrid", label: "Large grid" },
    PatternPreset { name: "dotGrid", label: "Dotted grid" },
    PatternPreset { name: "smCheck", label: "Small checker" },
    PatternPreset { name: "lgCheck", label: "Large checker" },
];

impl PagePattern {
    /// Whether `preset` is one this build draws.
    pub fn known(preset: &str) -> bool {
        PATTERN_PRESETS.iter().any(|p| p.name == preset)
    }

    /// The preset it draws, defaulting to a light diagonal for a name from a file we don't
    /// know.
    pub fn safe_preset(&self) -> &'static str {
        match PATTERN_PRESETS.iter().find(|p| p.name == self.preset) {
            Some(p) => p.name,
            None => "ltDnDiag",
        }
    }

    /// Finite, in range: transparency 0–100.
    pub fn sanitized(&self) -> PagePattern {
        PagePattern {
            preset: self.safe_preset().to_string(),
            fore: self.fore,
            back: self.back,
            transparency: if self.transparency.is_finite() { self.transparency.clamp(0.0, 100.0) } else { 0.0 },
        }
    }

    /// The preset's marks in a unit tile: rectangles (x, y, w, h), line segments (x1, y1, x2, y2,
    /// width) and dots (x, y, radius), all fractions of the tile.
    pub fn tile(&self) -> PatternTile {
        let mut t = PatternTile::default();
        let preset = self.safe_preset();
        if let Some(pct) = preset.strip_prefix("pct").and_then(|p| p.parse::<u32>().ok()) {
            // Cells of a twentieth of the tile, four across and five down, each filled whole so
            // the marks' area is the preset's own percentage. (Dots in a lattice top out at the
            // 78% a circle-in-square packing reaches, and the fixed radius covered only 30% at
            // pct50.) Filled in a scattered order, stepping 7 of the 20 cells from the fifth:
            // a scan line doesn't come out first, and pct5's one cell sits inside the tile
            // rather than in a corner.
            let count = ((pct.min(100) * 20 + 50) / 100) as usize;
            for k in 0..count {
                let i = (k * 7 + 5) % 20;
                t.rects.push([(i % 4) as f32 * 0.25, (i / 4) as f32 * 0.2, 0.25, 0.2]);
            }
            return t;
        }
        match preset {
            "ltHorz" => t.strokes.push([0.0, 0.5, 1.0, 0.5, 0.06]),
            "dkHorz" => {
                t.strokes.push([0.0, 0.25, 1.0, 0.25, 0.12]);
                t.strokes.push([0.0, 0.75, 1.0, 0.75, 0.12]);
            }
            "ltVert" => t.strokes.push([0.5, 0.0, 0.5, 1.0, 0.06]),
            "dkVert" => {
                t.strokes.push([0.25, 0.0, 0.25, 1.0, 0.12]);
                t.strokes.push([0.75, 0.0, 0.75, 1.0, 0.12]);
            }
            "ltDnDiag" => t.strokes.push([0.0, 0.0, 1.0, 1.0, 0.06]),
            "dkDnDiag" => {
                t.strokes.push([0.0, 0.0, 1.0, 1.0, 0.12]);
                t.strokes.push([0.0, 1.0, 1.0, 2.0, 0.12]);
            }
            "ltUpDiag" => t.strokes.push([0.0, 1.0, 1.0, 0.0, 0.06]),
            "dkUpDiag" => {
                t.strokes.push([0.0, 1.0, 1.0, 0.0, 0.12]);
                t.strokes.push([0.0, 0.0, 1.0, -1.0, 0.12]);
            }
            // Small grid's cells are half Large grid's: lines at 0.25 and 0.75 of the tile make
            // four cells, one line through the middle makes one. Thinner ink as the cells tighten.
            "smGrid" => {
                t.strokes.push([0.25, 0.0, 0.25, 1.0, 0.06]);
                t.strokes.push([0.75, 0.0, 0.75, 1.0, 0.06]);
                t.strokes.push([0.0, 0.25, 1.0, 0.25, 0.06]);
                t.strokes.push([0.0, 0.75, 1.0, 0.75, 0.06]);
            }
            "lgGrid" => {
                t.strokes.push([0.5, 0.0, 0.5, 1.0, 0.08]);
                t.strokes.push([0.0, 0.5, 1.0, 0.5, 0.08]);
            }
            "dotGrid" => {
                for (x, y) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                    t.dots.push([x, y, 0.09]);
                }
                t.strokes.push([0.25, 0.0, 0.25, 1.0, 0.03]);
                t.strokes.push([0.75, 0.0, 0.75, 1.0, 0.03]);
                t.strokes.push([0.0, 0.25, 1.0, 0.25, 0.03]);
                t.strokes.push([0.0, 0.75, 1.0, 0.75, 0.03]);
            }
            "smCheck" => {
                // A true checkerboard: dark where row + column is even, one 0.25 square a cell.
                for row in 0..4 {
                    for col in 0..4 {
                        if (row + col) % 2 == 0 {
                            t.rects.push([col as f32 * 0.25, row as f32 * 0.25, 0.25, 0.25]);
                        }
                    }
                }
            }
            "lgCheck" => {
                t.rects.push([0.0, 0.0, 0.5, 0.5]);
                t.rects.push([0.5, 0.5, 0.5, 0.5]);
            }
            _ => t.strokes.push([0.0, 0.0, 1.0, 1.0, 0.06]),
        }
        t
    }
}

/// One tile of a pattern, in fractions of its side.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PatternTile {
    pub rects: Vec<[f32; 4]>,
    pub strokes: Vec<[f32; 5]>,
    pub dots: Vec<[f32; 3]>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_has_marks_and_unknown_names_fall_back() {
        // The marks each preset is made of, not just that it draws something: a wrong geometry
        // (or a name that fell through to the default) cannot pass.
        let expected = [
            ("ltHorz", (0, 1, 0)),
            ("dkHorz", (0, 2, 0)),
            ("ltVert", (0, 1, 0)),
            ("dkVert", (0, 2, 0)),
            ("ltDnDiag", (0, 1, 0)),
            ("dkDnDiag", (0, 2, 0)),
            ("ltUpDiag", (0, 1, 0)),
            ("dkUpDiag", (0, 2, 0)),
            ("smGrid", (0, 4, 0)),
            ("lgGrid", (0, 2, 0)),
            ("dotGrid", (0, 4, 4)),
            ("smCheck", (8, 0, 0)),
            ("lgCheck", (2, 0, 0)),
        ];
        for p in PATTERN_PRESETS.iter().filter(|p| !p.name.starts_with("pct")) {
            let t = PagePattern { preset: p.name.into(), ..Default::default() }.tile();
            let want =
                expected.iter().find(|(name, _)| *name == p.name).map(|(_, m)| *m).unwrap_or_else(|| panic!("{} has no expected marks", p.name));
            assert_eq!((t.rects.len(), t.strokes.len(), t.dots.len()), want, "{} draws the marks it names", p.name);
            // Marks are fractions of the tile, and a dot or stroke has a positive width.
            for [x, y, w, h] in &t.rects {
                assert!(
                    *w > 0.0 && *h > 0.0 && *x >= 0.0 && *y >= 0.0 && x + w <= 1.0 + 1e-6 && y + h <= 1.0 + 1e-6,
                    "{}: rect [{x}, {y}, {w}, {h}]",
                    p.name
                );
            }
            for [_, _, _, _, width] in &t.strokes {
                assert!(*width > 0.0, "{}: a stroke with no width", p.name);
            }
            for [_, _, r] in &t.dots {
                assert!(*r > 0.0, "{}: a dot with no radius", p.name);
            }
        }
        // The percentage presets mark that share of the tile: whole cells of a twentieth, each
        // a quarter by a fifth of the tile, so the marked area is the percentage named.
        for p in PATTERN_PRESETS.iter().filter(|p| p.name.starts_with("pct")) {
            let pct: f32 = p.name[3..].parse().unwrap();
            let t = PagePattern { preset: p.name.into(), ..Default::default() }.tile();
            assert_eq!(t.strokes.len() + t.dots.len(), 0, "{} uses filled cells only", p.name);
            let area: f32 = t.rects.iter().map(|[_, _, w, h]| w * h).sum();
            assert!((area * 100.0 - pct).abs() <= 5.0, "{} marks about {pct}% of the tile: {}%", p.name, area * 100.0);
            let cells: std::collections::BTreeSet<(i32, i32)> =
                t.rects.iter().map(|[x, y, _, _]| ((x * 4.0).round() as i32, (y * 5.0).round() as i32)).collect();
            assert_eq!(cells.len(), t.rects.len(), "{} marks each cell once", p.name);
        }
        // A name from a file we don't know draws the default preset's marks, not something else.
        let unknown = PagePattern { preset: "hostile\"name".into(), ..Default::default() };
        assert_eq!(unknown.safe_preset(), "ltDnDiag");
        assert_eq!(unknown.tile(), PagePattern { preset: "ltDnDiag".into(), ..Default::default() }.tile());
        assert_eq!(PagePattern { transparency: 250.0, ..Default::default() }.sanitized().transparency, 100.0);
        assert_eq!(PagePattern { transparency: f32::NAN, ..Default::default() }.sanitized().transparency, 0.0);
    }

    /// `smCheck` is a true 4x4 checkerboard: columns alternate on every row. The old list drew
    /// paired 0.25-by-0.5 bricks (two stacked squares of one colour), not single squares.
    #[test]
    fn small_checker_alternates_every_row() {
        let t = PagePattern { preset: "smCheck".into(), ..Default::default() }.tile();
        let mut dark = [[false; 4]; 4];
        for [x, y, _, _] in t.rects {
            let (col, row) = ((x * 4.0).round() as usize, (y * 4.0).round() as usize);
            assert!(col < 4 && row < 4, "a square sits on the 4x4 grid: [{x}, {y}]");
            assert!(!dark[row][col], "one square per cell: [{x}, {y}]");
            dark[row][col] = true;
        }
        assert_eq!(dark.iter().flatten().filter(|&&d| d).count(), 8, "half the cells are dark");
        for (r, row) in dark.iter().enumerate() {
            for (c, &d) in row.iter().enumerate() {
                assert_eq!(d, (r + c) % 2 == 0, "row {r} col {c} alternates");
            }
        }
    }

    /// The share of a unit tile a tile's marks ink: rects by w×h, dots by πr², strokes by their
    /// length times width. It adds each mark's area without subtracting one laid over another,
    /// so it is exact only for tiles whose marks don't overlap; the presets the tests below ask
    /// about are like that.
    fn coverage(t: &PatternTile) -> f32 {
        let rects: f32 = t.rects.iter().map(|r| r[2] * r[3]).sum();
        let dots: f32 = t.dots.iter().map(|d| std::f32::consts::PI * d[2] * d[2]).sum();
        let strokes: f32 = t.strokes.iter().map(|s| (s[2] - s[0]).hypot(s[3] - s[1]) * s[4]).sum();
        rects + dots + strokes
    }

    /// A percentage preset inks its own share of the tile. The old fixed-radius dots covered
    /// 30.4% at pct50 and 53.2% at pct90, so every fill from the pane came out lighter than its
    /// label. The tolerance is five percentage points either way: the PDF and the screen repeat
    /// this tile, and Word's own dithered presets don't land on their label either.
    #[test]
    fn percentage_presets_ink_their_share_of_the_tile() {
        for (preset, want) in [("pct5", 5.0), ("pct10", 10.0), ("pct25", 25.0), ("pct50", 50.0), ("pct75", 75.0), ("pct90", 90.0)] {
            let ink = coverage(&PagePattern { preset: preset.into(), ..Default::default() }.tile()) * 100.0;
            assert!((ink - want).abs() <= 5.0, "{preset} inks {ink:.1}% of the tile, not {want}%");
        }
    }

    /// Small grid's cells are half Large grid's: four cells a tile against one. The two
    /// geometries used to be swapped, so Large grid drew the smaller cells.
    #[test]
    fn small_grid_has_more_cells_than_large_grid() {
        let cells = |preset: &str| {
            let t = PagePattern { preset: preset.into(), ..Default::default() }.tile();
            // One stroke per grid line, so the lines of each axis are that axis's cell count.
            let columns = t.strokes.iter().filter(|s| s[0] == s[2]).count();
            let rows = t.strokes.iter().filter(|s| s[1] == s[3]).count();
            columns * rows
        };
        assert_eq!(cells("smGrid"), 4, "Small grid is four cells a tile");
        assert_eq!(cells("lgGrid"), 1, "Large grid is one cell a tile");
        assert!(cells("smGrid") > cells("lgGrid"), "Small grid's cells are the tighter ones");
    }
}
