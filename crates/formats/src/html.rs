//! HTML import and export via `craft-html`.

use std::collections::BTreeMap;
use std::sync::Arc;

use wordcraft_doc::para::{InlineObject, Paragraph};
use wordcraft_doc::{Document, SectionProps};
use wordcraft_geom::{MAX_DECODED_BYTES, picture};

pub use craft_html::doc::{ImageLoader, PAGE_FONT, css_len_pt, decode, decode_as, decode_entity, esc, export_flow, parse, parse_with, unescape};

use crate::{from_shared, shared_section, to_shared};

mod text_breaks;
pub use text_breaks::keep_text_breaks;

pub fn import(html: &str) -> Result<Document, String> {
    from_shared(craft_html::doc::import(html))
}

pub fn import_page(html: &str, images: ImageLoader<'_>) -> Result<Document, String> {
    from_shared(craft_html::doc::import_page(html, images))
}

pub fn import_with(html: &str, images: ImageLoader<'_>) -> Result<Document, String> {
    from_shared(craft_html::doc::import_with(html, images))
}

pub fn import_on(html: &str, images: ImageLoader<'_>, page: &SectionProps) -> Result<Document, String> {
    from_shared(craft_html::doc::import_on(html, images, &shared_section(page)?))
}

/// Most browsers can't display a TIFF (#7229). Give the HTML writer PNG bytes in the export
/// copy only. Decode each referenced picture once, keeping the original if we can't read it.
pub(crate) fn html_model(doc: &Document) -> Result<craft_wordmodel::Document, String> {
    let mut shared = to_shared(doc)?;
    let mut tiffs: BTreeMap<_, _> =
        shared.media.iter_mut().filter(|(_, bytes)| picture::guess_format(bytes).is_some_and(|f| f.to_mime_type() == "image/tiff")).collect();
    if !tiffs.is_empty() {
        // The writer puts no shape, text box or group content in the page (the flow it is given
        // has no boxes), so the walk is never sent into a text box: only the body's own pictures
        // (table cells included) can show. Of those, one the writer leaves out (a hidden or
        // deleted run, a hidden drawing) is not converted either. Which objects of a paragraph
        // are left out is worked out once per paragraph, and only when it holds a TIFF still
        // to convert.
        let mut left_out: Option<(*const Paragraph, Vec<bool>)> = None;
        doc.objects_in_reading_order_at(&mut |para, k| {
            if let Some(InlineObject::Image { media, .. }) = para.objects.get(k)
                && tiffs.contains_key(media)
            {
                if left_out.as_ref().is_none_or(|(seen, _)| !std::ptr::eq(*seen, para)) {
                    left_out = Some((para, left_out_flags(para)));
                }
                let skip = left_out.as_ref().and_then(|(_, flags)| flags.get(k)).copied().unwrap_or(false);
                if !skip
                    && let Some(bytes) = tiffs.remove(media)
                    && let Ok(image) = picture::decode(bytes, MAX_DECODED_BYTES)
                    && let Ok(png) = picture::encode_png(&image)
                {
                    *bytes = Arc::new(png);
                }
            }
            false
        });
    }
    Ok(shared)
}

/// For each object of `para`, whether the HTML writer leaves it out: its run is hidden or
/// deleted, or it is a hidden drawing (as the shared flow drops them).
fn left_out_flags(para: &Paragraph) -> Vec<bool> {
    let mut runs = para.run_ranges().peekable();
    para.objects_with_offsets()
        .map(|(off, object)| {
            while runs.next_if(|(range, _)| range.end <= off).is_some() {}
            let props = runs.peek().map_or(&para.mark, |(_, props)| *props);
            props.hidden == Some(true) || props.del.is_some() || object.frame().is_some_and(|(_, _, f)| f.hidden)
        })
        .collect()
}

pub fn export(doc: &Document) -> Result<String, String> {
    Ok(craft_html::doc::export(&html_model(doc)?))
}

pub fn export_fragment(doc: &Document) -> Result<String, String> {
    Ok(craft_html::doc::export_fragment(&html_model(doc)?))
}
