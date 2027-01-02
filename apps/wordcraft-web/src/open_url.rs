//! Open a public document for a same-origin embedding page.

use url::Url;

const LIMIT: usize = 32 * 1024 * 1024;

struct Source {
    url: Url,
    name: String,
}

const INVALID: &str = "Use a public HTTPS document URL or a document on the editor's site.";
const TOO_LARGE: &str = "The linked document exceeds the 32 MiB download limit.";

// Only a page with access to the editor can request a download. The document itself can
// live on another HTTPS origin if that server grants access through CORS.
fn source(page: &str, parent: Option<&str>, input: &str) -> Result<Source, &'static str> {
    let mut base = Url::parse(page).map_err(|_| INVALID)?;
    if !matches!(base.scheme(), "http" | "https") || parent != Some(base.origin().ascii_serialization().as_str()) {
        return Err("Opening a document by URL requires a same-origin embedding page.");
    }
    if input.trim().is_empty() || input.len() > 8192 {
        return Err(INVALID);
    }
    base.set_query(None);
    base.set_fragment(None);
    let mut url = base.join(input).map_err(|_| INVALID)?;
    url.set_fragment(None);
    let local = url.origin() == base.origin();
    if !(url.scheme() == "https" || (local && url.scheme() == "http"))
        || !url.username().is_empty()
        || url.password().is_some()
        || (local && url.path() == base.path())
    {
        return Err(INVALID);
    }

    // Drop intake also imports fonts, pictures and mailing lists. Only supply document
    // extensions and never expose the URL or its query in Recents and downloads.
    let leaf = url.path_segments().and_then(|mut segments| segments.next_back()).unwrap_or_default();
    let name = match leaf.rsplit_once('.') {
        None => "Document".to_owned(), // Let file.open identify a download endpoint by content.
        Some((_, ext)) => {
            let ext = ext.to_ascii_lowercase();
            if !wordcraft_engine::io::is_word_package(&ext)
                && !matches!(ext.as_str(), "doc" | "dot" | "odt" | "ott" | "rtf" | "txt" | "md" | "html" | "htm" | "xml")
            {
                return Err("The URL must point to a supported document.");
            }
            format!("Document.{ext}")
        }
    };
    Ok(Source { url, name })
}

fn chunk_end(received: usize, additional: usize) -> Result<usize, &'static str> {
    received.checked_add(additional).filter(|end| *end <= LIMIT).ok_or(TOO_LARGE)
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn download(input: &str) -> Result<craft::platform::open::DroppedFile, &'static str> {
    use wasm_bindgen::{JsCast as _, closure::Closure};
    use web_sys::{AbortController, ReferrerPolicy, RequestCredentials, RequestInit, RequestMode, RequestRedirect};

    let window = web_sys::window().ok_or(INVALID)?;
    let parent = window.parent().ok().flatten().filter(|w| w != &window).and_then(|w| w.location().origin().ok());
    let file = source(&window.location().href().map_err(|_| INVALID)?, parent.as_deref(), input)?;
    let init = RequestInit::new();
    init.set_credentials(RequestCredentials::Omit);
    init.set_mode(RequestMode::Cors);
    init.set_redirect(RequestRedirect::Error);
    init.set_referrer_policy(ReferrerPolicy::NoReferrer);

    // Keep a stalled server from blocking startup indefinitely. Abort also stops a
    // response that was too large or could not be read to completion.
    let controller = AbortController::new().map_err(|_| FAILED)?;
    init.set_signal(Some(&controller.signal()));
    let timer = controller.clone();
    let abort = Closure::<dyn FnMut()>::new(move || timer.abort());
    let id = window.set_timeout_with_callback_and_timeout_and_arguments_0(abort.as_ref().unchecked_ref(), 30_000).map_err(|_| FAILED)?;
    let result = read(window.fetch_with_str_and_init(file.url.as_str(), &init)).await;
    window.clear_timeout_with_handle(id);
    controller.abort();
    Ok(craft::platform::open::DroppedFile { name: file.name, path: None, bytes: Some(result?.into()), handle: None })
}

#[cfg(target_arch = "wasm32")]
const FAILED: &str = "Couldn't download the linked document. Check the URL and the server's access settings.";

#[cfg(target_arch = "wasm32")]
async fn read(request: js_sys::Promise) -> Result<Vec<u8>, &'static str> {
    use wasm_bindgen::JsCast as _;
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{ReadableStreamDefaultReader, ReadableStreamReadResult, Response};

    let response = JsFuture::from(request).await.map_err(|_| FAILED)?.dyn_into::<Response>().map_err(|_| FAILED)?;
    if response.status() != 200 {
        return Err(FAILED);
    }
    // Count decoded bytes even for compressed or chunked responses without Content-Length.
    let reader = response.body().ok_or(FAILED)?.get_reader().dyn_into::<ReadableStreamDefaultReader>().map_err(|_| FAILED)?;
    let mut bytes = Vec::new();
    loop {
        let item = JsFuture::from(reader.read()).await.map_err(|_| FAILED)?.unchecked_into::<ReadableStreamReadResult>();
        if item.get_done().ok_or(FAILED)? {
            return if bytes.is_empty() { Err("The linked document is empty.") } else { Ok(bytes) };
        }
        let chunk = item.get_value().dyn_into::<js_sys::Uint8Array>().map_err(|_| FAILED)?;
        let start = bytes.len();
        let end = chunk_end(start, chunk.length() as usize)?;
        bytes.try_reserve(end - start).map_err(|_| FAILED)?;
        bytes.resize(end, 0);
        chunk.copy_to(&mut bytes[start..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "https://editor.example/app/index.html?open=other";
    const PARENT: Option<&str> = Some("https://editor.example");

    #[test]
    fn resolves_the_document_against_the_editor_and_keeps_query_data_out_of_its_name() {
        let local = source(PAGE, PARENT, "../files/report.ODT?part=1&mode=read#heading").unwrap();
        assert_eq!(local.url.as_str(), "https://editor.example/files/report.ODT?part=1&mode=read");
        assert!(local.name.ends_with(".odt"));
        assert!(!local.name.contains("part"));
        let public = source(PAGE, PARENT, "https://files.example/download?id=123").unwrap();
        assert_eq!(public.url.as_str(), "https://files.example/download?id=123");
        assert!(!public.name.contains("123"));
    }

    #[test]
    fn a_download_endpoint_without_an_extension_still_opens_a_document() {
        use wordcraft_doc::{Document, StoryRef};
        use wordcraft_engine::io::{open_bytes, save_bytes};

        let doc = Document::from_text("Meeting agenda");
        let bytes = save_bytes("agenda.docx", &doc).unwrap();
        for path in ["/files/agenda.docx", "/files/download?id=123"] {
            let file = source(PAGE, PARENT, path).unwrap();
            let opened = open_bytes(&file.name, &bytes).unwrap();
            assert_eq!(opened.plain_text(StoryRef::Body), doc.plain_text(StoryRef::Body));
        }
    }

    #[test]
    fn refuses_untrusted_embeds_and_non_document_requests() {
        for parent in [None, Some("null"), Some("https://editor.example:444"), Some("https://other.example")] {
            assert!(source(PAGE, parent, "report.docx").is_err());
        }
        for input in [
            "",
            "#fragment",
            "data:text/plain,abc",
            "file:///test.docx",
            "https://user@files.example/test.docx",
            "http://files.example/test.docx",
            "file.ttf",
            "image.png",
            "list.csv",
        ] {
            assert!(source(PAGE, PARENT, input).is_err(), "{input}");
        }
    }

    #[test]
    fn stops_before_copying_a_chunk_that_would_exceed_the_download_limit() {
        assert_eq!(chunk_end(LIMIT - 4, 4), Ok(LIMIT));
        assert!(chunk_end(LIMIT - 4, 5).is_err());
        assert!(chunk_end(1, usize::MAX).is_err());
    }
}
