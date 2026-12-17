use super::*;
use wordcraft_doc::{Block, StoryRef};

/// Original synthetic PDF, with explicit glyph placement rather than an export-only oracle.
fn pdf(streams: &[&str], extra: &[&str]) -> Vec<u8> {
    let kids = (0..streams.len()).map(|i| format!("{} 0 R", 4 + i * 2)).collect::<Vec<_>>().join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Count {} /Kids [{kids}] >>", streams.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    for (i, content) in streams.iter().enumerate() {
        objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> /XObject << /Im {} 0 R >> >> /Contents {} 0 R >>", 4+streams.len()*2, 5+i*2));
        objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
    }
    objects.extend(extra.iter().map(|s| s.to_string()));
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = vec![0];
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let start = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes());
    for offset in offsets.iter().skip(1) {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF", offsets.len()).as_bytes());
    bytes
}

#[test]
fn positioned_words_reflow_without_gluing_or_duplicating_stroked_text() {
    let bytes = pdf(
        &[
            "BT /F1 12 Tf 1 0 0 1 72 720 Tm (Hello) Tj 1 0 0 1 108 720 Tm (world) Tj 1 0 0 1 72 705 Tm (next line) Tj 2 Tr 1 0 0 1 72 660 Tm (Bold) Tj 1 Tr 1 0 0 1 72 630 Tm (Outline) Tj ET",
        ],
        &[],
    );
    let (doc, summary) = read(&bytes, None).unwrap();
    let text = doc.plain_text(StoryRef::Body);
    assert!(text.contains("Hello world next line"), "{text:?}");
    assert!(text.contains("Bold") && !text.contains("BBoolldd"), "{text:?}");
    assert!(text.contains("Outline"), "stroke-only text: {text:?}");
    assert_eq!(summary.pages, 1);
    for p in doc.body.iter().filter_map(|b| if let Block::Para(p) = b.as_ref() { Some(p) } else { None }) {
        assert_eq!(p.runs.iter().map(|r| r.len).sum::<usize>(), p.text.len());
    }
}

#[test]
fn pages_are_separated_and_exported_unicode_styles_remain_editable() {
    let mut source = Document::new();
    let mut heading = Paragraph::with_text(
        "Grüße aus Köln",
        CharProps { size: Some(20.0), bold: Some(true), color: Some(TextColor::Rgb(Rgb(200, 0, 0))), ..Default::default() },
    );
    heading.props.page_break_before = Some(true);
    source.body = vec![para_block(Paragraph::with_text("First page", CharProps::default())), para_block(heading)];
    let bytes = crate::export(&source, &Default::default()).unwrap();
    let (doc, summary) = read(&bytes, None).unwrap();
    assert_eq!(summary.pages, 2);
    assert!(doc.plain_text(StoryRef::Body).contains("Grüße aus Köln"));
    let p = doc.body.iter().filter_map(|b| if let Block::Para(p) = b.as_ref() { Some(p) } else { None }).find(|p| p.text.contains("Grüße")).unwrap();
    assert_eq!(p.props.page_break_before, Some(true));
    assert!(p.runs.iter().any(|r| r.props.size.is_some_and(|s| (s - 20.0).abs() < 0.2)));
    assert!(p.runs.iter().any(|r| r.props.color == Some(TextColor::Rgb(Rgb(200, 0, 0)))));
}

#[test]
fn scan_is_an_inline_picture_with_an_explicit_no_ocr_warning() {
    let bytes = pdf(
        &["q 200 0 0 100 72 500 cm /Im Do Q"],
        &["<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length 6 >>\nstream\nabcdef\nendstream"],
    );
    let (doc, summary) = read(&bytes, None).unwrap();
    assert_eq!(summary.images, 1);
    assert_eq!(summary.text_characters, 0);
    assert!(summary.warnings.iter().any(|w| w.contains("OCR")));
    let p = doc.body[0].as_ref();
    let Block::Para(p) = p else { panic!("paragraph") };
    let InlineObject::Image { w, h, .. } = &p.objects[0] else { panic!("picture") };
    assert!((*w - 200.0).abs() < 0.1 && (*h - 100.0).abs() < 0.1);
}

#[test]
fn malformed_oversized_and_graphics_only_input_do_not_silently_become_blank_documents() {
    assert!(matches!(read(b"%PDF-invalid", None), Err(ImportError::Invalid)));
    assert!(matches!(read(&vec![0; MAX_BYTES + 1], None), Err(ImportError::Limit(_))));
    let bytes = pdf(&["0 0 100 100 re f"], &[]);
    assert!(matches!(read(&bytes, None), Err(ImportError::NoContent)));
    let bytes = pdf(
        &["q 100 0 0 100 0 0 cm /Im Do Q"],
        &[
            "<< /Type /XObject /Subtype /Image /Width 100000 /Height 100000 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length 1 >>\nstream\nx\nendstream",
        ],
    );
    assert!(matches!(read(&bytes, None), Err(ImportError::Limit(_))));
}

#[test]
fn content_sniff_is_bounded_and_recognizes_a_leading_wrapper() {
    assert!(is_pdf(b"\n%PDF-1.7\n"));
    assert!(!is_pdf(b"plain text"));
    let mut late = vec![b' '; 1024];
    late.extend_from_slice(b"%PDF-");
    assert!(!is_pdf(&late));
}

#[test]
fn standard_font_weight_and_slant_survive_without_embedded_font_data() {
    let bytes = pdf(&["BT /F1 18 Tf 72 720 Td (Styled text) Tj ET"], &[]);
    let bytes = String::from_utf8(bytes).unwrap().replace("/Helvetica", "/Helvetica-BoldOblique").into_bytes();
    // hayro repairs the shifted xref; the content offsets themselves are unchanged.
    let (doc, _) = read(&bytes, None).unwrap();
    let p = doc.body[0].as_para().unwrap();
    assert_eq!(p.runs[0].props.bold, Some(true));
    assert_eq!(p.runs[0].props.italic, Some(true));
    assert_eq!(p.runs[0].props.font.as_deref(), Some("Helvetica"));
}

#[test]
fn password_protected_pdf_uses_the_supplied_password() {
    let bytes: Vec<u8> = include!("protected_fixture.rs");
    assert!(matches!(read(&bytes, None), Err(ImportError::NeedsPassword)));
    assert!(matches!(read(&bytes, Some("wrong")), Err(ImportError::WrongPassword)));
    let (doc, summary) = read(&bytes, Some("secret")).unwrap();
    assert!(doc.plain_text(StoryRef::Body).contains("Password protected text"));
    assert!(summary.password_protected, "the unlocked contents are marked protected");
    let (_, plain) = read(&pdf(&["BT /F1 12 Tf 72 720 Td (Open) Tj ET"], &[]), Some("unneeded")).unwrap();
    assert!(!plain.password_protected, "a password for a PDF that has none protects nothing");
}

#[test]
fn quarter_turned_scan_keeps_its_pixel_orientation() {
    let bytes = pdf(
        &["q 200 0 0 100 72 500 cm /Im Do Q"],
        &["<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length 6 >>\nstream\nabcdef\nendstream"],
    );
    let bytes = String::from_utf8(bytes).unwrap().replace("/MediaBox", "/Rotate 90 /MediaBox").into_bytes();
    let (doc, _) = read(&bytes, None).unwrap();
    let p = doc.body[0].as_para().unwrap();
    let InlineObject::Image { media, w, h, .. } = &p.objects[0] else { panic!("picture") };
    let image = image::load_from_memory(&doc.media[media]).unwrap().into_rgba8();
    assert_eq!(image.dimensions(), (1, 2));
    assert_eq!(image.get_pixel(0, 0).0, [b'a', b'b', b'c', 255]);
    assert_eq!(image.get_pixel(0, 1).0, [b'd', b'e', b'f', 255]);
    assert!((*w - 100.0).abs() < 0.1 && (*h - 200.0).abs() < 0.1);
}

#[test]
fn words_hyphenated_at_line_ends_read_whole() {
    let bytes = pdf(
        &[
            "BT /F1 12 Tf 1 0 0 1 72 720 Tm (courts applied the Chev-) Tj 1 0 0 1 72 705 Tm (ron framework to an Anglo-) Tj 1 0 0 1 72 690 Tm (Saxon rule of 1789 and 18-) Tj 1 0 0 1 72 675 Tm (20 as written in it.) Tj ET",
        ],
        &[],
    );
    let (doc, _) = read(&bytes, None).unwrap();
    let text = doc.plain_text(StoryRef::Body);
    assert!(text.contains("courts applied the Chevron framework to an Anglo-Saxon rule of 1789 and 18- 20 as written in it."), "{text:?}");
}

#[test]
fn codec_dimensions_beyond_the_limit_are_refused_before_decoding() {
    // A JPEG whose own header says 20000 x 20000 behind a 2 x 1 picture dictionary.
    let jpeg: &[u8] = &[0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x4E, 0x20, 0x4E, 0x20, 0x03, 0x01, 0x11, 0x00, 0x02, 0x11, 0x00, 0x03, 0x11, 0x00];
    let placeholder = "J".repeat(jpeg.len());
    let image = format!(
        "<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n{placeholder}\nendstream",
        jpeg.len()
    );
    let mut bytes = pdf(&["BT /F1 12 Tf 72 720 Td (Text) Tj ET q 100 0 0 100 0 0 cm /Im Do Q"], &[&image]);
    let at = bytes.windows(placeholder.len()).position(|w| w == placeholder.as_bytes()).unwrap();
    bytes[at..at + jpeg.len()].copy_from_slice(jpeg);
    assert_eq!(jpeg_dimensions(jpeg), Some((20000, 20000)));
    assert!(matches!(read(&bytes, None), Err(ImportError::Limit(_))));
}

#[test]
fn degenerate_picture_placements_are_left_out_and_the_rest_imports() {
    // One picture drawn at zero scale (a hidden placeholder), one scaled past what an f32
    // size can hold (finite as f64, infinite as f32), and text that must still import.
    let image =
        "<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length 6 >>\nstream\nabcdef\nendstream";
    let bytes = pdf(
        &[
            "BT /F1 12 Tf 72 720 Td (Kept text) Tj ET q 0 0 0 0 72 500 cm /Im Do Q",
            "BT /F1 12 Tf 72 720 Td (More text) Tj ET q 300000000000000000000000000000000000000 0 0 1 0 0 cm 10 0 0 1 0 0 cm /Im Do Q",
        ],
        &[image],
    );
    let (doc, summary) = read(&bytes, None).expect("a degenerate picture must not abort the import");
    let text = doc.plain_text(StoryRef::Body);
    assert!(text.contains("Kept text") && text.contains("More text"), "{text:?}");
    assert_eq!(summary.images, 0);
    assert!(summary.warnings.iter().any(|w| w.contains("left out")), "{:?}", summary.warnings);
}

#[test]
fn codec_behind_another_filter_is_bounded_while_it_decodes() {
    // A JBIG2 page of 5000 x 5000 (25 MP, over the import's 16 MP) behind ASCIIHexDecode, so
    // the header pre-check does not see it: the decoder must refuse it under the import's
    // limits, though it decodes under the library's defaults.
    let mut jbig2 = vec![0, 0, 0, 0, 0x30, 0x00, 0x01, 0, 0, 0, 19];
    jbig2.extend_from_slice(&5000u32.to_be_bytes());
    jbig2.extend_from_slice(&5000u32.to_be_bytes());
    jbig2.extend_from_slice(&[0; 11]);
    jbig2.extend_from_slice(&[0, 0, 0, 1, 0x31, 0x00, 0x01, 0, 0, 0, 0]);
    let hex: String = jbig2.iter().map(|b| format!("{b:02X}")).collect::<String>() + ">";
    let image = format!(
        "<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /ImageMask true /Filter [/ASCIIHexDecode /JBIG2Decode] /Length {} >>\nstream\n{hex}\nendstream",
        hex.len()
    );
    let bytes = pdf(&["BT /F1 12 Tf 72 720 Td (Text) Tj ET"], &[&image]);
    let decoded = |pdf: &Pdf| {
        pdf.objects()
            .into_iter()
            .find_map(|o| match o {
                hayro_syntax::object::Object::Stream(s) if s.filters().len() == 2 => Some(s.decoded().is_ok()),
                _ => None,
            })
            .expect("the picture stream")
    };
    assert!(decoded(&Pdf::new(bytes.clone()).unwrap()), "the library's own limit admits 25 MP");
    assert!(!decoded(&open(&bytes, "").unwrap()), "the import's limit must refuse it");
}

#[test]
fn a_header_after_a_byte_order_mark_or_a_wrapper_line_is_a_pdf_but_quoted_text_is_not() {
    let body = pdf(&["BT /F1 12 Tf 72 720 Td (Wrapped text) Tj ET"], &[]);
    let mut bom = b"\xEF\xBB\xBF".to_vec();
    bom.extend_from_slice(&body);
    assert!(is_pdf(&bom), "a byte-order mark before the header");
    let (doc, _) = read(&bom, None).unwrap();
    assert!(doc.plain_text(StoryRef::Body).contains("Wrapped text"));
    let mut wrapped = b"Content-Type: application/pdf\r\n\r\n".to_vec();
    wrapped.extend_from_slice(&body);
    assert!(is_pdf(&wrapped), "a short wrapper before the header");
    assert!(!is_pdf(b"Notes on the format:\n%PDF-1.7 is the line a file starts with.\n"), "text quoting a header");
}

#[test]
fn fill_and_stroke_text_at_the_page_glyph_limit_still_imports() {
    // Each glyph is filled, then stroked: the stroke adds no glyph, so it must not count.
    let text = "a".repeat(MAX_PAGE_GLYPHS);
    let at_limit = pdf(&[&format!("BT /F1 1 Tf 2 Tr 10 700 Td ({text}) Tj ET")], &[]);
    let (_, summary) = read(&at_limit, None).expect("a full page of fill-and-stroke text imports");
    assert!(summary.text_characters >= MAX_PAGE_GLYPHS);
    let over = pdf(&[&format!("BT /F1 1 Tf 2 Tr 10 700 Td ({text}a) Tj ET")], &[]);
    assert!(matches!(read(&over, None), Err(ImportError::Limit(_))), "a glyph past the limit is still refused");
}

#[test]
fn a_separate_stroke_of_the_same_letter_at_another_size_is_not_taken_for_its_fill() {
    let bytes = pdf(&["BT /F1 12 Tf 0 Tr 72 720 Td (A) Tj ET BT /F1 24 Tf 1 Tr 72 720 Td (A) Tj ET"], &[]);
    let (doc, _) = read(&bytes, None).unwrap();
    let runs: Vec<_> =
        doc.body.iter().filter_map(|b| if let Block::Para(p) = b.as_ref() { Some(p) } else { None }).flat_map(|p| p.runs.iter()).collect();
    let sized = |pt: f32| runs.iter().filter(move |r| r.props.size.is_some_and(|s| (s - pt).abs() < 0.2)).collect::<Vec<_>>();
    assert!(!sized(24.0).is_empty(), "the stroked letter is kept: {runs:?}");
    assert!(sized(12.0).iter().all(|r| r.props.bold != Some(true)), "the filled letter is not made bold: {runs:?}");
}

#[test]
fn an_oversized_picture_drawn_at_zero_size_is_left_out_without_failing_the_import() {
    let image =
        "<< /Type /XObject /Subtype /Image /Width 5000 /Height 5000 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length 1 >>\nstream\nx\nendstream";
    let bytes = pdf(&["BT /F1 12 Tf 72 720 Td (Kept text) Tj ET q 0 0 0 0 72 500 cm /Im Do Q"], &[image]);
    let (doc, summary) = read(&bytes, None).expect("a picture nobody sees must not abort the import");
    assert!(doc.plain_text(StoryRef::Body).contains("Kept text"));
    assert!(summary.warnings.iter().any(|w| w.contains("left out")), "{:?}", summary.warnings);
}

#[test]
fn decoded_picture_sizes_count_toward_the_total_pixel_limit() {
    // A 4000 x 4000 JBIG2 page (16 MP, within the per-picture limit) behind a 2 x 1 dictionary,
    // drawn five times: 80 MP decoded, past the 64 MP total, though the dictionaries say 10 pixels.
    let mut jbig2 = vec![0, 0, 0, 0, 0x30, 0x00, 0x01, 0, 0, 0, 19];
    jbig2.extend_from_slice(&4000u32.to_be_bytes());
    jbig2.extend_from_slice(&4000u32.to_be_bytes());
    jbig2.extend_from_slice(&[0; 11]);
    jbig2.extend_from_slice(&[0, 0, 0, 1, 0x31, 0x00, 0x01, 0, 0, 0, 0]);
    let hex: String = jbig2.iter().map(|b| format!("{b:02X}")).collect::<String>() + ">";
    let image = format!(
        "<< /Type /XObject /Subtype /Image /Width 2 /Height 1 /ImageMask true /Filter [/ASCIIHexDecode /JBIG2Decode] /Length {} >>\nstream\n{hex}\nendstream",
        hex.len()
    );
    let draw = "q 10 0 0 10 72 500 cm /Im Do Q ";
    let once = pdf(&[&format!("BT /F1 12 Tf 72 720 Td (Text) Tj ET {draw}")], &[&image]);
    let (_, summary) = read(&once, None).expect("one such picture is within the limits");
    assert_eq!(summary.images, 1);
    let five = pdf(&[&format!("BT /F1 12 Tf 72 720 Td (Text) Tj ET {}", draw.repeat(5))], &[&image]);
    assert!(matches!(read(&five, None), Err(ImportError::Limit(_))));
}

/// Fill-and-stroke text right after fill-only text: its stroke pass repeats its own fills, so
/// nothing reads twice and only it is bold.
#[test]
fn fill_and_stroke_text_after_filled_text_reads_once() {
    let bytes = pdf(&["BT /F1 12 Tf 0 Tr 72 720 Td (Plain ) Tj 2 Tr (Heavy) Tj ET"], &[]);
    let (doc, _) = read(&bytes, None).unwrap();
    let text = doc.plain_text(StoryRef::Body);
    assert_eq!(text.matches("Heavy").count(), 1, "{text:?}");
    assert!(!text.contains("HHeavy") && !text.contains("HeavyHeavy"), "{text:?}");
    let runs: Vec<_> =
        doc.body.iter().filter_map(|b| if let Block::Para(p) = b.as_ref() { Some(p) } else { None }).flat_map(|p| p.runs.iter()).collect();
    assert!(runs.iter().any(|r| r.props.bold == Some(true)), "{runs:?}");
}
