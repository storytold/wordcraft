//! Format crates registered with the I/O dispatcher.

use wordcraft_doc::Document;

/// Open a format other than plain text / JSON; files that give no page size (Markdown, HTML)
/// start on `page`.
pub fn open(ext: &str, bytes: &[u8], page: &wordcraft_doc::SectionProps) -> Option<Result<Document, String>> {
    match ext {
        "docx" | "docm" | "dotx" | "dotm" => Some(crate::io::read_docx(bytes, None).map_err(|e| e.to_string())),
        "doc" | "dot" => Some(wordcraft_docbin::read(bytes).map_err(|e| e.to_string())),
        // Word XML Document (Flat OPC) or Word 2003 XML, told apart by the root element.
        "xml" => Some(wordcraft_docx::read_xml(bytes).map_err(|e| e.to_string())),
        // HTML, Markdown, RTF…: pictures fit the text width (see `io::fit_pictures`). An
        // OpenDocument file says how big they are, and one wider than the text is meant to be;
        // changing it would take its paragraph off being written as read. Its reader fits those
        // that state no size.
        other => wordcraft_formats::import_on(other, bytes, page).map(|r| {
            r.map(|mut doc| {
                let odf = matches!(other, "odt" | "ott" | "fodt");
                if !odf {
                    crate::io::fit_pictures(&mut doc);
                }
                draw_charts(&mut doc, odf);
                doc
            })
        }),
    }
}

/// Draw the charts a reader left undrawn (ODT charts come as their chart model alone): in the
/// document's theme colours, at their size. With `odf`, scatter series are set to markers without
/// a line first (see `markers_only_scatter`).
pub(crate) fn draw_charts(doc: &mut Document, odf: bool) {
    use wordcraft_doc::para::InlineObject;
    /// Groups nest at most this deep here (the readers flatten deeper ones).
    const DEPTH: usize = 16;
    fn undrawn(o: &InlineObject, depth: usize) -> bool {
        match o {
            InlineObject::Graphic { graphic, .. } => graphic.chart.is_some() && graphic.items.is_empty(),
            InlineObject::Group { children, .. } if depth < DEPTH => children.iter().any(|c| undrawn(&c.obj, depth + 1)),
            _ => false,
        }
    }
    fn draw(o: &mut InlineObject, theme: &[wordcraft_doc::Rgb], odf: bool, depth: usize) {
        match o {
            InlineObject::Group { children, .. } if depth < DEPTH => children.iter_mut().for_each(|c| draw(&mut c.obj, theme, odf, depth + 1)),
            o if undrawn(o, depth) => {
                if odf {
                    markers_only_scatter(o);
                }
                crate::cmd::chart::redraw(o, theme)
            }
            _ => {}
        }
    }
    // The ODF reader does not read a scatter chart's line setting, so every scatter series of an
    // opened ODF file is set to markers without a line, as the ODF writer writes them. A series
    // with its markers turned off gets them back, as Change Chart Type does, so it is still drawn.
    fn markers_only_scatter(o: &mut InlineObject) {
        if let InlineObject::Graphic { graphic, .. } = o
            && let Some(spec) = graphic.chart.as_deref()
            && spec.kind == wordcraft_doc::chart::ChartType::Scatter
            && spec.series.iter().any(|s| !s.no_line || s.markers == Some(false))
        {
            let mut spec = spec.clone();
            for series in &mut spec.series {
                series.no_line = true;
                if series.markers == Some(false) {
                    series.markers = None;
                }
            }
            std::sync::Arc::make_mut(graphic).chart = Some(std::sync::Arc::new(spec));
        }
    }
    let theme = doc.settings.theme_colors.clone();
    // (Markup kept as read for these charts is still written as read after they are drawn,
    // scatter charts included.)
    doc.fill_objects(&|o| undrawn(o, 0), &mut |o| draw(o, &theme, odf, 0));
}

/// Save to a format other than plain text / JSON.
pub fn save(ext: &str, doc: &Document, opts: &crate::io::ExportOptions) -> Option<Result<Vec<u8>, String>> {
    // .docx/.docm/.dotx/.dotm: the extension picks the package flavour Word expects.
    if let Some(flavor) = wordcraft_docx::Flavor::from_ext(ext) {
        let bytes =
            if opts.flatten_radio_controls { wordcraft_docx::write_as_flattening_radios(doc, flavor) } else { wordcraft_docx::write_as(doc, flavor) };
        return Some(bytes.map_err(|e| e.to_string()));
    }
    match ext {
        "xml" if opts.word2003 => Some(wordcraft_docx::write_wordml2003(doc).map_err(|e| e.to_string())),
        "xml" => Some(wordcraft_docx::write_flat(doc).map_err(|e| e.to_string())),
        "png" => Some(render_png(doc, 0, 2.0, opts)),
        "pdf" => Some(export_pdf(doc, opts, |_| {})),
        "htm" | "html" | "xhtml" | "rtf" => {
            let with_pictures = with_chart_pictures(doc);
            wordcraft_formats::export_with(ext, &with_pictures, &wordcraft_formats::ExportOptions { comments: opts.markup && opts.comments })
        }
        other => wordcraft_formats::export_with(other, doc, &wordcraft_formats::ExportOptions { comments: opts.markup && opts.comments }),
    }
}

/// Export an appearance of charts to formats that write images but cannot write editable charts.
fn with_chart_pictures(doc: &Document) -> Document {
    use wordcraft_doc::graphic::GraphicKind;
    use wordcraft_doc::para::InlineObject;

    let mut output = doc.clone();
    let mut media = Document::new();
    media.media = std::mem::take(&mut output.media);
    let visible_chart = |o: &InlineObject| {
        matches!(o, InlineObject::Graphic { graphic, w, h, float, .. }
            if graphic.kind == GraphicKind::Chart && !graphic.items.is_empty() && !float.hidden
                && w.is_finite() && h.is_finite() && *w > 0.0 && *h > 0.0)
    };
    // HTML and RTF both omit groups. A chart group in the text has to become one picture,
    // not a row of separate pictures: sibling positions and stacking are part of the drawing.
    let grouped_chart = |o: &InlineObject| {
        matches!(o, InlineObject::Group { w, h, float, .. }
            if w.is_finite() && h.is_finite() && *w > 0.0 && *h > 0.0 && !float.hidden
            && float.wrap == wordcraft_doc::para::Wrap::Inline
            && o.group_rects(0.0, 0.0, *w, *h).iter().any(|(_, child)| visible_chart(child)))
    };
    output.objects_mut(&|o| visible_chart(o) || grouped_chart(o), &mut |obj| {
        if grouped_chart(obj) {
            let Some((w, h, float)) = obj.frame() else { return };
            let area = wordcraft_geom::Rect::new(0.0, 0.0, w, h);
            let mut local = obj.clone();
            if let Some(f) = local.float_mut() {
                f.rot = 0.0;
                f.flip_h = false;
                f.flip_v = false;
            }
            let page = wordcraft_layout::Page::default();
            let opts = wordcraft_layout::display::DisplayOptions::default();
            let mut drawn = Document::new();
            drawn.media = std::mem::take(&mut media.media);
            if let InlineObject::Group { children, .. } = &mut local {
                for child in children.iter_mut().filter(|c| visible_chart(&c.obj)) {
                    let InlineObject::Graphic { w, h, alt, float, graphic } = &child.obj else { continue };
                    let rect = wordcraft_geom::Rect::new(0.0, 0.0, *w, *h);
                    let items = wordcraft_layout::display::graphic_draws(doc, graphic, rect, 1.0);
                    let png = wordcraft_render::render_items(doc, &items, rect, 2.0_f32.min(1024.0 / w.max(*h)), &Default::default()).to_png();
                    if !png.is_empty() {
                        child.obj = InlineObject::Image {
                            media: drawn.add_media(png, "png"),
                            w: *w,
                            h: *h,
                            alt: alt.clone(),
                            float: float.clone(),
                            crop: [0.0; 4],
                            fx: Default::default(),
                            ole: None,
                        };
                    }
                }
            }
            let items = wordcraft_layout::display::object_display(doc, &page, &local, area, None, &opts);
            let png = wordcraft_render::render_items(&drawn, &items, area, 2.0_f32.min(1024.0 / w.max(h)), &Default::default()).to_png();
            media.media = drawn.media;
            if !png.is_empty() && !items.is_empty() {
                let alt = if obj.alt_text().is_empty() {
                    local
                        .group_rects(0.0, 0.0, w, h)
                        .iter()
                        .filter_map(|(_, child)| (!child.alt_text().is_empty()).then_some(child.alt_text()))
                        .collect::<Vec<_>>()
                        .join("; ")
                } else {
                    obj.alt_text().to_string()
                };
                *obj = InlineObject::Image {
                    media: media.add_media(png, "png"),
                    w,
                    h,
                    alt,
                    float: float.clone(),
                    crop: [0.0; 4],
                    fx: Default::default(),
                    ole: None,
                };
            }
            return;
        }
        let InlineObject::Graphic { w, h, alt, float, graphic } = obj else { return };
        let area = wordcraft_geom::Rect::new(0.0, 0.0, *w, *h);
        let items = wordcraft_layout::display::graphic_draws(doc, graphic, area, 1.0);
        // Keep high-resolution appearances for common chart sizes and cap large rasters.
        let scale = 2.0_f32.min(1024.0 / w.max(*h));
        let png = wordcraft_render::render_items(doc, &items, area, scale, &Default::default()).to_png();
        if !png.is_empty() {
            *obj = InlineObject::Image {
                media: media.add_media(png, "png"),
                w: *w,
                h: *h,
                alt: alt.clone(),
                float: float.clone(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            };
        }
    });
    output.media = media.media;
    output
}

/// Write the PDF and let the caller inspect its rendered layout.
pub(crate) fn export_pdf(
    doc: &Document,
    opts: &crate::io::ExportOptions,
    inspect: impl FnOnce(&wordcraft_layout::DocLayout),
) -> Result<Vec<u8>, String> {
    // Output shows the fields Word fills in as it prints.
    let out = crate::cmd::references::output_fields(doc);
    let doc = out.as_ref().unwrap_or(doc);
    crate::strict::export_pdf(&pdf_document(doc), opts, inspect)
}

/// A UTC date and time (a `Z` or an offset) as Word writes `w:date`: the wall-clock time in the
/// zone `zone` gives for an instant (seconds east of UTC), with a `Z` Word writes but doesn't
/// mean. Word read the UTC dates WordCraft wrote as local time, shifted by the user's offset from
/// UTC (#6851). None for anything else (no zone or no time of day, before 1970, unreadable).
pub(crate) fn word_date(date: &str, zone: impl Fn(u64) -> i64) -> Option<String> {
    let utc = u64::try_from(chrono::DateTime::parse_from_rfc3339(date.trim()).ok()?.timestamp()).ok()?;
    Some(crate::cmd::iso_from_unix_secs(utc.checked_add_signed(zone(utc))?))
}

/// How a page image is drawn: the printed page, headers and footers at full strength, tracked
/// changes marked as Track Changes Options mark them. One place for `file.exportPng`,
/// `file.strictReport`'s page check and a downloaded page image.
pub(crate) fn page_image_options(opts: &crate::io::ExportOptions) -> wordcraft_render::RenderOptions {
    let mut ro = wordcraft_render::RenderOptions { display: crate::strict::png_display(), ..Default::default() };
    ro.display.revisions = opts.revisions.clone();
    ro
}

/// Render page `page` as PNG at `scale` px/pt. With Print Markup's comments the page has its
/// markup area with the comments in balloons (page images always show tracked changes).
pub fn render_png(doc: &Document, page: usize, scale: f32, opts: &crate::io::ExportOptions) -> Result<Vec<u8>, String> {
    let out = crate::cmd::references::output_fields(doc);
    let doc = out.as_ref().unwrap_or(doc);
    let lo = wordcraft_layout::LayoutOptions {
        comment_balloons: opts.markup && opts.comments,
        hide_marked: opts.revisions.hidden_deletions(),
        numeral: opts.numeral,
        output_page_refs: true,
        bookmark_error: crate::locale::bookmark_error(),
        ..Default::default()
    };
    let l = wordcraft_layout::layout(doc, &mut wordcraft_layout::LayoutCache::new(), &lo);
    let p = l.pages.get(page).ok_or_else(|| format!("no page {}", page + 1))?;
    if opts.strict {
        let display = page_image_options(opts).display;
        let report = crate::strict::strict_report(doc, &l, &display, Some(page..=page), wordcraft_layout::StrictOutput::Png);
        if !report.passed() {
            return Err(report.refusal());
        }
    }
    let img = wordcraft_render::render_page(doc, p, scale, &page_image_options(opts));
    Ok(img.to_png())
}

/// Supply an absent or unreadable PDF creation date without changing the document or advancing
/// its revision. This covers direct exports and web downloads, which do not pass through
/// `stamp_save`.
///
/// Unreadable, not only absent: the DOCX reader takes `core.created` as it finds it, so a file can
/// arrive carrying something like `not-a-date`. The PDF writer cannot put that in a document and
/// falls back to the clock, which is the one thing a pinned date is meant to stop -- so the
/// question asked here is the writer's own (`reads_as_date`), not whether the string is empty
/// (noted in review).
pub(crate) fn pdf_document(doc: &Document) -> std::borrow::Cow<'_, Document> {
    let mut output = std::borrow::Cow::Borrowed(doc);
    if !wordcraft_pdf::reads_as_date(&doc.core.created) {
        output.to_mut().core.created = crate::cmd::saved_iso();
    }
    output
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// New York in 2026: daylight saving time from 8 March 07:00 UTC to 1 November 06:00 UTC.
    pub(crate) fn new_york(t: u64) -> i64 {
        if (1_772_953_200..1_793_512_800).contains(&t) { -4 * 3600 } else { -5 * 3600 }
    }

    /// Word dates `w:date` in local wall-clock time with a `Z`; the change keeps UTC (#6851).
    #[test]
    fn word_dates_tracked_changes_in_local_time() {
        let plus8 = |_| 8 * 3600;
        // The issue's edit: 08:33:24 UTC at UTC+8, which Word showed as 8:33 AM.
        assert_eq!(word_date("2026-11-16T08:33:24Z", plus8).as_deref(), Some("2026-11-16T16:33:24Z"));
        // A date naming its offset is that instant, whatever the zone.
        assert_eq!(word_date("2026-11-16T16:33:24+08:00", plus8).as_deref(), Some("2026-11-16T16:33:24Z"));
        // West of UTC, the date can go back a day.
        assert_eq!(word_date("2026-01-01T03:00:00Z", new_york).as_deref(), Some("2025-12-31T22:00:00Z"));

        // The repeated hour: 05:30 and 06:30 UTC are both 01:30 in New York; `dateUtc` keeps them
        // apart. Either side of a change of offset takes the offset at that instant.
        assert_eq!(word_date("2026-11-01T05:30:00Z", new_york).as_deref(), Some("2026-11-01T01:30:00Z"));
        assert_eq!(word_date("2026-11-01T06:30:00Z", new_york).as_deref(), Some("2026-11-01T01:30:00Z"));
        assert_eq!(word_date("2026-11-01T04:30:00Z", new_york).as_deref(), Some("2026-11-01T00:30:00Z"));
        assert_eq!(word_date("2026-11-01T07:30:00Z", new_york).as_deref(), Some("2026-11-01T02:30:00Z"));
        assert_eq!(word_date("2026-03-08T06:30:00Z", new_york).as_deref(), Some("2026-03-08T01:30:00Z"));
        assert_eq!(word_date("2026-03-08T07:30:00Z", new_york).as_deref(), Some("2026-03-08T03:30:00Z"));

        // Anything else is left as it is: no zone, no time of day, before 1970, not a date.
        for date in ["", "2026-11-16T08:33:24", "2026-11-16", "1969-12-31T23:00:00Z", "yesterday", "2026-13-01T00:00:00Z"] {
            assert_eq!(word_date(date, plus8), None, "{date:?}");
        }
        // A hostile zone or a far date doesn't overflow.
        for zone in [i64::MAX, i64::MIN] {
            let _ = word_date("2026-11-16T08:33:24Z", |_| zone);
        }
        assert!(word_date("9999-12-31T23:59:59Z", plus8).is_some());
    }

    /// A page image is the printed page: headers and footers draw at full strength (#6267).
    #[test]
    fn a_page_image_draws_headers_at_full_strength() {
        let opts = crate::io::ExportOptions::default();
        let ro = page_image_options(&opts);
        assert!(!ro.display.dim_header, "a page image is the printed page");
        assert_eq!(ro.display.revisions, opts.revisions, "the Track Changes Options reach the image");

        let mut d = Document::from_text("body");
        let png = wordcraft_geom::picture::encode_format(
            &image::DynamicImage::from(image::RgbaImage::from_pixel(4, 4, image::Rgba([200, 0, 0, 255]))),
            image::ImageFormat::Png,
        )
        .unwrap();
        let media = d.add_media(png, "png");
        let mut hp = wordcraft_doc::Paragraph::new();
        let obj = wordcraft_doc::para::InlineObject::Image {
            media,
            w: 40.0,
            h: 40.0,
            alt: String::new(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        };
        hp.insert_object(0, obj, &Default::default()).unwrap();
        let id = d.add_part(wordcraft_doc::PartKind::Header, vec![wordcraft_doc::para_block(hp)]);
        d.last_section.headers.default = Some(id);

        let rendered = render_png(&d, 0, 1.0, &opts).unwrap();
        let l = wordcraft_layout::layout(&d, &mut wordcraft_layout::LayoutCache::new(), &wordcraft_layout::LayoutOptions::default());
        let full = wordcraft_render::render_page(&d, &l.pages[0], 1.0, &ro).to_png();
        let dimmed = wordcraft_render::render_page(&d, &l.pages[0], 1.0, &wordcraft_render::RenderOptions::default()).to_png();
        assert_eq!(rendered, full, "render_png draws headers at full strength");
        assert_ne!(rendered, dimmed, "render_png does not dim headers");
    }
}
