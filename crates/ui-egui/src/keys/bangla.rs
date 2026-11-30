//! Bangla typing engine handlers for the canvas (Phonetic, Jatiya, and Bijoy ANSI).

use serde_json::json;
use wordcraft_engine::cmd::bangla::{
    BanglaMode, bijoy_ansi_key, bijoy_linker_vowel, find_bijoy_conjunct, is_bn_consonant, is_word_boundary, jatiya_key, jatiya_linker_vowel,
    phonetic_candidates, phonetic_transliterate,
};

use crate::WordApp;

/// Clears all Bangla composition state (Phonetic, Jatiya, and ANSI).
pub(super) fn clear_state(app: &mut WordApp) {
    clear_phonetic(app);
    app.ui.jatiya_pre_kar = None;
    app.ui.jatiya_linker = false;
    app.ui.jatiya_reph = false;
    app.ui.ansi_linker = false;
    app.ui.ansi_prev_bn = None;
    app.ui.ansi_prev_ansi_len = 0;
    app.ui.ansi_reph = false;
}

/// Clears only the Phonetic composition buffer and candidate list.
pub(super) fn clear_phonetic(app: &mut WordApp) {
    app.ui.phonetic_buffer.clear();
    app.ui.phonetic_rendered_len = 0;
    app.ui.phonetic_candidates.clear();
    app.ui.phonetic_expected_caret = None;
}

fn caret_at_phonetic(app: &WordApp) -> bool {
    app.session.sel.is_collapsed() && app.ui.phonetic_expected_caret.as_ref() == Some(&app.session.sel.focus)
}

fn text_before_caret(app: &WordApp) -> &str {
    let f = &app.session.sel.focus;
    app.session.doc.para_at(f).and_then(|p| p.text.get(..f.off)).unwrap_or("")
}

fn delete_chars_before_caret(app: &mut WordApp, ch: char) -> bool {
    let f = app.session.sel.focus.clone();
    let len = ch.len_utf8();
    if f.off >= len && text_before_caret(app).ends_with(ch) {
        let a = wordcraft_doc::Pos { off: f.off - len, ..f.clone() };
        if let Ok(pos) = app.session.doc.delete_range(&a, &f) {
            app.session.sel = wordcraft_engine::Selection::caret(pos);
            return true;
        }
    }
    false
}

/// Handles Backspace in Jatiya or Phonetic mode; returns `true` if consumed.
pub(super) fn handle_backspace(app: &mut WordApp) -> bool {
    match app.session.bangla_mode {
        BanglaMode::Jatiya => {
            if app.ui.jatiya_pre_kar.take().is_some() || app.ui.jatiya_linker {
                app.ui.jatiya_linker = false;
                return true;
            }
            false
        }
        BanglaMode::Phonetic => {
            if app.ui.phonetic_rendered_len > 0 && !caret_at_phonetic(app) {
                clear_phonetic(app);
            }
            if app.ui.phonetic_buffer.is_empty() {
                return false;
            }
            app.ui.phonetic_buffer.pop();
            for _ in 0..app.ui.phonetic_rendered_len {
                let _ = app.run("text.backspace", json!({}));
            }
            if !app.ui.phonetic_buffer.is_empty() {
                app.ui.phonetic_candidates = phonetic_candidates(&app.ui.phonetic_buffer);
                let bn = app.ui.phonetic_candidates.first().cloned().unwrap_or_else(|| phonetic_transliterate(&app.ui.phonetic_buffer));
                let _ = app.run("text.insert", json!({"text": bn}));
                app.ui.phonetic_rendered_len = bn.chars().count();
                app.ui.phonetic_expected_caret = Some(app.session.sel.focus.clone());
            } else {
                app.ui.phonetic_rendered_len = 0;
                app.ui.phonetic_candidates.clear();
                app.ui.phonetic_expected_caret = None;
            }
            true
        }
        BanglaMode::Off | BanglaMode::Ansi => false,
    }
}

/// Handles typed text when a Bangla mode is active; returns `true` if handled.
pub(crate) fn handle_text(app: &mut WordApp, t: &str) -> bool {
    match app.session.bangla_mode {
        BanglaMode::Off => false,
        BanglaMode::Jatiya => {
            for c in t.chars() {
                handle_jatiya_char(app, c);
            }
            true
        }
        BanglaMode::Ansi => {
            for c in t.chars() {
                handle_ansi_char(app, c);
            }
            true
        }
        BanglaMode::Phonetic => {
            handle_phonetic_text(app, t);
            true
        }
    }
}

fn flush_jatiya_pre_kar_and_reph(app: &mut WordApp) {
    if let Some(kar) = app.ui.jatiya_pre_kar.take() {
        let _ = app.run("text.insert", json!({"text": kar.to_string()}));
    }
    if app.ui.jatiya_reph {
        let _ = app.run("text.insert", json!({"text": "র্"}));
        app.ui.jatiya_reph = false;
    }
}

fn handle_jatiya_linker(app: &mut WordApp, c: char) -> bool {
    app.ui.jatiya_linker = false;
    if let Some(vowel) = jatiya_linker_vowel(c) {
        delete_chars_before_caret(app, '্');
        if let Some(kar) = app.ui.jatiya_pre_kar.take() {
            let _ = app.run("text.insert", json!({"text": kar.to_string()}));
        }
        let _ = app.run("text.insert", json!({"text": vowel}));
        return true;
    }
    if c == '|' || c == '.' || c == 'G' {
        delete_chars_before_caret(app, '্');
        if let Some(kar) = app.ui.jatiya_pre_kar.take() {
            let _ = app.run("text.insert", json!({"text": kar.to_string()}));
        }
        let ch = if c == '|' { "ঃ" } else { "।" };
        let _ = app.run("text.insert", json!({"text": ch}));
        return true;
    }
    false
}

fn handle_jatiya_fala(app: &mut WordApp, c: char) {
    let fala = if c == 'z' { "্র" } else { "্য" };
    let prev_char = text_before_caret(app).chars().next_back();
    let mut moved_kar = None;
    if let Some(kar @ ('ি' | 'ে' | 'ৈ' | 'া' | 'ী' | 'ু' | 'ূ' | 'ৃ' | 'ো' | 'ৌ')) = prev_char
        && delete_chars_before_caret(app, kar)
    {
        moved_kar = Some(kar);
    }
    delete_chars_before_caret(app, '্');
    let mut out = String::new();
    if app.ui.jatiya_reph {
        out.push_str("র্");
        app.ui.jatiya_reph = false;
    }
    out.push_str(fala);
    if let Some(kar) = moved_kar {
        out.push(kar);
    }
    if let Some(stashed) = app.ui.jatiya_pre_kar.take() {
        out.push(stashed);
    }
    let _ = app.run("text.insert", json!({"text": out}));
}

fn handle_jatiya_char(app: &mut WordApp, c: char) {
    if c == 'g' {
        if app.ui.jatiya_linker {
            let _ = app.run("text.insert", json!({"text": "্"}));
            app.ui.jatiya_linker = false;
        } else {
            app.ui.jatiya_linker = true;
            if let Some(kar @ ('ি' | 'ে' | 'ৈ')) = text_before_caret(app).chars().next_back()
                && delete_chars_before_caret(app, kar)
            {
                app.ui.jatiya_pre_kar = Some(kar);
            }
            let _ = app.run("text.insert", json!({"text": "্"}));
        }
        return;
    }
    if app.ui.jatiya_linker && handle_jatiya_linker(app, c) {
        return;
    }
    if c == 'A' {
        app.ui.jatiya_reph = true;
        return;
    }
    if let Some(kar) = match c {
        'd' => Some('ি'),
        'c' => Some('ে'),
        'C' => Some('ৈ'),
        _ => None,
    } {
        app.ui.jatiya_pre_kar = Some(kar);
        return;
    }
    if (c == 'f' || c == 'X') && delete_chars_before_caret(app, 'ে') {
        let kar = if c == 'f' { "ো" } else { "ৌ" };
        let _ = app.run("text.insert", json!({"text": kar}));
        return;
    }
    if c == 'G' || c == '.' || c == '|' {
        if let Some(kar) = app.ui.jatiya_pre_kar.take() {
            let _ = app.run("text.insert", json!({"text": kar.to_string()}));
        }
        let ch = if c == '|' {
            "ঃ"
        } else if c == '.'
            && text_before_caret(app).chars().next_back().is_some_and(|ch| ch.is_ascii_digit() || ('\u{09E6}'..='\u{09EF}').contains(&ch))
        {
            "."
        } else {
            "।"
        };
        let _ = app.run("text.insert", json!({"text": ch}));
        return;
    }
    if c == 'z' || c == 'Z' {
        handle_jatiya_fala(app, c);
        return;
    }
    if let Some(s) = jatiya_key(c) {
        let mut out = String::new();
        if app.ui.jatiya_reph {
            out.push_str("র্");
            app.ui.jatiya_reph = false;
        }
        out.push_str(s);
        if let Some(kar) = app.ui.jatiya_pre_kar.take() {
            out.push(kar);
        }
        let _ = app.run("text.insert", json!({"text": out}));
    } else {
        flush_jatiya_pre_kar_and_reph(app);
        let _ = app.run("text.insert", json!({"text": c.to_string()}));
    }
}

fn handle_ansi_linker(app: &mut WordApp, c: char) -> bool {
    app.ui.ansi_linker = false;
    if let Some(vowel) = bijoy_linker_vowel(c) {
        let _ = app.run("text.insert", json!({"text": vowel}));
        app.ui.ansi_prev_bn = None;
        app.ui.ansi_prev_ansi_len = vowel.chars().count();
        return true;
    }
    if let Some(c1) = app.ui.ansi_prev_bn.take()
        && let Some(c2) = jatiya_key(c).and_then(|s| s.chars().next())
    {
        if let Some(conj) = find_bijoy_conjunct(c1, c2) {
            for _ in 0..app.ui.ansi_prev_ansi_len {
                let _ = app.run("text.backspace", json!({}));
            }
            let mut out_conj = conj.to_string();
            if app.ui.ansi_reph {
                out_conj.push('©');
                app.ui.ansi_reph = false;
            }
            let _ = app.run("text.insert", json!({"text": out_conj}));
            app.ui.ansi_prev_bn = None;
            app.ui.ansi_prev_ansi_len = out_conj.chars().count();
            return true;
        }
        let _ = app.run("text.insert", json!({"text": "&"}));
    } else if !c.is_ascii_alphabetic() {
        let _ = app.run("text.insert", json!({"text": "&"}));
    }
    false
}

fn handle_ansi_rafala(app: &mut WordApp) -> bool {
    let before = text_before_caret(app);
    let conj_rafala = if before.ends_with("šÍ") {
        Some(("šÍ", "š¿"))
    } else if before.ends_with("¯Í") {
        Some(("¯Í", "¯¿"))
    } else if before.ends_with("¯‹") {
        Some(("¯‹", "¯Œ"))
    } else {
        None
    };
    if let Some((old_conj, new_conj)) = conj_rafala {
        for _ in 0..old_conj.chars().count() {
            let _ = app.run("text.backspace", json!({}));
        }
        let mut out_lig = new_conj.to_string();
        if app.ui.ansi_reph {
            out_lig.push('©');
            app.ui.ansi_reph = false;
        }
        let _ = app.run("text.insert", json!({"text": out_lig}));
        app.ui.ansi_prev_bn = None;
        app.ui.ansi_prev_ansi_len = out_lig.chars().count();
        return true;
    }
    if let Some(prev) = app.ui.ansi_prev_bn.take() {
        let rafala_lig = match prev {
            'ত' => Some("Î"),
            'ক' => Some("µ"),
            'ভ' => Some("å"),
            'প' => Some("cÖ"),
            'গ' => Some("MÖ"),
            'ব' => Some("eª"),
            'শ' => Some("kÖ"),
            'স' => Some("mÖ"),
            'ধ' => Some("aÖ"),
            'ম' => Some("gÖ"),
            'হ' => Some("nÖ"),
            _ => None,
        };
        if let Some(lig) = rafala_lig {
            for _ in 0..app.ui.ansi_prev_ansi_len {
                let _ = app.run("text.backspace", json!({}));
            }
            let mut out_lig = lig.to_string();
            if app.ui.ansi_reph {
                out_lig.push('©');
                app.ui.ansi_reph = false;
            }
            let _ = app.run("text.insert", json!({"text": out_lig}));
            app.ui.ansi_prev_bn = None;
            app.ui.ansi_prev_ansi_len = out_lig.chars().count();
            return true;
        }
    }
    false
}

fn handle_ansi_char(app: &mut WordApp, c: char) {
    if c == 'g' {
        if app.ui.ansi_linker {
            let _ = app.run("text.insert", json!({"text": "&"}));
            app.ui.ansi_linker = false;
            app.ui.ansi_prev_bn = None;
        } else {
            app.ui.ansi_linker = true;
        }
        return;
    }
    if app.ui.ansi_linker && handle_ansi_linker(app, c) {
        return;
    }
    if c == 'A' {
        let prev_ch = text_before_caret(app).chars().next_back();
        let is_pre_kar = prev_ch.is_some_and(|ch| ch == 'w' || ch == '†' || ch == '‡' || ch == '‰');
        if !is_pre_kar && prev_ch.is_some_and(|ch| !ch.is_whitespace() && ch != '\n' && ch != '.' && ch != ':') {
            let _ = app.run("text.insert", json!({"text": "©"}));
            app.ui.ansi_prev_bn = None;
            app.ui.ansi_prev_ansi_len = 1;
        } else {
            app.ui.ansi_reph = true;
        }
        return;
    }
    if c == 'G' {
        let _ = app.run("text.insert", json!({"text": "।"}));
        app.ui.ansi_prev_bn = None;
        app.ui.ansi_prev_ansi_len = 1;
        return;
    }
    if c == 'z' && handle_ansi_rafala(app) {
        return;
    }
    if let Some(ansi) = bijoy_ansi_key(c) {
        let bn_char = jatiya_key(c).and_then(|s| s.chars().next());
        let is_cons = bn_char.is_some_and(is_bn_consonant);
        let mut out = ansi.to_string();
        if (c == 'c' || c == 'X') && text_before_caret(app).chars().next_back().is_some_and(|ch| !is_word_boundary(ch)) {
            out = if c == 'c' { "‡".to_string() } else { "‡Š".to_string() };
        }
        if is_cons && app.ui.ansi_reph {
            out.push('©');
            app.ui.ansi_reph = false;
        }
        app.ui.ansi_prev_bn = bn_char;
        app.ui.ansi_prev_ansi_len = out.chars().count();
        let _ = app.run("text.insert", json!({"text": out}));
    } else {
        app.ui.ansi_prev_bn = None;
        app.ui.ansi_prev_ansi_len = 1;
        let _ = app.run("text.insert", json!({"text": c.to_string()}));
    }
}

fn handle_phonetic_text(app: &mut WordApp, t: &str) {
    if !app.ui.phonetic_buffer.is_empty()
        && let Some(idx) = match t {
            "1" => Some(0),
            "2" => Some(1),
            "3" => Some(2),
            "4" => Some(3),
            "5" => Some(4),
            _ => None,
        }
    {
        if !caret_at_phonetic(app) {
            clear_phonetic(app);
        } else if let Some(cand) = app.ui.phonetic_candidates.get(idx).cloned() {
            for _ in 0..app.ui.phonetic_rendered_len {
                let _ = app.run("text.backspace", json!({}));
            }
            let _ = app.run("text.insert", json!({"text": cand}));
            clear_phonetic(app);
            return;
        }
    }

    let is_delim = t.chars().all(|c| c.is_whitespace() || ",.!?;()[]{}\"/\\-+=*&%$#@~<>|".contains(c));
    if is_delim {
        clear_phonetic(app);
        for c in t.chars() {
            if c == '|' {
                let _ = app.run("text.insert", json!({"text": "।"}));
            } else if c == '.' {
                let prev_char = text_before_caret(app).chars().next_back();
                if prev_char == Some('.') {
                    let _ = app.run("text.backspace", json!({}));
                    let _ = app.run("text.insert", json!({"text": "।"}));
                } else if prev_char.is_some_and(|ch| ch.is_ascii_digit() || ('\u{09E6}'..='\u{09EF}').contains(&ch)) {
                    let _ = app.run("text.insert", json!({"text": "."}));
                } else {
                    let _ = app.run("text.insert", json!({"text": "।"}));
                }
            } else if c == '$' {
                let _ = app.run("text.insert", json!({"text": "৳"}));
            } else {
                let _ = app.run("text.insert", json!({"text": c.to_string()}));
            }
        }
        return;
    }

    if app.ui.phonetic_rendered_len > 0 && !caret_at_phonetic(app) {
        clear_phonetic(app);
    }
    app.ui.phonetic_buffer.push_str(t);
    app.ui.phonetic_candidates = phonetic_candidates(&app.ui.phonetic_buffer);
    let bn = app.ui.phonetic_candidates.first().cloned().unwrap_or_else(|| phonetic_transliterate(&app.ui.phonetic_buffer));
    for _ in 0..app.ui.phonetic_rendered_len {
        let _ = app.run("text.backspace", json!({}));
    }
    let _ = app.run("text.insert", json!({"text": bn}));
    app.ui.phonetic_rendered_len = bn.chars().count();
    app.ui.phonetic_expected_caret = Some(app.session.sel.focus.clone());
}
