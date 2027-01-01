//! Generate the original CC0-1.0 profile picker fixtures at test runtime.

type Table = ([u8; 4], Vec<u8>);

pub(super) fn user_fonts() -> [(&'static str, &'static str, Vec<u8>); 2] {
    let ttf = "WC9554 Local TrueType";
    let otf = "WC9554 Local OpenType";
    [(ttf, "WC9554LocalTrueType-Regular.ttf", font(ttf, false)), (otf, "WC9554LocalOpenType-Regular.otf", font(otf, true))]
}

const GLYPH_COUNT: u16 = 4;
const ADVANCE: u16 = 600;
const POINTS: [(i16, i16); 8] = [(70, 0), (120, 610), (340, 565), (525, 0), (395, 0), (330, 280), (205, 300), (180, 0)];

fn outline(glyph: u16) -> [(i16, i16); 8] {
    let mut points = POINTS;
    if glyph == 3 {
        points[2].0 += 45;
    }
    points
}

fn words(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|value| value.to_be_bytes()).collect()
}

fn names(family: &str, postscript: &str) -> Vec<u8> {
    let full = format!("{family} Regular");
    let entries = [(1, family), (2, "Regular"), (4, full.as_str()), (6, postscript)];
    let mut table = words(&[0, entries.len() as u16, 6 + 12 * entries.len() as u16]);
    let mut strings = Vec::new();
    for (id, text) in entries {
        let encoded: Vec<_> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        table.extend(words(&[3, 1, 0x0409, id, encoded.len() as u16, strings.len() as u16]));
        strings.extend(encoded);
    }
    table.extend(strings);
    table
}

fn truetype_tables() -> [Table; 3] {
    let mut glyf = Vec::new();
    let mut loca = Vec::new();
    for glyph in 0..GLYPH_COUNT {
        loca.extend((glyf.len() as u32).to_be_bytes());
        if glyph == 1 {
            continue; // Space has no outline.
        }
        let points = outline(glyph);
        // One contour, its bounds, end point, and an empty instruction stream.
        glyf.extend(words(&[1, 70, 0, 525, 610, points.len() as u16 - 1, 0]));
        glyf.extend([1; POINTS.len()]); // Every point is on-curve, with 16-bit deltas.
        for coordinates in [points.map(|(x, _)| x), points.map(|(_, y)| y)] {
            let mut previous = 0;
            for current in coordinates {
                glyf.extend((current - previous).to_be_bytes());
                previous = current;
            }
        }
    }
    loca.extend((glyf.len() as u32).to_be_bytes());
    let maxp = words(&[1, 0, GLYPH_COUNT, POINTS.len() as u16, 1, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0]);
    [(*b"glyf", glyf), (*b"loca", loca), (*b"maxp", maxp)]
}

fn cff_index(items: &[&[u8]]) -> Vec<u8> {
    let mut index = words(&[items.len() as u16]);
    index.push(2); // Two-byte offsets, relative to the data and starting at one.
    let mut offset = 1u16;
    for item in items {
        index.extend(offset.to_be_bytes());
        offset += item.len() as u16;
    }
    index.extend(offset.to_be_bytes());
    for item in items {
        index.extend_from_slice(item);
    }
    index
}

fn type2_glyph(glyph: u16) -> Vec<u8> {
    let mut bytes = vec![28]; // Type 2 short integer, followed by the advance width.
    bytes.extend(ADVANCE.to_be_bytes());
    if glyph != 1 {
        let points = outline(glyph);
        bytes.push(28);
        bytes.extend(points[0].0.to_be_bytes());
        bytes.push(22); // hmoveto
        for pair in points.windows(2) {
            for delta in [pair[1].0 - pair[0].0, pair[1].1 - pair[0].1] {
                bytes.push(28);
                bytes.extend(delta.to_be_bytes());
            }
        }
        bytes.push(5); // rlineto
    }
    bytes.push(14); // endchar
    bytes
}

fn cff_table(postscript: &str) -> Vec<u8> {
    fn top_dict(charset: u32, charstrings: u32, private: u32) -> Vec<u8> {
        let mut dict = Vec::new();
        for (operands, operator) in [(&[70, 0, 525, 610][..], 5), (&[charset], 15), (&[charstrings], 17), (&[0, private], 18)] {
            for value in operands {
                dict.push(29); // CFF DICT 32-bit integer, keeping the offset fields fixed-width.
                dict.extend(value.to_be_bytes());
            }
            dict.push(operator);
        }
        cff_index(&[&dict])
    }

    let mut bytes = vec![1, 0, 4, 1]; // CFF 1.0 header.
    bytes.extend(cff_index(&[postscript.as_bytes()]));
    let glyphs: Vec<_> = (0..GLYPH_COUNT).map(type2_glyph).collect();
    let charstrings = cff_index(&glyphs.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let charset = [0, 0, 1, 0, 34, 0, 35]; // Format 0, standard SIDs for space, A, B.
    let charset_start = (bytes.len() + top_dict(0, 0, 0).len() + 4) as u32;
    let charstrings_start = charset_start + charset.len() as u32;
    bytes.extend(top_dict(charset_start, charstrings_start, charstrings_start + charstrings.len() as u32));
    bytes.extend([0; 4]); // Empty String and Global Subr INDEXes.
    bytes.extend(charset);
    bytes.extend(charstrings);
    bytes
}

fn font(family: &str, cff: bool) -> Vec<u8> {
    let postscript = format!("{}-Regular", family.replace(' ', ""));
    let head = words(&[
        // Version 1.0, font revision 1.0, reserved checksum adjustment, and magic.
        1,
        0,
        1,
        0,
        0,
        0,
        0x5f0f,
        0x3cf5,
        // Flags, 1,000 units per em, and fixed creation and modification dates.
        3,
        1000,
        0,
        0,
        0xe73a,
        0x8082,
        0,
        0,
        0xe73a,
        0x8082,
        // Bounds, style, minimum PPEM, direction, loca offset format, glyph data format.
        70,
        0,
        525,
        610,
        0,
        3,
        2,
        u16::from(!cff),
        0,
    ]);
    let os2 = words(&[
        // Version, average width, weight, width class, embedding rights.
        3,
        ADVANCE,
        400,
        5,
        4,
        // Script metrics, family class, PANOSE, Unicode ranges, vendor.
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        1,
        0,
        0,
        0,
        0,
        0,
        0,
        0x3f3f,
        0x3f3f,
        // Selection flags, first/last characters, typographic and Windows metrics.
        0,
        32,
        66,
        800,
        (-200i16) as u16,
        0,
        800,
        200,
        // Code-page ranges, x-height, cap height, default, break and max context.
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        32,
        0,
    ]);
    let mut tables = vec![
        (*b"head", head),
        (*b"hhea", words(&[1, 0, 800, (-200i16) as u16, 0, ADVANCE, 0, 75, 525, 1, 0, 0, 0, 0, 0, 0, 0, 1])),
        (*b"hmtx", words(&[ADVANCE, 70, 0, 70, 70])),
        (*b"OS/2", os2),
        (*b"name", names(family, &postscript)),
        (*b"post", words(&[3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])),
        // One Windows Unicode BMP format-4 cmap mapping space, A and B to glyphs 1, 2 and 3.
        (*b"cmap", words(&[0, 1, 3, 1, 0, 12, 4, 40, 0, 6, 4, 1, 2, 32, 66, 0xffff, 0, 32, 65, 0xffff, 0xffe1, 0xffc1, 1, 0, 0, 0])),
    ];
    if cff {
        tables.push((*b"CFF ", cff_table(&postscript)));
        tables.push((*b"maxp", words(&[0, 0x5000, GLYPH_COUNT])));
    } else {
        tables.extend(truetype_tables());
    }
    sfnt(if cff { *b"OTTO" } else { [0, 1, 0, 0] }, tables)
}

fn checksum(data: &[u8]) -> u32 {
    data.as_chunks::<4>().0.iter().copied().map(u32::from_be_bytes).fold(0, u32::wrapping_add)
}

fn sfnt(kind: [u8; 4], mut tables: Vec<Table>) -> Vec<u8> {
    tables.sort_by_key(|(tag, _)| *tag);
    let count = tables.len() as u16;
    let selector = count.ilog2() as u16;
    let search_range = 16 << selector;
    let mut file = kind.to_vec();
    file.extend(words(&[count, search_range, selector, count * 16 - search_range]));
    let directory_end = file.len() + tables.len() * 16;
    let mut body = Vec::new();
    let mut adjustment = 0;
    for (tag, mut table) in tables {
        let offset = directory_end + body.len();
        if &tag == b"head" {
            adjustment = offset + 8;
        }
        let len = table.len();
        table.resize(len.next_multiple_of(4), 0);
        file.extend(tag);
        file.extend(checksum(&table).to_be_bytes());
        file.extend((offset as u32).to_be_bytes());
        file.extend((len as u32).to_be_bytes());
        body.extend(table);
    }
    file.extend(body);
    let value = 0xb1b0_afbau32.wrapping_sub(checksum(&file));
    file[adjustment..adjustment + 4].copy_from_slice(&value.to_be_bytes());
    file
}
