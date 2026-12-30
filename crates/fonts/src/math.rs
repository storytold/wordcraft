//! The OpenType `MATH` table (constants, italic corrections, accent attachment, glyph size
//! variants and assemblies) read into owned, bounds-checked data, and math font resolution.
//!
//! Spec: OpenType 1.9 `MATH` table. Every read is checked; a malformed table yields `None` or
//! partial data, never a panic.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use kurbo::Shape;

use crate::{FaceRef, FontDb, FontFace};

/// `MathConstants` value-record fields, in table order (after the four 16-bit leading fields).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum C {
    MathLeading = 0,
    AxisHeight,
    AccentBaseHeight,
    FlattenedAccentBaseHeight,
    SubscriptShiftDown,
    SubscriptTopMax,
    SubscriptBaselineDropMin,
    SuperscriptShiftUp,
    SuperscriptShiftUpCramped,
    SuperscriptBottomMin,
    SuperscriptBaselineDropMax,
    SubSuperscriptGapMin,
    SuperscriptBottomMaxWithSubscript,
    SpaceAfterScript,
    UpperLimitGapMin,
    UpperLimitBaselineRiseMin,
    LowerLimitGapMin,
    LowerLimitBaselineDropMin,
    StackTopShiftUp,
    StackTopDisplayStyleShiftUp,
    StackBottomShiftDown,
    StackBottomDisplayStyleShiftDown,
    StackGapMin,
    StackDisplayStyleGapMin,
    StretchStackTopShiftUp,
    StretchStackBottomShiftDown,
    StretchStackGapAboveMin,
    StretchStackGapBelowMin,
    FractionNumeratorShiftUp,
    FractionNumeratorDisplayStyleShiftUp,
    FractionDenominatorShiftDown,
    FractionDenominatorDisplayStyleShiftDown,
    FractionNumeratorGapMin,
    FractionNumDisplayStyleGapMin,
    FractionRuleThickness,
    FractionDenominatorGapMin,
    FractionDenomDisplayStyleGapMin,
    SkewedFractionHorizontalGap,
    SkewedFractionVerticalGap,
    OverbarVerticalGap,
    OverbarRuleThickness,
    OverbarExtraAscender,
    UnderbarVerticalGap,
    UnderbarRuleThickness,
    UnderbarExtraDescender,
    RadicalVerticalGap,
    RadicalDisplayStyleVerticalGap,
    RadicalRuleThickness,
    RadicalExtraAscender,
    RadicalKernBeforeDegree,
    RadicalKernAfterDegree,
}

const VALUE_COUNT: usize = 51;

/// One part of a glyph assembly (font units).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphPart {
    pub gid: u32,
    pub start_connector: f32,
    pub end_connector: f32,
    pub full_advance: f32,
    pub extender: bool,
}

/// Size variants of a glyph (smallest first, with their advance along the stretch direction)
/// and an optional assembly for bigger sizes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Construction {
    pub variants: Vec<(u32, f32)>,
    pub parts: Vec<GlyphPart>,
}

/// A parsed `MATH` table. Values are font units; glyphs can share immutable constructions.
#[derive(Clone, Debug, Default)]
pub struct MathTable {
    pub script_percent: f32,
    pub script_script_percent: f32,
    pub delimited_sub_formula_min_height: f32,
    pub display_operator_min_height: f32,
    values: Vec<f32>,
    pub radical_degree_bottom_raise_percent: f32,
    pub italics: HashMap<u32, f32>,
    pub top_accent: HashMap<u32, f32>,
    pub min_connector_overlap: f32,
    pub vert: HashMap<u32, Arc<Construction>>,
    pub horiz: HashMap<u32, Arc<Construction>>,
}

impl MathTable {
    pub fn get(&self, c: C) -> f32 {
        self.values.get(c as usize).copied().unwrap_or(0.0)
    }
}

fn u16_at(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off.checked_add(2)?)?;
    Some(u16::from_be_bytes([*s.first()?, *s.get(1)?]))
}

fn i16_at(b: &[u8], off: usize) -> Option<i16> {
    u16_at(b, off).map(|v| v as i16)
}

/// A table at `base + offset` (offset 0 = absent).
fn sub(b: &[u8], base: usize, offset_at: usize) -> Option<usize> {
    let o = u16_at(b, offset_at)? as usize;
    if o == 0 {
        return None;
    }
    let p = base.checked_add(o)?;
    (p < b.len()).then_some(p)
}

#[cfg(test)]
thread_local! {
    static EXPANDED_GLYPHS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Glyphs of a Coverage table in coverage-index order.
fn coverage(b: &[u8], at: usize) -> Vec<u32> {
    let mut out = Vec::new();
    match u16_at(b, at) {
        Some(1) => {
            let n = u16_at(b, at + 2).unwrap_or(0) as usize;
            for i in 0..n {
                match u16_at(b, at + 4 + i * 2) {
                    Some(g) => out.push(g as u32),
                    None => break,
                }
            }
        }
        Some(2) => {
            let n = u16_at(b, at + 2).unwrap_or(0) as usize;
            for i in 0..n {
                let r = at + 4 + i * 6;
                let (Some(s), Some(e), Some(idx)) = (u16_at(b, r), u16_at(b, r + 2), u16_at(b, r + 4)) else { break };
                // OpenType requires distinct, ordered ranges and consecutive coverage indexes.
                // Check before expanding: even malformed input then walks at most 65,536 glyphs.
                if e < s || usize::from(idx) != out.len() || out.last().is_some_and(|&last| u32::from(s) <= last) {
                    break;
                }
                #[cfg(test)]
                EXPANDED_GLYPHS.with(|count| count.set(count.get() + u64::from(e - s) + 1));
                out.extend((s..=e).map(u32::from));
            }
        }
        _ => {}
    }
    out
}

/// `coverageOffset, count, MathValueRecord[count]` → glyph → value.
fn value_map(b: &[u8], at: usize) -> HashMap<u32, f32> {
    let mut m = HashMap::new();
    let Some(cov) = sub(b, at, at) else { return m };
    let glyphs = coverage(b, cov);
    let n = u16_at(b, at + 2).unwrap_or(0) as usize;
    for (i, g) in glyphs.iter().enumerate().take(n) {
        if let Some(v) = i16_at(b, at + 4 + i * 4)
            && *g != u32::MAX
        {
            m.insert(*g, v as f32);
        }
    }
    m
}

fn construction(b: &[u8], c: usize) -> Construction {
    let mut con = Construction::default();
    let nv = u16_at(b, c + 2).unwrap_or(0) as usize;
    for k in 0..nv.min(256) {
        let r = c + 4 + k * 4;
        let (Some(vg), Some(adv)) = (u16_at(b, r), u16_at(b, r + 2)) else { break };
        con.variants.push((vg as u32, adv as f32));
    }
    if let Some(a) = sub(b, c, c) {
        let np = u16_at(b, a + 4).unwrap_or(0) as usize;
        for k in 0..np.min(64) {
            let r = a + 6 + k * 10;
            let (Some(pg), Some(s), Some(e), Some(full), Some(fl)) =
                (u16_at(b, r), u16_at(b, r + 2), u16_at(b, r + 4), u16_at(b, r + 6), u16_at(b, r + 8))
            else {
                break;
            };
            con.parts.push(GlyphPart {
                gid: pg as u32,
                start_connector: s as f32,
                end_connector: e as f32,
                full_advance: full as f32,
                extender: fl & 1 != 0,
            });
        }
    }
    con
}

fn constructions(
    b: &[u8],
    variants: usize,
    cov_at: usize,
    count: usize,
    offsets_at: usize,
    cache: &mut HashMap<usize, Arc<Construction>>,
) -> HashMap<u32, Arc<Construction>> {
    let mut m = HashMap::new();
    let Some(cov) = sub(b, variants, cov_at) else { return m };
    let glyphs = coverage(b, cov);
    let mut offsets = HashMap::new();
    for (i, g) in glyphs.iter().enumerate().take(count) {
        let Some(c) = sub(b, variants, offsets_at + i * 2) else { continue };
        if *g != u32::MAX {
            offsets.insert(*g, c);
        }
    }
    // Malformed coverage may repeat a glyph. Decode only its last valid reference so
    // superseded records cannot accumulate in the shared cache.
    for (g, c) in offsets {
        let con = cache.entry(c).or_insert_with(|| Arc::new(construction(b, c)));
        m.insert(g, Arc::clone(con));
    }
    m
}

/// Parse a `MATH` table.
pub fn parse(b: &[u8]) -> Option<MathTable> {
    if u16_at(b, 0)? != 1 {
        return None;
    }
    let mut t = MathTable::default();
    let c = sub(b, 0, 4)?;
    t.script_percent = i16_at(b, c)? as f32;
    t.script_script_percent = i16_at(b, c + 2)? as f32;
    t.delimited_sub_formula_min_height = u16_at(b, c + 4)? as f32;
    t.display_operator_min_height = u16_at(b, c + 6)? as f32;
    for i in 0..VALUE_COUNT {
        t.values.push(i16_at(b, c + 8 + i * 4).unwrap_or(0) as f32);
    }
    t.radical_degree_bottom_raise_percent = i16_at(b, c + 8 + VALUE_COUNT * 4).unwrap_or(60) as f32;
    if let Some(gi) = sub(b, 0, 6) {
        if let Some(ic) = sub(b, gi, gi) {
            t.italics = value_map(b, ic);
        }
        if let Some(ta) = sub(b, gi, gi + 2) {
            t.top_accent = value_map(b, ta);
        }
    }
    if let Some(v) = sub(b, 0, 8) {
        t.min_connector_overlap = u16_at(b, v).unwrap_or(0) as f32;
        let nv = u16_at(b, v + 6).unwrap_or(0) as usize;
        let nh = u16_at(b, v + 8).unwrap_or(0) as usize;
        let mut cache = HashMap::new();
        t.vert = constructions(b, v, v + 2, nv, v + 10, &mut cache);
        t.horiz = constructions(b, v, v + 4, nh, v + 10 + nv * 2, &mut cache);
    }
    Some(t)
}

/// The face's `MATH` table (parsed once per face).
pub fn table(face: &FontFace) -> Option<Arc<MathTable>> {
    static CACHE: OnceLock<Mutex<HashMap<u32, Option<Arc<MathTable>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(t) = cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&face.id()) {
        return t.clone();
    }
    let t = face
        .skrifa()
        .and_then(|f| f.table_data(skrifa::raw::types::Tag::new(b"MATH")).map(|d| d.as_bytes().to_vec()))
        .and_then(|bytes| parse(&bytes))
        .map(Arc::new);
    cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(face.id(), t.clone());
    t
}

/// Ink bounds of a glyph in font units, y up: (x_min, y_min, x_max, y_max). `None` for blank glyphs.
pub fn glyph_bounds(face: &FontFace, gid: u32) -> Option<(f32, f32, f32, f32)> {
    let p = FontDb::global().outline(face, gid);
    if p.elements().is_empty() {
        return None;
    }
    let r = p.bounding_box();
    // Outlines are cached y-down.
    let b = (r.x0 as f32, -r.y1 as f32, r.x1 as f32, -r.y0 as f32);
    (b.0.is_finite() && b.1.is_finite() && b.2.is_finite() && b.3.is_finite()).then_some(b)
}

/// Math fonts to use, in order, for a requested math font that isn't installed: open fonts
/// with a `MATH` table that are close to Cambria Math in weight and proportion first.
pub const MATH_SUBSTITUTES: &[&str] = &[
    "Cambria Math",
    "STIX Two Math",
    "XITS Math",
    "Libertinus Math",
    "TeX Gyre Termes Math",
    "TeX Gyre Pagella Math",
    "Latin Modern Math",
    "DejaVu Math TeX Gyre",
    "Asana Math",
    "Noto Sans Math",
];

const MATH_CACHE_MAX: usize = 1024;

/// Math names longer than this (bytes) are resolved but never remembered.
const MATH_KEY_MAX: usize = 256;

/// Resolutions tagged with the [`FontDb::generation`] they were made at.
type MathMemo = (u64, HashMap<String, (FaceRef, Option<Arc<MathTable>>)>);

fn math_cache() -> &'static Mutex<MathMemo> {
    static CACHE: OnceLock<Mutex<MathMemo>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new((0, HashMap::new())))
}

/// The face to set math in: `family` when installed and it has a `MATH` table, else the first
/// installed substitute that has one, else `family` (or its text substitute) without one.
/// Remembered until user fonts are added or removed ([`FontDb::generation`]).
pub fn resolve_math(family: &str) -> (FaceRef, Option<Arc<MathTable>>) {
    let cache = math_cache();
    let db = FontDb::global();
    let generation = db.generation();
    {
        let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
        if c.0 != generation {
            *c = (generation, HashMap::new());
        }
        if let Some(v) = c.1.get(family) {
            return v.clone();
        }
    }
    let mut found = None;
    for fam in std::iter::once(family).chain(MATH_SUBSTITUTES.iter().copied()) {
        if !db.has_family(fam) {
            continue;
        }
        let face = db.face(fam, "Regular");
        if face.family.eq_ignore_ascii_case(fam)
            && let Some(t) = table(&face)
        {
            found = Some((FaceRef::of(&face), Some(t)));
            break;
        }
    }
    let v = found.unwrap_or_else(|| (crate::word::resolve(family, false, false).face, None));
    if family.len() <= MATH_KEY_MAX {
        let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
        if c.0 == generation {
            if c.1.len() >= MATH_CACHE_MAX {
                c.1.clear();
            }
            c.1.insert(family.to_string(), v.clone());
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cached(family: &str) -> bool {
        math_cache().lock().unwrap_or_else(|e| e.into_inner()).1.contains_key(family)
    }

    /// `font` (an sfnt) with a minimal valid `MATH` table added: enough for `parse` to accept.
    fn with_math_table(font: &[u8]) -> Vec<u8> {
        let n = u16::from_be_bytes([font[4], font[5]]) as usize;
        let mut dir: Vec<[u8; 16]> = (0..n).map(|i| font[12 + i * 16..28 + i * 16].try_into().unwrap()).collect();
        let mut math = vec![0u8, 1, 0, 0, 0, 10, 0, 0, 0, 0];
        math.resize(10 + 8 + VALUE_COUNT * 4 + 2, 0);
        let data_start = 12 + (n + 1) * 16;
        let end = font.len() + 16;
        for e in &mut dir {
            let off = u32::from_be_bytes([e[8], e[9], e[10], e[11]]) + 16;
            e[8..12].copy_from_slice(&off.to_be_bytes());
        }
        let mut entry = [0u8; 16];
        entry[..4].copy_from_slice(b"MATH");
        entry[8..12].copy_from_slice(&(end as u32).to_be_bytes());
        entry[12..16].copy_from_slice(&(math.len() as u32).to_be_bytes());
        let at = dir.iter().position(|e| e[..4] > entry[..4]).unwrap_or(dir.len());
        dir.insert(at, entry);
        let mut out = font[..12].to_vec();
        out[4..6].copy_from_slice(&((n + 1) as u16).to_be_bytes());
        // Search fields are only hints for lookups; skrifa binary-searches the directory, so
        // keep them consistent.
        let entry_selector = (usize::BITS - 1 - (n + 1).leading_zeros()) as u16;
        let search_range = (1u16 << entry_selector) * 16;
        out[6..8].copy_from_slice(&search_range.to_be_bytes());
        out[8..10].copy_from_slice(&entry_selector.to_be_bytes());
        out[10..12].copy_from_slice(&(((n + 1) as u16) * 16 - search_range).to_be_bytes());
        for e in &dir {
            out.extend_from_slice(e);
        }
        debug_assert_eq!(out.len(), data_start);
        out.extend_from_slice(&font[12 + n * 16..]);
        out.extend_from_slice(&math);
        out
    }

    #[test]
    fn math_resolution_follows_installed_and_removed_fonts() {
        use crate::fontdb::user::tests::renamed;
        // 13 characters, as `renamed` requires.
        let fam = "Zz Math Gen 1";
        let db = FontDb::global();
        assert_ne!(resolve_math(fam).0.family, fam);
        let font = with_math_table(&renamed("SourceSans3-Regular.ttf", fam));
        db.install_font("ZzMathGen.ttf", &font).unwrap();
        let (face, table) = resolve_math(fam);
        assert_eq!(face.family, fam, "a math font added after the first lookup must be used");
        assert!(table.is_some());
        db.remove_user_font(fam).unwrap();
        assert_ne!(resolve_math(fam).0.family, fam, "a removed font must stop being used");
    }

    #[test]
    fn math_cache_stays_bounded() {
        for i in 0..(MATH_CACHE_MAX + 50) {
            let _ = resolve_math(&format!("Zz Bound Probe {i}"));
        }
        assert!(math_cache().lock().unwrap_or_else(|e| e.into_inner()).1.len() <= MATH_CACHE_MAX);
        let long = "L".repeat(10_000);
        let _ = resolve_math(&long);
        assert!(!cached(&long), "absurdly long names must not be cached");
    }

    /// A small MathVariants table with two directions and shared or distinct records.
    fn construction_bytes(count: u16, distinct: bool) -> Vec<u8> {
        let cov = 10 + 4 * usize::from(count);
        let con = cov + 10;
        let mut b = vec![0; con];
        let put = |b: &mut Vec<u8>, at: usize, value: u16| b[at..at + 2].copy_from_slice(&value.to_be_bytes());
        put(&mut b, 0, 50);
        put(&mut b, 2, cov as u16);
        put(&mut b, 4, cov as u16);
        put(&mut b, 6, count);
        put(&mut b, 8, count);
        for i in 0..2 * usize::from(count) {
            put(&mut b, 10 + 2 * i, (con + if distinct && i % 2 == 1 { 1674 } else { 0 }) as u16);
        }
        for (i, v) in [2, 1, 0, count - 1, 0].into_iter().enumerate() {
            put(&mut b, cov + 2 * i, v);
        }
        for shift in 0..if distinct { 2 } else { 1 } {
            b.extend_from_slice(&1028u16.to_be_bytes());
            b.extend_from_slice(&256u16.to_be_bytes());
            for k in 0..256 {
                b.extend_from_slice(&7u16.to_be_bytes());
                b.extend_from_slice(&(500u16 + k + shift).to_be_bytes());
            }
            for v in [0u16, 0, 64] {
                b.extend_from_slice(&v.to_be_bytes());
            }
            for _ in 0..64 {
                for v in [8u16, 10, 20, 600 + shift, 1] {
                    b.extend_from_slice(&v.to_be_bytes());
                }
            }
        }
        b
    }

    fn construction_math(variants: &[u8]) -> Vec<u8> {
        let v = 10 + 8 + VALUE_COUNT * 4 + 2;
        let mut b = vec![0; v];
        b[1] = 1;
        b[5] = 10;
        b[8..10].copy_from_slice(&(v as u16).to_be_bytes());
        b.extend_from_slice(variants);
        b
    }

    #[test]
    fn shared_constructions_reuse_variant_and_assembly_storage() {
        // 16,000 references per direction fit in the table's 16-bit offset domain.
        let table = parse(&construction_math(&construction_bytes(16_000, false))).unwrap();
        assert_eq!(table.vert.len(), 16_000);
        assert_eq!(table.horiz.len(), 16_000);
        let first = table.vert.get(&0).unwrap();
        assert_eq!(first.variants.len(), 256);
        assert_eq!(first.variants[255], (7, 755.0));
        assert_eq!(first.parts.len(), 64);
        assert_eq!(first.parts[0], GlyphPart { gid: 8, start_connector: 10.0, end_connector: 20.0, full_advance: 600.0, extender: true });
        for con in table.vert.values().chain(table.horiz.values()) {
            assert_eq!(con.variants.as_ptr(), first.variants.as_ptr(), "one source record must have one variant allocation");
            assert_eq!(con.parts.as_ptr(), first.parts.as_ptr(), "one source record must have one assembly allocation");
        }
    }

    #[test]
    fn distinct_constructions_keep_values_and_direction_mappings() {
        let table = parse(&construction_math(&construction_bytes(4, true))).unwrap();
        for glyph in 0..4 {
            let con = table.vert.get(&glyph).unwrap();
            let other = table.horiz.get(&glyph).unwrap();
            assert_eq!(con.variants[0], (7, 500.0 + (glyph % 2) as f32));
            assert_eq!(con.parts[0].full_advance, 600.0 + (glyph % 2) as f32);
            assert_eq!(con.variants.as_ptr(), other.variants.as_ptr());
        }
        assert_ne!(table.vert[&0].variants.as_ptr(), table.vert[&1].variants.as_ptr());
    }

    #[test]
    fn shared_constructions_keep_truncated_records_and_absent_offsets() {
        let mut variants = construction_bytes(4, false);
        let con = u16_at(&variants, 10).unwrap() as usize;
        variants.truncate(con + 4 + 10);
        // An absent source reference remains absent, rather than aliasing record zero.
        variants[10..12].copy_from_slice(&0u16.to_be_bytes());
        let table = parse(&construction_math(&variants)).unwrap();
        assert!(!table.vert.contains_key(&0));
        let first = table.vert.get(&1).unwrap();
        assert_eq!(first.variants, [(7, 500.0), (7, 501.0)]);
        assert!(first.parts.is_empty());
        for con in table.vert.values().chain(table.horiz.values()) {
            assert_eq!(con.variants.as_ptr(), first.variants.as_ptr());
        }
    }

    #[test]
    fn duplicate_coverage_retains_only_surviving_constructions() {
        let mut variants = construction_bytes(3, true);
        let cov = u16_at(&variants, 2).unwrap() as usize;
        // Format 1 accepts repeated glyph IDs. Each direction keeps its last valid offset.
        for (i, value) in [1u16, 3, 7, 7, 7].into_iter().enumerate() {
            variants[cov + i * 2..cov + i * 2 + 2].copy_from_slice(&value.to_be_bytes());
        }
        let mut cache = HashMap::new();
        let vert = constructions(&variants, 0, 2, 3, 10, &mut cache);
        assert_eq!(vert.len(), 1);
        assert_eq!(vert[&7].variants[0], (7, 500.0));
        assert_eq!(cache.len(), 1, "superseded records must not stay alive in the cache");
        let horiz = constructions(&variants, 0, 4, 3, 16, &mut cache);
        assert_eq!(horiz.len(), 1);
        assert_eq!(horiz[&7].variants[0], (7, 501.0));
        assert_eq!(cache.len(), 2, "each surviving direction can retain its own record");

        // A later absent offset must not remove the preceding valid mapping.
        variants[14..16].copy_from_slice(&0u16.to_be_bytes());
        let table = parse(&construction_math(&variants)).unwrap();
        assert_eq!(table.vert.len(), 1);
        assert_eq!(table.vert[&7].variants[0], (7, 501.0));
        assert_eq!(table.horiz[&7].variants[0], (7, 501.0));
        assert!(Arc::ptr_eq(&table.vert[&7], &table.horiz[&7]));
    }

    #[test]
    fn garbage_tables_never_panic() {
        assert!(parse(&[]).is_none());
        assert!(parse(&[0, 1]).is_none());
        let mut b = vec![0u8, 1, 0, 0, 0, 10, 0, 0xff, 0xff, 0xff];
        b.resize(40, 0xff);
        let _ = parse(&b);
        for n in 0..64u8 {
            let b: Vec<u8> = (0..300u32).map(|i| (i as u8).wrapping_mul(n).wrapping_add(7)).collect();
            let mut b = b;
            b[0] = 0;
            b[1] = 1;
            let _ = parse(&b);
        }
    }

    fn range_coverage(ranges: &[(u16, u16, u16)]) -> Vec<u8> {
        let mut b = vec![0, 2];
        b.extend_from_slice(&(ranges.len() as u16).to_be_bytes());
        for &(start, end, index) in ranges {
            for n in [start, end, index] {
                b.extend_from_slice(&n.to_be_bytes());
            }
        }
        b
    }

    #[test]
    fn math_coverage_ranges_keep_valid_glyph_order_and_indexes() {
        assert_eq!(coverage(&range_coverage(&[(4, 6, 0), (10, 11, 3)]), 0), [4, 5, 6, 10, 11]);
        assert_eq!(coverage(&[0, 1, 0, 3, 0, 4, 0, 6, 0, 10], 0), [4, 6, 10]);
        let full = coverage(&range_coverage(&[(0, u16::MAX, 0)]), 0);
        assert_eq!(full.len(), 65_536);
        assert_eq!(full.first(), Some(&0));
        assert_eq!(full.last(), Some(&65_535));
    }

    #[test]
    fn math_coverage_stops_before_invalid_ranges() {
        for invalid in [(11, 14, 3), (8, 9, 3), (20, 19, 3), (20, 21, 4), (20, 21, 0)] {
            assert_eq!(coverage(&range_coverage(&[(10, 12, 0), invalid, (30, 31, 5)]), 0), [10, 11, 12], "{invalid:?}");
        }
        assert!(coverage(&range_coverage(&[(10, 12, 1)]), 0).is_empty());
        let mut truncated = range_coverage(&[(10, 12, 0), (20, 21, 3)]);
        truncated.pop();
        assert_eq!(coverage(&truncated, 0), [10, 11, 12]);
    }

    #[test]
    fn math_coverage_repeated_full_ranges_have_bounded_work() {
        let b = range_coverage(&vec![(0, u16::MAX, 0); usize::from(u16::MAX)]);
        EXPANDED_GLYPHS.set(0);
        let glyphs = coverage(&b, 0);
        assert_eq!(glyphs.len(), 65_536);
        assert_eq!(glyphs.last(), Some(&65_535));
        assert_eq!(EXPANDED_GLYPHS.get(), glyphs.len() as u64, "only the first full range should be expanded");
    }

    #[test]
    fn math_coverage_indexes_still_pair_values_and_constructions_with_glyphs() {
        let cov = range_coverage(&[(4, 6, 0), (10, 11, 3)]);
        let mut values = vec![0, 24, 0, 5];
        for value in [100i16, 200, 300, 400, 500] {
            values.extend_from_slice(&value.to_be_bytes());
            values.extend_from_slice(&[0, 0]);
        }
        values.extend_from_slice(&cov);
        let values = value_map(&values, 0);
        assert_eq!(values.len(), 5);
        for (glyph, value) in [(4, 100.0), (5, 200.0), (6, 300.0), (10, 400.0), (11, 500.0)] {
            assert_eq!(values.get(&glyph), Some(&value));
        }

        let mut variants = vec![0, 52];
        for offset in [12u16, 20, 28, 36, 44] {
            variants.extend_from_slice(&offset.to_be_bytes());
        }
        for glyph in 20u16..25 {
            variants.extend_from_slice(&[0, 0, 0, 1]);
            variants.extend_from_slice(&glyph.to_be_bytes());
            variants.extend_from_slice(&500u16.to_be_bytes());
        }
        variants.extend_from_slice(&cov);
        let variants = constructions(&variants, 0, 0, 5, 2, &mut HashMap::new());
        assert_eq!(variants.len(), 5);
        for (glyph, variant) in [(4, 20), (5, 21), (6, 22), (10, 23), (11, 24)] {
            assert_eq!(variants.get(&glyph).unwrap().variants, [(variant, 500.0)]);
        }
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn system_math_font_has_a_table() {
        // Only meaningful where an open math font is installed (macOS ships STIX Two Math).
        let (face, t) = resolve_math("Cambria Math");
        eprintln!("math font: {} (MATH table: {})", face.family, t.is_some());
        if let Some(t) = t {
            assert!(t.get(C::AxisHeight) > 0.0, "{}", face.family);
            assert!(t.get(C::FractionRuleThickness) > 0.0);
            let paren = face.glyph_for('(');
            assert!(t.vert.get(&paren).is_some_and(|c| !c.variants.is_empty()), "paren variants in {}", face.family);
        }
    }
}
