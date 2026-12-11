//! Built-in sample documents and templates (original text, generated in code).

use std::sync::Arc;
use wordcraft_doc::para::InlineObject;
use wordcraft_doc::props::{
    Align, Border, BorderStyle, Borders, CharProps, LineSpacing, NumRef, ParaProps, Rgb, TabAlign, TabLeader, TabStop, TextColor,
};
use wordcraft_doc::{Block, Document, ListKind, Paragraph, PartKind, Style, StyleKind, Table, para_block};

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

/// Times New Roman at 14 pt — the typeface GOST R 7.0.97 recommends for reports.
fn gost_body() -> CharProps {
    CharProps { font: Some("Times New Roman".into()), size: Some(14.0), ..Default::default() }
}

/// A GOST body paragraph: one-and-a-half spacing at the given alignment.
fn gost_para(text: &str, align: Align) -> Paragraph {
    let mut p = Paragraph::with_text(text, gost_body());
    p.props.align = Some(align);
    p.props.line_spacing = Some(LineSpacing::Multiple(1.5));
    p.props.space_after = Some(0.0);
    p
}

/// A justified GOST body paragraph with the standard 1.25 cm first-line indent.
fn gost_indented(text: &str) -> Paragraph {
    let mut p = gost_para(text, Align::Justify);
    p.props.indent_first = Some(1.25 * 72.0 / 25.4);
    p
}

/// Adds the styles the GOST report template owns: the structural headings and the
/// numbered section headings. The built-in heading styles would draw them in the
/// theme's blue-green and put the structural headings in the table of contents.
fn add_gost_styles(d: &mut Document) {
    const MM: f32 = 72.0 / 25.4;
    let body = gost_body();
    let chr = CharProps { color: Some(TextColor::Auto), bold: Some(true), ..body };
    let structural_para = ParaProps {
        align: Some(Align::Center),
        line_spacing: Some(LineSpacing::Multiple(1.5)),
        space_before: Some(0.0),
        space_after: Some(0.0),
        page_break_before: Some(true),
        ..Default::default()
    };
    std::sync::Arc::make_mut(&mut d.styles).styles.push(Style {
        id: "GostHeading".into(),
        name: "GOST heading".into(),
        based_on: Some("Normal".into()),
        next: Some("Normal".into()),
        para: structural_para,
        chr: chr.clone(),
        priority: Some(9),
        ..Default::default()
    });
    for (id, name, based_on, outline_level) in
        [("GostSectionHeading1", "GOST section heading 1", "Heading1", 0), ("GostSectionHeading2", "GOST section heading 2", "Heading2", 1)]
    {
        std::sync::Arc::make_mut(&mut d.styles).styles.push(Style {
            id: id.into(),
            name: name.into(),
            kind: StyleKind::Paragraph,
            based_on: Some(based_on.into()),
            next: Some("Normal".into()),
            para: ParaProps {
                outline_level: Some(outline_level),
                line_spacing: Some(LineSpacing::Multiple(1.5)),
                space_before: Some(0.0),
                space_after: Some(0.0),
                indent_first: Some(1.25 * MM),
                ..Default::default()
            },
            chr: chr.clone(),
            priority: Some(10),
            ..Default::default()
        });
    }
}

/// A structural-element heading (РЕФЕРАТ, СОДЕРЖАНИЕ, ВВЕДЕНИЕ, …): centred, bold, in
/// capital letters, one-and-a-half spacing, from a new page as GOST 7.32 requires.
/// The paragraph style is the document's own black, non-TOC GOST heading.
fn gost_heading(text: &str) -> Paragraph {
    let mut p = Paragraph::with_text(text, CharProps { bold: Some(true), size: Some(14.0), color: Some(TextColor::Auto), ..gost_body() });
    p.props.style = Some("GostHeading".into());
    p.props.align = Some(Align::Center);
    p.props.line_spacing = Some(LineSpacing::Multiple(1.5));
    p.props.page_break_before = Some(true);
    p
}

/// A numbered section or subsection heading (GOST 7.32-2017 §6.2.3): from the paragraph
/// indent, after the number, in bold with an initial capital — not centred (that is for
/// structural elements), no trailing dot. Sections start on a new page (§6.2.1),
/// subsections flow on. The paragraph style keeps the outline level, so the table of
/// contents still finds these headings.
fn gost_section(text: &str, level: &str, new_page: bool) -> Paragraph {
    let style = match level {
        "Heading2" => "GostSectionHeading2",
        _ => "GostSectionHeading1",
    };
    let mut p = Paragraph::with_text(text, CharProps { bold: Some(true), size: Some(14.0), color: Some(TextColor::Auto), ..gost_body() });
    p.props.style = Some(style.into());
    p.props.line_spacing = Some(LineSpacing::Multiple(1.5));
    p.props.indent_first = Some(1.25 * 72.0 / 25.4);
    p.props.page_break_before = Some(new_page);
    p
}

/// A numbered research report per GOST 7.32-2017: A4 with 30/15/20/20 mm margins, a title
/// page, then the abstract (РЕФЕРАТ), contents, introduction, numbered sections,
/// conclusion and sources, with centred page numbers in the footer.
pub fn gost_report() -> Document {
    const MM: f32 = 72.0 / 25.4;
    let mut d = Document::new();
    add_gost_styles(&mut d);
    d.core.title = "Отчёт о научно-исследовательской работе".into();
    let mut b: Vec<Block> = vec![Block::Para(gost_para("НАИМЕНОВАНИЕ ОРГАНИЗАЦИИ", Align::Center)), Block::Para(gost_para("", Align::Left))];
    // Title page: the report type in the middle, the city and year at the bottom.
    b.push(Block::Para(gost_para("ОТЧЁТ", Align::Center)));
    b.push(Block::Para(gost_para("О НАУЧНО-ИССЛЕДОВАТЕЛЬСКОЙ РАБОТЕ", Align::Center)));
    b.push(Block::Para(gost_para("на тему: «Наименование темы»", Align::Center)));
    for _ in 0..3 {
        b.push(Block::Para(gost_para("", Align::Left)));
    }
    b.push(Block::Para(gost_para("Научный руководитель ________________ И. О. Фамилия", Align::Right)));
    b.push(Block::Para(gost_para("Исполнитель ________________ И. О. Фамилия", Align::Right)));
    for _ in 0..3 {
        b.push(Block::Para(gost_para("", Align::Left)));
    }
    b.push(Block::Para(gost_para("Город", Align::Center)));
    b.push(Block::Para(gost_para(&crate::cmd::insert::format_date("yyyy"), Align::Center)));
    // РЕФЕРАТ: what the report holds, the keywords, then the abstract itself.
    b.push(Block::Para(gost_heading("РЕФЕРАТ")));
    b.push(Block::Para(gost_indented("Отчёт содержит N с., N рис., N табл., N источников, N прил.")));
    b.push(Block::Para(gost_indented("Перечислите от пяти до пятнадцати ключевых слов или словосочетаний из текста отчёта прописными буквами.")));
    b.push(Block::Para(gost_indented("Объект исследования — опишите, что изучается.")));
    b.push(Block::Para(gost_indented("Цель работы — сформулируйте, что должно быть достигнуто.")));
    b.push(Block::Para(gost_indented("Методы работы — перечислите применённые методы и средства.")));
    b.push(Block::Para(gost_indented("Результаты — кратко изложите полученные результаты и область их применения.")));
    // СОДЕРЖАНИЕ.
    b.push(Block::Para(gost_heading("СОДЕРЖАНИЕ")));
    b.push(Block::Para(gost_indented("Перечислите разделы, подразделы и приложения отчёта с номерами страниц.")));
    // ВВЕДЕНИЕ.
    b.push(Block::Para(gost_heading("ВВЕДЕНИЕ")));
    b.push(Block::Para(gost_indented("Обоснуйте актуальность темы и современное состояние вопроса.")));
    b.push(Block::Para(gost_indented("Сформулируйте цель и задачи работы, объект и методы исследования.")));
    // Numbered sections with a subsection: headings from the paragraph indent, with an
    // initial capital (§6.2.3), unlike the centred structural elements.
    b.push(Block::Para(gost_section("1 Методы исследования", "Heading1", true)));
    b.push(Block::Para(gost_indented("Опишите применённые методы, оборудование и материалы.")));
    b.push(Block::Para(gost_section("1.1 Методика измерений", "Heading2", false)));
    b.push(Block::Para(gost_indented("Изложите методику измерений и условия их проведения.")));
    b.push(Block::Para(gost_section("2 Результаты и их обсуждение", "Heading1", true)));
    b.push(Block::Para(gost_indented("Изложите полученные результаты и сопоставьте их с известными.")));
    // ЗАКЛЮЧЕНИЕ and the sources.
    b.push(Block::Para(gost_heading("ЗАКЛЮЧЕНИЕ")));
    b.push(Block::Para(gost_indented("Подведите итоги: краткие выводы, оценка полноты решения задач, рекомендации.")));
    b.push(Block::Para(gost_heading("СПИСОК ИСПОЛЬЗОВАННЫХ ИСТОЧНИКОВ")));
    b.push(Block::Para(gost_indented("1. Автор, И. О. Название работы. — Город : Издательство, год. — N с.")));
    b.push(Block::Para(gost_indented("2. Автор, И. О. Название статьи // Название журнала. — Год. — № N. — С. N–N.")));
    d.body = b.into_iter().map(std::sync::Arc::new).collect();
    // A4 with GOST margins: 30 mm on the left for binding, 15 mm on the right, 20 mm top and bottom.
    let s = &mut d.last_section;
    // The title page counts in the page numbering but carries no number (§6.3.1).
    s.title_page = true;
    s.page_w = 210.0 * MM;
    s.page_h = 297.0 * MM;
    s.margin_top = 20.0 * MM;
    s.margin_bottom = 20.0 * MM;
    s.margin_left = 30.0 * MM;
    s.margin_right = 15.0 * MM;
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
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_are_valid() {
        assert_eq!(sample_document().word_count(), 361);
        for d in [sample_document(), letter(), resume(), report(), gost_report()] {
            assert!(d.word_count() > 5);
            let l = wordcraft_layout::layout(&d, &mut wordcraft_layout::LayoutCache::new(), &Default::default());
            assert!(!l.pages.is_empty());
        }
    }

    #[test]
    fn gost_report_is_laid_out_per_gost_732() {
        const MM: f32 = 72.0 / 25.4;
        let d = gost_report();
        // A4 with the margins the standard names: left 30, right 15, top and bottom 20 mm (§6.1.1).
        let s = &d.last_section;
        assert!((s.page_w - 210.0 * MM).abs() < 0.1, "A4 width");
        assert!((s.page_h - 297.0 * MM).abs() < 0.1, "A4 height");
        assert!((s.margin_left - 30.0 * MM).abs() < 0.1);
        assert!((s.margin_right - 15.0 * MM).abs() < 0.1);
        assert!((s.margin_top - 20.0 * MM).abs() < 0.1);
        assert!((s.margin_bottom - 20.0 * MM).abs() < 0.1);
        // The title page counts in the numbering but carries no page number (§6.3.1).
        assert!(s.title_page);
        // The structural elements §6.2.1 names, each from a new page: the structural-element
        // headings are centred with a page break (§6.2.2), and СОДЕРЖАНИЕ lists the sections.
        let headings: Vec<&str> = d
            .body
            .iter()
            .filter_map(|b| {
                let p = b.as_para()?;
                (p.props.page_break_before == Some(true) && p.props.style == Some("GostHeading".into())).then_some(p.text.as_str())
            })
            .collect();
        for name in ["РЕФЕРАТ", "СОДЕРЖАНИЕ", "ВВЕДЕНИЕ", "ЗАКЛЮЧЕНИЕ", "СПИСОК ИСПОЛЬЗОВАННЫХ ИСТОЧНИКОВ"]
        {
            assert!(headings.contains(&name), "{name} is missing: {headings:?}");
        }
        // The GOST template's own heading styles are black and the structural headings
        // stay out of the table of contents.
        assert_eq!(d.styles.get("GostHeading").and_then(|s| s.chr.color), Some(TextColor::Auto));
        assert_eq!(d.styles.get("GostHeading").and_then(|s| s.para.outline_level), None);
        assert_eq!(d.styles.get("GostSectionHeading1").and_then(|s| s.chr.color), Some(TextColor::Auto));
        assert_eq!(d.styles.get("GostSectionHeading2").and_then(|s| s.chr.color), Some(TextColor::Auto));
        // Numbered section and subsection headings carry their numbers (§6.2.2–6.2.3).
        let sections: Vec<String> = d
            .body
            .iter()
            .filter_map(|b| {
                let p = b.as_para()?;
                let style = p.props.style.as_deref()?;
                matches!(style, "GostSectionHeading1" | "GostSectionHeading2").then_some(p.text.clone())
            })
            .collect();
        assert!(sections.iter().any(|t| t.starts_with("1 ")), "{sections:?}");
        assert!(sections.iter().any(|t| t.starts_with("1.1 ")), "{sections:?}");
    }
}
