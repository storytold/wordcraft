//! Built-in sample documents and templates (original text, generated in code).

use std::sync::Arc;
use wordcraft_doc::para::InlineObject;
use wordcraft_doc::props::{Align, Border, BorderStyle, Borders, CharProps, NumRef, Rgb, TabAlign, TabLeader, TabStop, TextColor};
use wordcraft_doc::{Block, Document, ListKind, Paragraph, PartKind, Table, para_block};

fn para(text: &str) -> Paragraph {
    Paragraph::with_text(text, CharProps::default())
}

fn styled(text: &str, style: &str) -> Paragraph {
    para(text).styled(style)
}

/// Append text with formatting to a paragraph.
fn add(p: &mut Paragraph, text: &str, props: CharProps) {
    let at = p.len();
    let _ = p.insert_text(at, text, &props);
}

fn bold() -> CharProps {
    CharProps { bold: Some(true), ..Default::default() }
}
fn italic() -> CharProps {
    CharProps { italic: Some(true), ..Default::default() }
}

/// The showcase document: a short studio handbook with headings, lists, a table, a quote,
/// a footer with page numbers.
pub fn sample_document() -> Document {
    let mut d = Document::new();
    d.core.title = "The Open Studio Handbook".into();
    d.core.creator = "WordCraft".into();
    let mut b: Vec<Block> = Vec::new();
    b.push(Block::Para(styled("The Open Studio Handbook", "Title")));
    b.push(Block::Para(styled("How a small community of makers shares space, tools and time", "Subtitle")));
    let mut intro = para("Every Thursday evening the old print shop on Alder Street fills with people who make things. ");
    add(&mut intro, "Painters", bold());
    add(&mut intro, " set up by the north windows, ", CharProps::default());
    add(&mut intro, "letterpress", italic());
    add(
        &mut intro,
        " regulars claim the back room, and somebody always brings bread. This handbook collects what we have learned about running a shared studio: the routines that keep it pleasant, the tools we pool, and the small agreements that let thirty strangers become a crew.",
        CharProps::default(),
    );
    b.push(Block::Para(intro));
    b.push(Block::Para(styled("Why share a studio?", "Heading1")));
    b.push(Block::Para(para("Rent is the obvious reason, but it is not the best one. A shared room puts your work next to work you would never have seen otherwise. A ceramicist explains glaze chemistry to a comic artist; a photographer borrows a weaver's loom for a still life. The cross-talk is the point.")));
    let mut quote = styled("A studio is a place where unfinished things are welcome.", "Quote");
    quote.props.space_before = Some(12.0);
    b.push(Block::Para(quote));
    b.push(Block::Para(styled("What we agree on", "Heading2")));
    let mut num = (*d.numbering).clone();
    let bullets = num.add_list(ListKind::Bullet);
    let steps = num.add_list(ListKind::Numbered);
    d.numbering = Arc::new(num);
    for (lead, rest) in [
        ("Clean as you go. ", "Leave a table the way you would like to find it."),
        ("Label what is yours. ", "Unlabelled supplies on the commons shelf are fair game."),
        ("Ask before you borrow. ", "Even from the shelf, a quick note helps everyone keep track."),
        ("Quiet hours ", "run from 9 to 11 on weekday mornings."),
    ] {
        let mut p = Paragraph::new().styled("ListParagraph");
        add(&mut p, lead, bold());
        add(&mut p, rest, CharProps::default());
        p.props.numbering = Some(NumRef { num: bullets, level: 0 });
        b.push(Block::Para(p));
    }
    b.push(Block::Para(styled("Shared equipment", "Heading2")));
    b.push(Block::Para(para("The table below lists what the membership owns together and who keeps each item in working order.")));
    let rows = [
        ["Equipment", "Location", "Steward", "Booking"],
        ["Etching press", "Back room", "Mara O.", "Sign-up sheet"],
        ["Kiln (cone 10)", "Yard shed", "Theo P.", "48 h notice"],
        ["Large-format printer", "Office", "Ines R.", "Calendar"],
        ["Light table", "North windows", "Anyone", "First come"],
    ];
    let mut t = Table::new(rows.len(), 4, 468.0);
    t.props.style = Some("GridTable4AccentBlue".into());
    for (r, row) in rows.iter().enumerate() {
        for (c, txt) in row.iter().enumerate() {
            if let Some(cell) = t.rows.get_mut(r).and_then(|x| x.cells.get_mut(c)) {
                cell.blocks = vec![para_block(para(txt))];
            }
        }
    }
    if let Some(r) = t.rows.first_mut() {
        r.props.header = true;
    }
    b.push(Block::Table(t));
    b.push(Block::Para(styled("Opening the studio", "Heading2")));
    for s in [
        "Switch on the main breaker by the door.",
        "Open both skylights unless it is raining.",
        "Start the kettle. This step is not optional.",
        "Check the booking sheet for the kiln and press.",
    ] {
        let mut p = para(s).styled("ListParagraph");
        p.props.numbering = Some(NumRef { num: steps, level: 0 });
        b.push(Block::Para(p));
    }
    b.push(Block::Para(styled("Membership", "Heading1")));
    let mut m = para("Membership is ");
    add(&mut m, "pay what you can", CharProps { bold: Some(true), color: Some(TextColor::Rgb(Rgb(0x15, 0x60, 0x82))), ..Default::default() });
    add(
        &mut m,
        ", reviewed every season. New members shadow a regular for their first two visits, and everyone takes one cleaning shift a month. If you have never made anything before, you are exactly who we hoped would show up.",
        CharProps::default(),
    );
    b.push(Block::Para(m));
    let mut h = para("Questions go to the front desk, or to the notice board by the sink. ");
    add(
        &mut h,
        "Visit the community board",
        CharProps { style: Some("Hyperlink".into()), link: Some("https://getartcraft.com/".into()), ..Default::default() },
    );
    add(&mut h, " for events.", CharProps::default());
    b.push(Block::Para(h));
    d.body = b.into_iter().map(std::sync::Arc::new).collect();
    // Footer: centred page number.
    let mut f = Paragraph::new().styled("Footer");
    f.props.align = Some(Align::Center);
    let _ = f.insert_object(
        0,
        InlineObject::Field { instr: "PAGE".into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() },
        &CharProps::default(),
    );
    let fid = d.add_part(PartKind::Footer, vec![para_block(f)]);
    d.last_section.footers.default = Some(fid);
    let mut hd = styled("The Open Studio Handbook\t\tSpring edition", "Header");
    hd.props.borders = Some(Borders {
        bottom: Some(Border { style: BorderStyle::Single, width: 0.5, color: Some(Rgb(0xBF, 0xBF, 0xBF)), space: 4.0 }),
        ..Default::default()
    });
    let hid = d.add_part(PartKind::Header, vec![para_block(hd)]);
    d.last_section.headers.default = Some(hid);
    d
}

/// A block-style letter.
pub fn letter() -> Document {
    let mut d = Document::new();
    let lines: Vec<Paragraph> = vec![
        styled("Your Name", "Title"),
        para("123 Your Street · City, ST 00000 · you@example.com"),
        para(""),
        para(&crate::cmd::insert::format_date("MMMM d, yyyy")),
        para(""),
        para("Recipient Name"),
        para("Title, Company"),
        para("Street Address"),
        para(""),
        para("Dear Recipient,"),
        para(
            "Start with a sentence that says why you are writing. Keep paragraphs short and specific, and close with what you would like to happen next.",
        ),
        para("Thank you for your time."),
        para("Sincerely,"),
        para(""),
        para("Your Name"),
    ];
    d.body = lines.into_iter().map(para_block).collect();
    d
}

/// A one-page résumé.
pub fn resume() -> Document {
    let mut d = Document::new();
    let mut b: Vec<Block> =
        vec![Block::Para(styled("Alex Rivera", "Title")), Block::Para(para("Illustrator · alex@example.com · portfolio.example.com"))];
    for (head, items) in [
        ("Experience", vec![("Lead Illustrator, Harbor Books", "2021 – present"), ("Freelance Illustrator", "2016 – 2021")]),
        ("Education", vec![("BFA Illustration, Coastal College of Art", "2016")]),
        ("Skills", vec![("Ink, gouache, digital painting, book layout, lettering", "")]),
    ] {
        b.push(Block::Para(styled(head, "Heading1")));
        for (what, when) in items {
            let mut p = para(what);
            p.props.tabs = Some(vec![TabStop { pos: 468.0, align: TabAlign::Right, leader: TabLeader::None }]);
            if !when.is_empty() {
                add(&mut p, &format!("\t{when}"), italic());
            }
            b.push(Block::Para(p));
        }
    }
    d.body = b.into_iter().map(std::sync::Arc::new).collect();
    d
}

/// A report with a cover heading and sections.
pub fn report() -> Document {
    let mut d = Document::new();
    let b: Vec<Block> = vec![
        Block::Para(styled("Report Title", "Title")),
        Block::Para(styled("Subtitle or date", "Subtitle")),
        Block::Para(styled("Summary", "Heading1")),
        Block::Para(para("Summarise the findings in two or three sentences.")),
        Block::Para(styled("Background", "Heading1")),
        Block::Para(para("Describe the context and the question the report answers.")),
        Block::Para(styled("Findings", "Heading1")),
        Block::Para(styled("First finding", "Heading2")),
        Block::Para(para("Explain the evidence.")),
        Block::Para(styled("Recommendations", "Heading1")),
        Block::Para(para("List what should happen next.")),
    ];
    d.body = b.into_iter().map(std::sync::Arc::new).collect();
    d
}

/// A timetable with room for notes in the last column. A longer plan
/// repeats the column headings when the table runs onto another page.
fn schedule(width: f32, rows: &[[&str; 3]]) -> Block {
    let mut table = Table::new(rows.len(), 3, width);
    table.props.style = Some("GridTable4AccentBlue".into());
    table.grid = vec![width * 0.18, width * 0.30, width * 0.52];
    for (i, (row, values)) in table.rows.iter_mut().zip(rows).enumerate() {
        row.props.header = i == 0;
        for ((cell, text), &w) in row.cells.iter_mut().zip(values).zip(&table.grid) {
            cell.props.width = Some(w);
            cell.blocks = vec![para_block(para(text))];
        }
    }
    Block::Table(table)
}

/// An original geography lesson with a timed activity and a check for understanding.
pub fn lesson_plan() -> Document {
    let mut d = Document::new();
    let blocks = [
        Block::Para(styled("Reading a map", "Title")),
        Block::Para(styled("Geography · 45 minutes · [Class and date]", "Subtitle")),
        Block::Para(styled("Learning goal", "Heading1")),
        Block::Para(para("Use a map key and compass directions to describe a route that a partner can follow.")),
        Block::Para(styled("Materials", "Heading1")),
        Block::Para(para("Give each pair two copies of a neighborhood map, a pencil and a ruler.")),
        Block::Para(styled("Lesson sequence", "Heading1")),
        schedule(
            d.last_section.text_width(),
            &[
                ["Time", "Activity", "What students do"],
                ["5 min", "Find north", "Locate the compass rose and identify two symbols in the key."],
                ["10 min", "Plan a route", "Draw a route from the library to the park. Keep the second map blank."],
                ["20 min", "Test in pairs", "Give directions aloud. A partner traces the route on the second map."],
                ["10 min", "Compare maps", "Mark where the routes diverged and rewrite one instruction."],
            ],
        ),
        Block::Para(styled("Exit question", "Heading1")),
        Block::Para(para("Which landmark made your route easier to follow, and why?")),
        Block::Para(styled("Notes for next time", "Heading1")),
        Block::Para(para("[Record a direction or symbol to revisit.]")),
    ];
    d.body = blocks.into_iter().map(Arc::new).collect();
    d
}

/// An original day-trip outline with travel times, directions and a backup plan.
pub fn itinerary() -> Document {
    let mut d = Document::new();
    let blocks = [
        Block::Para(styled("A day by the river", "Title")),
        Block::Para(styled("[Destination] · [Travel date] · [Group name]", "Subtitle")),
        Block::Para(styled("Before departure", "Heading1")),
        Block::Para(para("Confirm the train times, download the route map and share the meeting point with the group.")),
        Block::Para(styled("Day trip schedule", "Heading1")),
        schedule(
            d.last_section.text_width(),
            &[
                ["Time", "Stop", "Directions and reminders"],
                ["08:30", "Central station", "Meet by the ticket desk. Check the platform before boarding."],
                ["10:00", "Riverside trail", "Take the east exit and follow the signs to the footbridge."],
                ["12:30", "Market square", "Lunch break. Meet again at the clock tower at 13:30."],
                ["14:00", "River museum", "Use the group entrance facing the water. Bring the booking code."],
                ["16:45", "Return train", "Leave the museum by 16:15 and walk back along the river."],
            ],
        ),
        Block::Para(styled("Reservations", "Heading1")),
        Block::Para(para("Rail tickets [Reference]    ·    Museum [Booking code]")),
        Block::Para(styled("Backup plan", "Heading1")),
        Block::Para(para("[Add an indoor route for wet weather and the next train home.]")),
    ];
    d.body = blocks.into_iter().map(Arc::new).collect();
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planning_templates_keep_their_editable_schedules_after_saving() {
        for template in ["lesson-plan", "itinerary"] {
            let mut session = crate::Session::new(Document::new());
            session.run("file.new", &serde_json::json!({"template":template})).unwrap();
            let bytes = crate::io::save_bytes("plan.docx", &session.doc).unwrap();
            let reopened = crate::io::open_bytes("plan.docx", &bytes).unwrap();
            let table = reopened
                .body
                .iter()
                .find_map(|block| match &**block {
                    Block::Table(t) => Some(t),
                    _ => None,
                })
                .expect("an editable schedule");
            assert!(table.rows.len() > 1 && table.rows[0].props.header);
            assert!(reopened.body.iter().any(|b| b.as_para().is_some_and(|p| p.props.style.as_deref() == Some("Heading1"))));
        }
    }

    #[test]
    fn samples_are_valid() {
        assert_eq!(sample_document().word_count(), 361);
        for d in [sample_document(), letter(), resume(), report()] {
            assert!(d.word_count() > 5);
            let l = wordcraft_layout::layout(&d, &mut wordcraft_layout::LayoutCache::new(), &Default::default());
            assert!(!l.pages.is_empty());
        }
    }
}
