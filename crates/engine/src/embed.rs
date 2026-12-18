//! The fonts a document writes into the file it is saved as (ECMA-376 Part 1 §17.8).
//!
//! The fonts the document uses are embedded as the installed faces of each family, whose licence
//! allows embedding. The fonts every system has are left out, unless the document asks for them
//! (Word's "Do not embed common system fonts").

use wordcraft_docx::FontFace;

/// The fonts every system has, which a file leaves out unless it asks for them.
const COMMON_SYSTEM_FONTS: [&str; 22] = [
    "Arial",
    "Arial Black",
    "Arial Narrow",
    "Book Antiqua",
    "Bookman Old Style",
    "Calibri",
    "Calibri Light",
    "Cambria",
    "Century Gothic",
    "Comic Sans MS",
    "Consolas",
    "Courier New",
    "Georgia",
    "Impact",
    "Lucida Sans",
    "Microsoft Sans Serif",
    "Palatino Linotype",
    "Segoe UI",
    "Tahoma",
    "Times New Roman",
    "Trebuchet MS",
    "Verdana",
];

/// Is `family` a font every system has?
pub fn is_common_system_font(family: &str) -> bool {
    COMMON_SYSTEM_FONTS.iter().any(|f| f.eq_ignore_ascii_case(family))
}

/// The files of the installed faces of `family` that may be embedded: the Regular, Bold, Italic
/// and Bold Italic faces the system has, whose licence allows embedding.
pub fn embeddable_faces(family: &str) -> Vec<(FontFace, Vec<u8>)> {
    wordcraft_fonts::embed::embeddable_faces(family).into_iter().map(|(face, bytes)| (font_face(face), bytes)).collect()
}

/// The face, as the font table names it.
fn font_face(face: wordcraft_fonts::embed::Face) -> FontFace {
    match face {
        wordcraft_fonts::embed::Face::Regular => FontFace::Regular,
        wordcraft_fonts::embed::Face::Bold => FontFace::Bold,
        wordcraft_fonts::embed::Face::Italic => FontFace::Italic,
        wordcraft_fonts::embed::Face::BoldItalic => FontFace::BoldItalic,
    }
}
