//! HTML import and export via `craft-html`.

use std::collections::{BTreeMap, HashMap};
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
        // A picture the writer leaves out (a hidden or deleted run, a hidden drawing) is not
        // converted, and neither is anything in the text box of an object it leaves out: the
        // walk is told not to go in. Which objects of a paragraph are left out is worked out
        // once per paragraph (kept for the whole walk, as the walk returns to a paragraph
        // after each text box), and only for a paragraph the walk has a use for it in.
        let mut left_out: HashMap<*const Paragraph, Vec<bool>> = HashMap::new();
        doc.objects_in_reading_order_at(&mut |para, k| {
            // Every TIFF has been dealt with: nothing below can need converting.
            if tiffs.is_empty() {
                return false;
            }
            let Some(object) = para.objects.get(k) else { return true };
            let pending = matches!(object, InlineObject::Image { media, .. } if tiffs.contains_key(media));
            if !pending && object.text_boxes().is_empty() {
                return true;
            }
            let skip = left_out.entry(para).or_insert_with(|| left_out_flags(para)).get(k).copied().unwrap_or(false);
            if skip {
                return false;
            }
            if let InlineObject::Image { media, .. } = object
                && let Some(bytes) = tiffs.remove(media)
                && let Ok(image) = picture::decode(bytes, MAX_DECODED_BYTES)
                && let Ok(png) = picture::encode_png(&image)
            {
                *bytes = Arc::new(png);
            }
            true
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
