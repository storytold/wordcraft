//! HTML import and export via `craft-html`.

use std::collections::BTreeMap;
use std::sync::Arc;

use wordcraft_doc::para::InlineObject;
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
fn html_model(doc: &Document) -> Result<craft_wordmodel::Document, String> {
    let mut shared = to_shared(doc)?;
    let mut tiffs: BTreeMap<_, _> =
        shared.media.iter_mut().filter(|(_, bytes)| picture::guess_format(bytes).is_some_and(|f| f.to_mime_type() == "image/tiff")).collect();
    if !tiffs.is_empty() {
        doc.objects_in_reading_order(&mut |object| {
            if let InlineObject::Image { media, .. } = object
                && let Some(bytes) = tiffs.remove(media)
                && let Ok(image) = picture::decode(bytes, MAX_DECODED_BYTES)
                && let Ok(png) = picture::encode_png(&image)
            {
                *bytes = Arc::new(png);
            }
        });
    }
    Ok(shared)
}

pub fn export(doc: &Document) -> Result<String, String> {
    Ok(craft_html::doc::export(&html_model(doc)?))
}

pub fn export_fragment(doc: &Document) -> Result<String, String> {
    Ok(craft_html::doc::export_fragment(&html_model(doc)?))
}
