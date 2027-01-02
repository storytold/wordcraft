//! Opt-in v1 font evidence for synchronous, single-document CLI jobs.
//! Observe completed placement, never request layout or look up a font.
use crate::{
    DocLayout, Document, Placed, StoryRef,
    para::{ClKind, Cluster, StyleRun},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    fs::OpenOptions,
    io::{self, Write},
    ops::Range,
    path::{Path, PathBuf},
};
use wordcraft_fonts::FaceRef;

thread_local! {
    static JOB: RefCell<Option<Box<Trace>>> = const { RefCell::new(None) };
}
pub(crate) fn enabled() -> bool {
    JOB.with(|slot| slot.borrow().is_some())
}
fn observe(f: impl FnOnce(&mut Trace)) {
    JOB.with(|slot| {
        if let Some(t) = slot.borrow_mut().as_mut() {
            f(t);
        }
    });
}

/// Compact provenance carried through paragraph cache hits. Zero means unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Selection(u8);
impl Selection {
    const MISSING: u8 = 1;
    const ALTERNATE: u8 = 2;
    const SCRIPT: u8 = 4;
    const GLYPH: u8 = 8;
    const REPLACED: u8 = 16;
    const KNOWN: u8 = 32;

    pub(crate) fn new(missing: bool, alternate: bool, script: bool, glyph: bool, replaced: bool, unknown: bool) -> Self {
        Self(
            u8::from(missing)
                | (u8::from(alternate) * Self::ALTERNATE)
                | (u8::from(script) * Self::SCRIPT)
                | (u8::from(glyph) * Self::GLYPH)
                | (u8::from(replaced) * Self::REPLACED)
                | (u8::from(!unknown) * Self::KNOWN),
        )
    }
    pub(crate) fn merged(parts: &[Cluster]) -> Self {
        let Some(first) = parts.first() else { return Self::default() };
        if first.selection.0 != 0 && parts.iter().all(|c| c.style == first.style && c.selection == first.selection) {
            first.selection
        } else {
            Self::default()
        }
    }
    fn reasons(self, style: &StyleRun) -> Vec<&'static str> {
        let mut reasons = Vec::new();
        if self.0 & Self::MISSING != 0 {
            reasons.push("missing-family");
        }
        if self.0 & Self::ALTERNATE != 0 {
            reasons.push("alternate");
        }
        if (style.requested_face.weight >= 600.) != style.rc.bold || style.requested_face.italic != style.rc.italic {
            reasons.push("closest-style");
        }
        if self.0 & Self::SCRIPT != 0 {
            reasons.push("script");
        }
        if self.0 & Self::GLYPH != 0 {
            reasons.push("missing-glyph");
        }
        if self.0 & Self::REPLACED != 0 {
            reasons.push("character-replacement");
        }
        reasons
    }
}

#[derive(Serialize)]
struct Face {
    source: String,
    sha256: String,
    index: u32,
}
#[derive(Serialize, PartialEq)]
struct Attributes {
    subject: String,
    requested: String,
    weight: u16,
    italic: bool,
    resolved: usize,
    actual: usize,
    fallback: Vec<&'static str>,
    synthetic: Vec<&'static str>,
}
#[derive(Serialize)]
struct Run {
    #[serde(flatten)]
    attrs: Attributes,
    clusters: Vec<(usize, usize, Vec<u32>)>,
}
#[derive(Serialize)]
struct Event {
    step: usize,
    pass: usize,
    stage: &'static str,
    status: &'static str,
    errors: Vec<&'static str>,
    runs: Vec<Run>,
}
impl Event {
    fn error(&mut self, code: &'static str) {
        self.status = "incomplete";
        if !self.errors.contains(&code) {
            self.errors.push(code);
        }
    }
}
#[derive(Serialize)]
struct Report {
    schema: u8,
    faces: Vec<Face>,
    events: Vec<Event>,
}

struct Program {
    data: &'static [u8],
    kind: &'static str,
    digest: String,
}
#[derive(Clone, Copy)]
struct Identity {
    index: usize,
    supported: bool,
    last_resort: bool,
}
struct Expected {
    face: u32,
    bold: bool,
    italic: bool,
    gid: u32,
    bytes: usize,
    continued: bool,
}
struct Trace {
    report: Report,
    known: HashMap<u32, Identity>,
    programs: Vec<Program>,
    private: Vec<String>,
    step: usize,
    pass: usize,
    export: bool,
    in_pdf: bool,
    pending: VecDeque<Expected>,
    glyphs: usize,
    runs: usize,
    full: bool,
}

const LIMIT: usize = 4 * 1024 * 1024;

impl Trace {
    fn new(export: bool) -> Self {
        Self {
            known: HashMap::new(),
            report: Report { schema: 1, faces: Vec::new(), events: Vec::new() },
            programs: Vec::new(),
            private: Vec::new(),
            step: 0,
            pass: 0,
            export,
            in_pdf: false,
            pending: VecDeque::new(),
            glyphs: 0,
            runs: 0,
            full: false,
        }
    }
    fn event(&mut self, export: bool) {
        if self.full {
            return;
        }
        if self.report.events.len() >= 1024 {
            self.stop();
            return;
        }
        self.report.events.push(Event {
            step: self.step,
            pass: self.pass,
            stage: if export { "export" } else { "layout" },
            status: "no-layout",
            errors: Vec::new(),
            runs: Vec::new(),
        });
        self.pass += 1;
    }
    fn error(&mut self, code: &'static str) {
        if let Some(e) = self.report.events.last_mut() {
            e.error(code);
        }
    }
    fn stop(&mut self) {
        self.error("size-limit");
        self.full = true;
    }
    fn close_step(&mut self) {
        if self.pass == 0 {
            self.event(self.export);
        }
    }
    fn next(&mut self, export: bool) {
        self.close_step();
        self.step += 1;
        self.pass = 0;
        self.export = export;
    }
    fn identity(&mut self, face: FaceRef) -> Identity {
        if let Some(id) = self.known.get(&face.id()) {
            return *id;
        }
        let id = Identity { index: self.register(face), supported: face.is_static_outline(), last_resort: face.is_last_resort() };
        self.known.insert(face.id(), id);
        id
    }
    fn register(&mut self, face: FaceRef) -> usize {
        let data = face.get().data();
        let kind = face.source_kind();
        let id = self.programs.iter().position(|p| p.kind == kind && std::ptr::eq(p.data, data)).unwrap_or_else(|| {
            let digest = self
                .programs
                .iter()
                .find(|p| p.data == data)
                .map(|p| p.digest.clone())
                .unwrap_or_else(|| Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect());
            self.programs.push(Program { data, kind, digest });
            self.programs.len() - 1
        });
        let source = format!("{kind}:{id}");
        let index = face.index();
        let faces = &mut self.report.faces;
        if let Some(i) = faces.iter().position(|f| f.source == source && f.index == index) {
            return i;
        }
        if let Some(program) = self.programs.get(id) {
            faces.push(Face { source, sha256: program.digest.clone(), index });
        }
        faces.len().saturating_sub(1)
    }
    fn request(&mut self, name: &str) -> String {
        if name.len() <= 128 && !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || " ._-+".contains(c)) {
            return name.to_owned();
        }
        if name.len() > 1024 {
            self.error("request-limit");
            return "private:unknown".into();
        }
        let i = self.private.iter().position(|n| n == name).unwrap_or_else(|| {
            self.private.push(name.to_owned());
            self.private.len() - 1
        });
        format!("private:{i}")
    }
    fn record(&mut self, subject: &str, style: &StyleRun, selection: Selection, range: Range<usize>, ids: Vec<u32>, pdf: bool) {
        self.glyphs += ids.len();
        if self.glyphs > 65536 || self.programs.len() > 256 || self.runs >= 4096 || subject.len() > 512 {
            self.stop();
            return;
        }
        if ids.is_empty() {
            self.error("missing-mapping");
            return;
        }
        let resolved = self.identity(style.requested_face);
        let actual = self.identity(style.face);
        if !resolved.supported || !actual.supported {
            self.error("unsupported-font");
        }
        let mut fallback = selection.reasons(style);
        if range.is_empty() || ids.contains(&0) || actual.last_resort {
            self.error("missing-mapping");
            fallback.push("unmapped");
        }
        if selection.0 & Selection::KNOWN == 0 || style.rc.font.contains(';') {
            self.error("unknown-decision");
        }
        let mut synthetic = Vec::new();
        if style.synth_bold {
            synthetic.push("bold");
        }
        if style.synth_italic {
            synthetic.push("italic");
        }
        let attrs = Attributes {
            subject: subject.to_owned(),
            requested: self.request(&style.rc.font),
            weight: if style.rc.bold { 700 } else { 400 },
            italic: style.rc.italic,
            resolved: resolved.index,
            actual: actual.index,
            fallback,
            synthetic,
        };
        if pdf {
            self.pending.extend(ids.iter().enumerate().map(|(i, &gid)| Expected {
                face: style.face.id(),
                bold: style.synth_bold,
                italic: style.synth_italic,
                gid,
                bytes: range.len(),
                continued: i > 0,
            }));
        }
        if let Some(e) = self.report.events.last_mut() {
            if e.errors.is_empty() {
                e.status = "complete";
            }
            let cluster = (range.start, range.end, ids);
            if let Some(last) = e.runs.last_mut().filter(|r| r.attrs == attrs) {
                last.clusters.push(cluster);
            } else {
                self.runs += 1;
                e.runs.push(Run { attrs, clusters: vec![cluster] });
            }
        }
    }
    fn capture(&mut self, doc: &Document, lay: &DocLayout, pdf: bool) {
        self.event(self.export || pdf);
        if lay.text_boxes != 0 {
            self.error("unsupported-story");
        }
        for (page, pg) in lay.pages.iter().enumerate() {
            for (name, items) in [("header", &pg.header), ("footer", &pg.footer), ("body", &pg.items)] {
                for item in items {
                    if self.full {
                        return;
                    }
                    let Placed::Lines { story, path, para: p, l0, l1, .. } = item else {
                        if !matches!(item, Placed::Rule { .. } | Placed::Cell { .. } | Placed::Fill { .. } | Placed::Clip { .. }) {
                            self.error("unsupported-object");
                        }
                        continue;
                    };
                    let Some(original) = doc.para(*story, path) else {
                        self.error("unknown-subject");
                        continue;
                    };
                    if (name == "body") != (*story == StoryRef::Body)
                        || p.label.is_some()
                        || !p.maths.is_empty()
                        || !p.rubies.is_empty()
                        || p.drop_cap.is_some()
                    {
                        self.error("unsupported-story");
                    }
                    let mut subject = format!("{name}/{page}");
                    let mut path = path.0.as_slice();
                    while let [table, row, cell, tail @ ..] = path {
                        subject.push_str(&format!("/table/{table}/row/{row}/cell/{cell}"));
                        path = tail;
                    }
                    let [n] = path else {
                        self.error("unknown-subject");
                        continue;
                    };
                    subject.push_str(&format!("/para/{n}"));
                    let Some(lines) = p.lines.get(*l0..*l1) else {
                        self.error("missing-lines");
                        continue;
                    };
                    for line in lines {
                        if line.hyphen.is_some() || !line.leaders.is_empty() {
                            self.error("unsupported-decoration");
                        }
                        let Some(cs) = p.clusters.get(line.c0..line.c1) else {
                            self.error("missing-cluster");
                            continue;
                        };
                        if cs.len() > 65536 {
                            self.stop();
                            return;
                        }
                        let mut order: Vec<usize> = (0..cs.len()).collect();
                        if !line.vis.is_empty() {
                            order.sort_by(|a, b| {
                                line.cl_left(line.c0 + *a).partial_cmp(&line.cl_left(line.c0 + *b)).unwrap_or(std::cmp::Ordering::Equal)
                            });
                        }
                        let mut skip = 0;
                        for i in order {
                            if self.full {
                                return;
                            }
                            let Some(c) = cs.get(i) else { continue };
                            if !matches!(c.kind, ClKind::Text | ClKind::Space) {
                                if matches!(c.kind, ClKind::Object(_)) {
                                    self.error("unsupported-object");
                                }
                                continue;
                            }
                            if i < skip {
                                continue;
                            }
                            let Some(style) = p.styles.get(c.style as usize) else {
                                self.error("missing-style");
                                continue;
                            };
                            let Some(gs) = p.glyphs.get(c.g0 as usize..c.g1 as usize) else {
                                self.error("missing-glyphs");
                                continue;
                            };
                            if gs.len() > 65536 {
                                self.stop();
                                return;
                            }
                            if let Ok(field) = p.shown.binary_search_by_key(&(line.c0 + i), |(k, _, _)| *k)
                                && let Some((_, text, ranges)) = p.shown.get(field)
                            {
                                let key = format!("{subject}/field/{field}");
                                if gs.len() != ranges.len() || (gs.is_empty() && !text.is_empty()) {
                                    self.error("field-ranges");
                                    continue;
                                }
                                let mut at = 0;
                                while let Some(range) = ranges.get(at) {
                                    let end = at + ranges.iter().skip(at).take_while(|r| *r == range).count();
                                    if text.get(range.clone()).is_none() {
                                        self.error("field-ranges");
                                    }
                                    let ids = gs.get(at..end).unwrap_or_default().iter().map(|g| g.gid).collect();
                                    self.record(&key, style, c.selection, range.clone(), ids, pdf);
                                    if self.full {
                                        return;
                                    }
                                    at = end;
                                }
                            } else {
                                let mut end = c.end;
                                // A ligature may have extra caret stops without their own glyphs.
                                if line.vis.is_empty() && !gs.is_empty() {
                                    for (j, next) in cs.iter().enumerate().skip(i + 1) {
                                        if next.style != c.style || next.g0 != next.g1 || next.start != end || next.kind != ClKind::Text {
                                            break;
                                        }
                                        end = next.end;
                                        skip = j + 1;
                                    }
                                }
                                if original.text.get(c.start..end).is_none() {
                                    self.error("invalid-range");
                                }
                                self.record(&subject, style, c.selection, c.start..end, gs.iter().map(|g| g.gid).collect(), pdf);
                            }
                        }
                    }
                }
            }
        }
    }
    fn bytes(mut self) -> io::Result<Vec<u8>> {
        self.close_step();
        let bytes = serde_json::to_vec(&self.report)?;
        if bytes.len() <= LIMIT {
            return Ok(bytes);
        }
        self.report.faces.clear();
        self.report.events.clear();
        self.full = false;
        self.event(self.export);
        self.stop();
        Ok(serde_json::to_vec(&self.report)?)
    }
}

/// A job is scoped to the calling thread, including all its synchronous commands.
pub struct Job(Option<PathBuf>, std::marker::PhantomData<std::rc::Rc<()>>);
impl Job {
    pub fn start(path: Option<&Path>, export: bool) -> io::Result<Self> {
        if let Some(p) = path {
            if enabled() || p.symlink_metadata().is_ok() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            JOB.with(|slot| *slot.borrow_mut() = Some(Box::new(Trace::new(export))));
        }
        Ok(Self(path.map(Path::to_owned), std::marker::PhantomData))
    }
    pub fn command(&self, id: &str, params: &serde_json::Value) {
        if self.0.is_some() {
            let export = matches!(id, "file.strictReport" | "file.exportPdf" | "file.exportPng")
                || id == "file.save" && params.get("path").and_then(|v| v.as_str()).is_some_and(pdf_path);
            observe(|t| t.next(export));
        }
    }
    pub fn save(&self, path: &str) {
        if self.0.is_some() {
            observe(|t| t.next(pdf_path(path)));
        }
    }
    pub fn finish(self) -> io::Result<()> {
        if let Some(path) = &self.0 {
            let trace = JOB.with(|slot| slot.borrow_mut().take()).ok_or(io::ErrorKind::InvalidData)?;
            let bytes = trace.bytes()?;
            // Only after normal saves. Even an alias of a newly created output must fail.
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts.open(path)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        Ok(())
    }
}
fn pdf_path(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}
impl Drop for Job {
    fn drop(&mut self) {
        if self.0.is_some() {
            JOB.with(|slot| *slot.borrow_mut() = None);
        }
    }
}

pub(crate) fn placed(doc: &Document, lay: &DocLayout) {
    observe(|t| {
        if !t.in_pdf {
            t.capture(doc, lay, false);
        }
    });
}

/// Inside PDF export the same placement is inspected once per real drawing attempt.
pub struct PdfScope(bool);
pub fn pdf_scope() -> PdfScope {
    let mut previous = false;
    observe(|t| {
        previous = t.in_pdf;
        t.in_pdf = true;
    });
    PdfScope(previous)
}
impl Drop for PdfScope {
    fn drop(&mut self) {
        observe(|t| t.in_pdf = self.0);
    }
}
pub struct Drawing;
pub fn drawing(doc: &Document, lay: &DocLayout, outlined: bool) -> Drawing {
    observe(|t| {
        t.capture(doc, lay, true);
        if outlined {
            t.error("outlined");
        }
    });
    Drawing
}
impl Drop for Drawing {
    fn drop(&mut self) {
        observe(|t| {
            if !t.pending.is_empty() {
                t.error("missing-draw");
                t.pending.clear();
            }
        });
    }
}
/// Check each actual draw before PDF subsetting. Batch boundaries can change.
pub fn draw(face: FaceRef, bold: bool, italic: bool, glyphs: &[(u32, f32, f32)], text: &str, ranges: &[Range<usize>]) {
    observe(|t| {
        if t.full {
            return;
        }
        if glyphs.len() != ranges.len() {
            t.error("draw-ranges");
        }
        let mut last = None;
        for ((gid, _, _), range) in glyphs.iter().zip(ranges) {
            let Some(g) = t.pending.pop_front() else {
                t.error("extra-draw");
                return;
            };
            if (g.face, g.gid, g.bold, g.italic) != (face.id(), *gid, bold, italic) {
                t.error("draw-face-or-glyph");
            }
            if text.get(range.clone()).is_none()
                || range.len() != g.bytes
                || (if g.continued { last != Some(range) } else { range.start != last.map_or(0, |r: &Range<usize>| r.end) })
            {
                t.error("draw-ranges");
            }
            last = Some(range);
        }
        if last.is_none_or(|r| r.end != text.len()) {
            t.error("draw-ranges");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::Pos;

    fn document(text: &str, font: &str) -> Document {
        let mut d = Document::from_text(text);
        let _ = d.format_range(&Pos::body(0, 0), &Pos::body(0, text.len()), &|c| c.font = Some(font.into()));
        d
    }
    fn test_job() -> Job {
        assert!(!enabled());
        JOB.with(|slot| *slot.borrow_mut() = Some(Box::new(Trace::new(false))));
        Job(Some(PathBuf::new()), std::marker::PhantomData)
    }
    #[test]
    fn resolution_count_is_unchanged() {
        use wordcraft_fonts::word::RESOLUTION_CALLS;
        let d = document("x ∞\u{338} y", "Source Serif 4");
        let count = || {
            RESOLUTION_CALLS.with(|n| n.set(0));
            let _ = measure(&d);
            RESOLUTION_CALLS.with(std::cell::Cell::get)
        };
        let _ = count();
        let before = count();
        assert!(before > 0);
        let _job = test_job();
        assert_eq!(before, count());
    }
    fn measure(d: &Document) -> DocLayout {
        crate::layout(d, &mut crate::LayoutCache::new(), &Default::default())
    }
    fn trace(d: &Document) -> Trace {
        let mut t = Trace::new(false);
        let _job = test_job();
        t.capture(d, &measure(d), false);
        t
    }
    #[test]
    fn disabled_and_cached_placement() {
        let d = document("Skúška Ω", "Source Sans 3");
        let before = measure(&d);
        assert!(!enabled());
        let _job = test_job();
        let mut cache = crate::LayoutCache::new();
        let first = crate::layout(&d, &mut cache, &Default::default());
        let second = crate::layout(&d, &mut cache, &Default::default());
        assert_eq!((before.pages.len(), first.pages.len()), (1, second.pages.len()));
        observe(|t| {
            assert_eq!(t.programs.len(), 1);
            let events = &t.report.events;
            assert_eq!(events.len(), 2);
            assert_eq!(events[0].status, "complete");
            assert_eq!(events[0].runs[0].clusters, events[1].runs[0].clusters);
            assert_eq!(events[0].runs[0].clusters.last().map(|c| c.1), Some("Skúška Ω".len()));
        });
    }
    #[test]
    fn unmapped_character_cannot_pass() {
        let t = trace(&document("\u{40000}", "Source Serif 4"));
        let e = &t.report.events[0];
        assert_eq!(e.status, "incomplete");
        assert!(e.errors.contains(&"missing-mapping"));
        assert!(e.runs[0].attrs.fallback.contains(&"unmapped"));
    }
    #[test]
    fn ligature_and_spaces() {
        let t = trace(&document("fi a", "Source Serif 4"));
        let e = &t.report.events[0];
        assert_eq!(e.status, "complete");
        let cs = &e.runs[0].clusters;
        assert_eq!((cs.len(), cs[0].0, cs[0].1, cs[0].2.len(), cs[1].0), (3, 0, 2, 1, 2));
    }
    #[test]
    fn combining_mark_moves_base_to_fallback() {
        let t = trace(&document("x ∞\u{338} y", "Source Serif 4"));
        let e = &t.report.events[0];
        assert_eq!(e.status, "complete");
        let r = &e.runs[1];
        assert_ne!(r.attrs.resolved, r.attrs.actual);
        assert_eq!(r.attrs.fallback, ["missing-glyph"]);
        assert_eq!((r.clusters[0].0, r.clusters[0].1), (2, 7));
    }
    #[test]
    fn missing_family_stays_visible_when_primary_draws() {
        let t = trace(&document("Žilina Ω", "Missing-983742"));
        let r = &t.report.events[0].runs[0];
        assert_eq!(r.attrs.resolved, r.attrs.actual);
        assert!(r.attrs.fallback.contains(&"missing-family"));
    }
    #[test]
    fn synthetic_bold_and_slant() {
        let mut d = document("A", "JetBrains Mono");
        let _ = d.format_range(&Pos::body(0, 0), &Pos::body(0, 1), &|c| {
            c.bold = Some(true);
            c.italic = Some(true);
        });
        let t = trace(&d);
        let r = &t.report.events[0].runs[0];
        assert_eq!(r.attrs.synthetic, ["bold", "italic"]);
        assert!(r.attrs.fallback.contains(&"closest-style"));
    }
    #[test]
    fn no_layout_does_not_resolve() -> io::Result<()> {
        let json: serde_json::Value = serde_json::from_slice(&Trace::new(false).bytes()?)?;
        assert_eq!(json["events"][0]["status"], "no-layout");
        assert_eq!(json["faces"], serde_json::json!([]));
        Ok(())
    }
    #[test]
    fn paths_are_opaque_and_distinct() {
        let mut t = Trace::new(false);
        assert_eq!(t.request("a/duplicate.ttf"), "private:0");
        assert_eq!(t.request(r"b\duplicate.ttf"), "private:1");
        assert_eq!(t.request("a/duplicate.ttf"), "private:0");
    }
    #[test]
    fn bounded_job_fails_closed() -> io::Result<()> {
        let mut t = Trace::new(false);
        for _ in 0..1030 {
            t.next(false);
        }
        let e = t.report.events.last().ok_or(io::ErrorKind::InvalidData)?;
        assert_eq!(e.status, "incomplete");
        assert_eq!(e.errors, ["size-limit"]);
        assert!(t.bytes()?.len() < LIMIT);
        Ok(())
    }
    #[test]
    fn unmatched_export_is_incomplete() {
        let _job = test_job();
        let d = document("A", "Source Sans 3");
        let lay = measure(&d);
        drop(drawing(&d, &lay, false));
        observe(|t| assert!(t.report.events.last().is_some_and(|e| e.errors == ["missing-draw"])));
    }
}
