//! A small Markdown view for the assistant's replies: headings, bulleted and numbered lists, quotes,
//! rules, tables, bold, inline code, links (their text) and code blocks. Everything wraps to the pane's width
//! and can be selected and copied.

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Ui};

/// The fonts and colours a reply is drawn with.
pub struct Look {
    pub body: FontId,
    pub bold: FontId,
    pub mono: FontId,
    pub text: Color32,
    pub dim: Color32,
    pub link: Color32,
    pub code_bg: Color32,
}

/// Draws `text` as Markdown.
pub fn show(ui: &mut Ui, text: &str, look: &Look) {
    let mut para: Vec<&str> = Vec::new();
    let mut code: Option<Vec<&str>> = None;
    let mut table: Vec<&str> = Vec::new();
    let mut tables = 0;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if code.is_none() {
            if trimmed.starts_with('|') {
                paragraph(ui, &mut para, look);
                table.push(trimmed);
                continue;
            }
            if !table.is_empty() {
                grid(ui, &table, look, tables);
                tables += 1;
                table.clear();
            }
        }
        if let Some(block) = code.as_mut() {
            if trimmed.starts_with("```") {
                code_block(ui, &block.join("\n"), look);
                code = None;
            } else {
                block.push(line);
            }
            continue;
        }
        if trimmed.starts_with("```") {
            paragraph(ui, &mut para, look);
            code = Some(Vec::new());
        } else if trimmed.is_empty() {
            paragraph(ui, &mut para, look);
        } else if let Some((level, title)) = heading(trimmed) {
            paragraph(ui, &mut para, look);
            let size = look.body.size
                + match level {
                    1 => 4.0,
                    2 => 2.5,
                    _ => 1.0,
                };
            ui.add_space(4.0);
            wrapped(ui, inline(title, look, &FontId::new(size, look.bold.family.clone()), look.text));
            ui.add_space(2.0);
        } else if matches!(trimmed, "---" | "***" | "___") {
            paragraph(ui, &mut para, look);
            ui.separator();
        } else if let Some(quote) = trimmed.strip_prefix("> ").or_else(|| trimmed.strip_prefix('>')) {
            paragraph(ui, &mut para, look);
            // A rule down the quote's start side, drawn rather than typed so every font has it.
            let rect = ui
                .horizontal_top(|ui| {
                    ui.add_space(12.0);
                    wrapped(ui, inline(quote, look, &look.body, look.dim));
                })
                .response
                .rect;
            ui.painter().vline(rect.left() + 5.0, rect.y_range(), egui::Stroke::new(2.0, look.dim));
        } else if let Some((marker, item)) = list_item(trimmed) {
            paragraph(ui, &mut para, look);
            let depth = (line.len() - trimmed.len()) / 2;
            ui.horizontal_top(|ui| {
                ui.add_space(4.0 + depth as f32 * 14.0);
                ui.label(egui::RichText::new(marker).font(look.body.clone()).color(look.dim));
                wrapped(ui, inline(item, look, &look.body, look.text));
            });
        } else {
            para.push(line.trim_end());
        }
    }
    if let Some(block) = code {
        code_block(ui, &block.join("\n"), look);
    }
    if !table.is_empty() {
        grid(ui, &table, look, tables);
    }
    paragraph(ui, &mut para, look);
}

/// A table too wide for the pane, one row per card: the first cell in bold, then each other cell
/// under its column's name.
fn cards(ui: &mut Ui, rows: &[Vec<&str>], has_header: bool, look: &Look) {
    let (header, body) = if has_header { (rows.first().cloned().unwrap_or_default(), rows.get(1..).unwrap_or_default()) } else { (Vec::new(), rows) };
    let bold = FontId::new(look.body.size, look.bold.family.clone());
    for row in body {
        egui::Frame::NONE.fill(look.code_bg).corner_radius(6.0).inner_margin(egui::Margin::symmetric(8, 5)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for (c, cell) in row.iter().enumerate() {
                if c == 0 {
                    ui.add(egui::Label::new(inline(cell, look, &bold, look.text)).wrap().selectable(true));
                    continue;
                }
                let mut job = inline(header.get(c).copied().unwrap_or(""), look, &look.body, look.dim);
                if !job.text.is_empty() {
                    job.append(": ", 0.0, TextFormat { font_id: look.body.clone(), color: look.dim, ..Default::default() });
                }
                inline_into(&mut job, cell, look, &look.body, look.text);
                ui.add(egui::Label::new(job).wrap().selectable(true));
            }
        });
        ui.add_space(3.0);
    }
}

/// The cells of a table row: `| a | b |` → `["a", "b"]`; `None` for the `|---|:--:|` rule under the
/// header.
fn table_row(line: &str) -> Option<Vec<&str>> {
    let inner = line.trim().trim_start_matches('|');
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let cells: Vec<&str> = inner.split('|').map(str::trim).collect();
    let rule = cells.iter().all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':')));
    (!rule).then_some(cells)
}

/// A Markdown table: the header in bold, rows striped. Columns get their natural width when the
/// table fits; otherwise each keeps at least its longest word, so text wraps between words and a
/// number is never split; a table that can't fit even so is shown as one card per row.
fn grid(ui: &mut Ui, lines: &[&str], look: &Look, n: usize) {
    let has_header = lines.get(1).is_some_and(|l| table_row(l).is_none());
    let rows: Vec<Vec<&str>> = lines.iter().filter_map(|l| table_row(l)).collect();
    let columns = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let bold = FontId::new(look.body.size, look.bold.family.clone());
    let font_of = |r: usize| if r == 0 && has_header { &bold } else { &look.body };
    let measure = |ui: &Ui, text: &str, font: &FontId| -> f32 {
        egui::WidgetText::from(egui::RichText::new(text).font(font.clone()))
            .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body)
            .size()
            .x
    };
    // Natural and smallest (longest word) widths of each column, from the cells' plain text.
    let mut natural = vec![0.0_f32; columns];
    let mut least = vec![0.0_f32; columns];
    for (r, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            let plain = inline(cell, look, font_of(r), look.text).text;
            // A cell with **bold** text may set any word in bold: measure it that way.
            let word_font = if cell.contains("**") { &bold } else { font_of(r) };
            natural[c] = natural[c].max(measure(ui, &plain, word_font) + 1.0);
            for word in plain.split_whitespace() {
                // One pixel more, so rounding never wraps the word it was measured for.
                least[c] = least[c].max(measure(ui, word, word_font) + 1.0);
            }
        }
    }
    let gap = 12.0;
    let room = ui.available_width() - gap * (columns - 1) as f32;
    let total: f32 = natural.iter().sum();
    let floor: f32 = least.iter().sum();
    let widths: Vec<f32> = if total <= room || floor >= room {
        natural.clone()
    } else {
        // Give each column its longest word, then share what is left by how much more it wants.
        let want: f32 = natural.iter().zip(&least).map(|(a, b)| a - b).sum::<f32>().max(1.0);
        natural.iter().zip(&least).map(|(a, b)| b + (a - b) / want * (room - floor)).collect()
    };
    let draw = |ui: &mut Ui| {
        egui::Grid::new(("assistant-md-grid", n)).striped(true).spacing([gap, 4.0]).show(ui, |ui| {
            for (r, row) in rows.iter().enumerate() {
                for (c, cell) in row.iter().enumerate() {
                    let w = widths.get(c).copied().unwrap_or(40.0).ceil() + 1.0;
                    ui.allocate_ui_with_layout(egui::vec2(w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.set_width(w);
                        ui.add(egui::Label::new(inline(cell, look, font_of(r), look.text)).wrap().selectable(true));
                    });
                }
                ui.end_row();
            }
        });
    };
    if floor >= room && total > room {
        cards(ui, &rows, has_header, look);
    } else {
        draw(ui);
    }
    ui.add_space(4.0);
}

/// The lines gathered so far, as one paragraph that keeps its line breaks.
fn paragraph(ui: &mut Ui, para: &mut Vec<&str>, look: &Look) {
    if para.is_empty() {
        return;
    }
    wrapped(ui, inline(&para.join("\n"), look, &look.body, look.text));
    ui.add_space(4.0);
    para.clear();
}

fn wrapped(ui: &mut Ui, job: LayoutJob) {
    ui.add(egui::Label::new(job).wrap().selectable(true));
}

fn code_block(ui: &mut Ui, code: &str, look: &Look) {
    egui::Frame::NONE.fill(look.code_bg).corner_radius(6.0).inner_margin(egui::Margin::symmetric(8, 6)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(egui::RichText::new(code).font(look.mono.clone()).color(look.text)).wrap().selectable(true));
    });
    ui.add_space(4.0);
}

/// `# Title` … `###### Title`: the level and the title.
fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.chars().take_while(|c| *c == '#').count();
    let rest = line.get(level..)?;
    ((1..=6).contains(&level) && rest.starts_with(' ')).then(|| (level, rest.trim()))
}

/// `- item`, `* item`, `+ item` or `12. item`: the marker to show and the item's text.
fn list_item(line: &str) -> Option<(String, &str)> {
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(bullet) {
            return Some(("•".into(), rest));
        }
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let rest = line.get(digits..)?;
    let item = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))?;
    Some((format!("{}.", &line[..digits]), item))
}

/// One line or paragraph of text with `**bold**`, `` `code` `` and `[links](…)` styled.
fn inline(src: &str, look: &Look, font: &FontId, color: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    inline_into(&mut job, src, look, font, color);
    job
}

/// [`inline`], appended to `job`.
fn inline_into(job: &mut LayoutJob, src: &str, look: &Look, font: &FontId, color: Color32) {
    let plain = TextFormat { font_id: font.clone(), color, ..Default::default() };
    let bold = TextFormat { font_id: FontId::new(font.size, look.bold.family.clone()), color, ..Default::default() };
    let code = TextFormat { font_id: FontId::new(font.size * 0.92, look.mono.family.clone()), color, background: look.code_bg, ..Default::default() };
    let link = TextFormat { font_id: font.clone(), color: look.link, ..Default::default() };
    let mut rest = src;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("**")
            && let Some(end) = r.find("**")
            && end > 0
        {
            job.append(&r[..end], 0.0, bold.clone());
            rest = &r[end + 2..];
            continue;
        }
        if let Some(r) = rest.strip_prefix('`')
            && let Some(end) = r.find('`')
        {
            job.append(&r[..end], 0.0, code.clone());
            rest = &r[end + 1..];
            continue;
        }
        if let Some(r) = rest.strip_prefix('[')
            && let Some(close) = r.find("](")
            && let Some(end) = r[close + 2..].find(')')
        {
            job.append(&r[..close], 0.0, link.clone());
            rest = &r[close + 2 + end + 1..];
            continue;
        }
        let next = rest.char_indices().skip(1).find(|(_, c)| matches!(c, '*' | '`' | '[')).map_or(rest.len(), |(i, _)| i);
        job.append(&rest[..next], 0.0, plain.clone());
        rest = &rest[next..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look() -> Look {
        Look {
            body: FontId::proportional(14.0),
            bold: FontId::proportional(14.0),
            mono: FontId::monospace(13.0),
            text: Color32::BLACK,
            dim: Color32::GRAY,
            link: Color32::BLUE,
            code_bg: Color32::LIGHT_GRAY,
        }
    }

    #[test]
    fn markup_is_taken_out_of_the_text() {
        let job = inline("Set **A1** to `=SUM(B:B)`, see [the docs](https://example.com).", &look(), &FontId::proportional(14.0), Color32::BLACK);
        assert_eq!(job.text, "Set A1 to =SUM(B:B), see the docs.");
        let odd = inline("2 * 3 and a lone ` tick", &look(), &FontId::proportional(14.0), Color32::BLACK);
        assert_eq!(odd.text, "2 * 3 and a lone ` tick");
    }

    #[test]
    fn table_rows_are_split_and_the_rule_is_skipped() {
        assert_eq!(table_row("| North | 217.420 | **NO** |"), Some(vec!["North", "217.420", "**NO**"]));
        assert_eq!(table_row("|---|:---:|--|"), None);
        assert_eq!(table_row("a | b"), Some(vec!["a", "b"]));
    }

    #[test]
    fn headings_and_list_items_are_recognised() {
        assert_eq!(heading("## Totals"), Some((2, "Totals")));
        assert_eq!(heading("#hashtag"), None);
        assert_eq!(list_item("- one"), Some(("•".to_string(), "one")));
        assert_eq!(list_item("3. three"), Some(("3.".to_string(), "three")));
        assert_eq!(list_item("2026 was"), None);
    }
}
