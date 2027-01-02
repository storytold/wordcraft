//! Custom keyboard shortcuts (Tools › Customize Keyboard, `tools.customizeKeyboard`). The user's
//! changes are craft-keymap [`Overrides`]: a command's entry is the full list of keys that
//! replaces its registry `shortcut`s, so an assignment that takes a built-in key gives the losing
//! command an entry of its own.
//!
//! The registry writes keys as `Mod+Shift+K`, `Alt+F7` or `F2` (`Mod` is Ctrl, or ⌘ on macOS); the
//! keymap reads that spelling. The overrides are saved with the front end's preferences.

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_keymap::{Binding, Chord, CommandDef, CommandRef, Keymap, Overrides, Platform, Scope, Scopes};
use serde_json::Value;

use crate::{CommandSpec, Registry};

/// Spanish interface defaults for desktop Ctrl keyboards. Keep the existing function keys
/// and give each command displaced by a mnemonic another route from the page.
fn spanish_shortcut(id: &str) -> Option<&'static str> {
    Some(match id {
        "file.open" => "Mod+A / Mod+O / Mod+F12 / Mod+Alt+F2",
        "file.save" => "Mod+G / Shift+F12 / Alt+Shift+F2",
        "file.new" => "Mod+U",
        "format.bold" => "Mod+N / Mod+B",
        "format.underline" => "Mod+S",
        "format.italic" => "Mod+K / Mod+I",
        "para.alignLeft" => "Mod+E / Mod+L",
        "para.alignRight" => "Mod+D / Mod+R",
        "para.alignCenter" => "Mod+T",
        "edit.findNext" => "F3 / Shift+F4 / Mod+PageDown",
        "select.all" => "Mod+Alt+A",
        "insert.link" => "Mod+Alt+K",
        "format.fontDialog" => "Mod+Alt+U",
        "para.hangingIndent" => "Mod+Alt+B",
        _ => return None,
    })
}

impl Registry {
    /// Keep a window's command board, command search and Customize Keyboard on the same
    /// defaults. Sharing the original registry lets a language switch restore even a custom
    /// command set without rebuilding it from the standard commands or changing saved overrides.
    pub fn for_desktop_shortcuts(self: &Arc<Self>, language: &str, mac: bool) -> Arc<Self> {
        if language != "es" || mac {
            return self.shortcut_base.as_ref().unwrap_or(self).clone();
        }
        if self.shortcut_base.is_some() {
            return self.clone();
        }
        let mut specs = self.specs.clone();
        for spec in &mut specs {
            if let Some(shortcut) = spanish_shortcut(spec.id) {
                spec.shortcut = shortcut;
            }
        }
        let mut localized = Self::new(specs);
        localized.shortcut_base = Some(self.clone());
        Arc::new(localized)
    }
}

/// Replay edits since this layout was selected onto the other layout's saved
/// overrides. A shortcut that becomes a default in one language is still an
/// explicit assignment (or removal) in the other. Compare full bindings so
/// scoped keys, double presses and holds survive too.
pub fn switch_shortcut_defaults(old: &Registry, new: &Registry, current: &Overrides, initial: &Overrides, other: &mut Overrides) {
    let keys = |reg: &Registry, map: &Overrides, id: &str| -> Vec<String> {
        map.get(id).map(<[_]>::to_vec).unwrap_or_else(|| reg.get(id).into_iter().flat_map(pieces).map(str::to_owned).collect())
    };
    let same = |a: &str, b: &str| {
        if a == b {
            return true;
        }
        let (Ok(a), Ok(b)) = (Binding::parse(a), Binding::parse(b)) else { return false };
        let platform = Platform::current();
        a.scope == b.scope && a.trigger.effective(platform) == b.trigger.effective(platform)
    };
    let mut changes = BTreeMap::new();
    for (id, _) in initial.iter().chain(current.iter()) {
        if initial.get(id) == current.get(id) {
            continue;
        }
        let before = keys(old, initial, id);
        let after = keys(old, current, id);
        let mut target = keys(new, other, id);
        for key in before.iter().filter(|key| !after.iter().any(|k| same(k, key))) {
            target.retain(|k| !same(k, key));
        }
        let mut added = Vec::new();
        for key in after.iter().filter(|key| !before.iter().any(|k| same(k, key))) {
            if !target.iter().any(|k| same(k, key)) {
                target.push(key.clone());
            }
            added.push(key.clone());
        }
        changes.insert(id.to_owned(), (target, added));
    }
    if changes.is_empty() {
        return;
    }
    // A user assignment wins even when its new layout has a different default holder.
    let mut owners: Vec<String> = new.all().iter().map(|spec| spec.id.to_owned()).collect();
    owners.extend(other.iter().map(|(id, _)| id.to_owned()));
    owners.extend(changes.keys().cloned());
    owners.sort_unstable();
    owners.dedup();
    for id in owners {
        let mut list = changes.get(&id).map(|(list, _)| list.clone()).unwrap_or_else(|| keys(new, other, &id));
        list.retain(|key| !changes.iter().any(|(owner, (_, added))| owner != &id && added.iter().any(|k| same(k, key))));
        if list.iter().map(String::as_str).eq(new.get(&id).into_iter().flat_map(pieces)) {
            other.remove(&id);
        } else {
            other.insert(id, list);
        }
    }
}

/// At most this many entries of an old saved map are read (a hand-edited settings file can't
/// balloon memory).
const MAX_ENTRIES: usize = 2000;
/// Longest key text an old saved map may hold.
const MAX_KEY_LEN: usize = 48;
/// Longest command id an old saved map may hold.
const MAX_ID_LEN: usize = 128;

/// A command's built-in keys as the registry writes them.
fn pieces(spec: &CommandSpec) -> impl Iterator<Item = &'static str> {
    spec.shortcut.split(" / ").filter(|piece| !piece.is_empty())
}

/// The keymap of every engine command with its registry keys, under `overrides`. Off macOS,
/// Alt+Q is the interface's command search key, so it never reaches an engine command.
pub(crate) fn registry_keymap(reg: &Registry, overrides: &Overrides) -> Keymap {
    let catalog: Vec<CommandDef> = reg
        .all()
        .iter()
        .map(|spec| {
            pieces(spec)
                .filter_map(|piece| Binding::parse(piece).ok())
                .fold(CommandDef::new(CommandRef::new(spec.id), spec.label, Scope::app()), CommandDef::with_default)
        })
        .collect();
    let platform = Platform::current();
    let reserved: Vec<Chord> = if platform == Platform::Mac { Vec::new() } else { Chord::parse("Alt+Q").ok().into_iter().collect() };
    Keymap::new(catalog, Scopes::new(), platform).with_reserved(reserved).with_overrides(overrides.clone())
}

/// A key of an old saved map: its canonical text and the chord it is on `platform`.
fn legacy_chord(text: &str, platform: Platform) -> Option<(String, Chord)> {
    if text.len() > MAX_KEY_LEN {
        return None;
    }
    let chord = Chord::parse(text.trim()).ok()?;
    Some((chord.portable(), chord.effective(platform)))
}

/// A command's built-in keys: the registry's text and the chord on `platform`.
fn default_chords(spec: &CommandSpec, platform: Platform) -> Vec<(String, Chord)> {
    pieces(spec).filter_map(|piece| Some((piece.to_string(), Chord::parse(piece).ok()?.effective(platform)))).collect()
}

/// The command that has `chord` among its built-in keys (the first in the registry).
fn default_holder(reg: &Registry, chord: Chord, platform: Platform) -> Option<&CommandSpec> {
    reg.all().iter().find(|spec| default_chords(spec, platform).iter().any(|(_, c)| *c == chord))
}

/// The key list being built for `spec`, starting from its built-in keys.
fn entry<'a>(lists: &'a mut BTreeMap<&'static str, Vec<(String, Chord)>>, spec: &CommandSpec, platform: Platform) -> &'a mut Vec<(String, Chord)> {
    lists.entry(spec.id).or_insert_with(|| default_chords(spec, platform))
}

/// The overrides an old saved `{"assigned": {key: command}, "removed": [key]}` map stands for: an
/// assigned key joins its command's keys and leaves the command that had it built in; a removed
/// built-in key leaves its command. Only commands whose keys differ from their built-in ones get
/// an entry. Entries that aren't a key or a known command are dropped, and any JSON value reads.
pub fn overrides_from_legacy(reg: &Registry, saved: &Value) -> Overrides {
    let platform = Platform::current();
    let mut lists: BTreeMap<&'static str, Vec<(String, Chord)>> = BTreeMap::new();
    // Removals first: a key both removed and assigned (taken from a built-in command) ends with
    // the command it was assigned to.
    if let Some(removed) = saved.get("removed").and_then(Value::as_array) {
        for (_, chord) in removed.iter().take(MAX_ENTRIES).filter_map(Value::as_str).filter_map(|t| legacy_chord(t, platform)) {
            if let Some(spec) = default_holder(reg, chord, platform) {
                entry(&mut lists, spec, platform).retain(|(_, c)| *c != chord);
            }
        }
    }
    if let Some(assigned) = saved.get("assigned").and_then(Value::as_object) {
        for (key, id) in assigned.iter().take(MAX_ENTRIES) {
            let Some((text, chord)) = legacy_chord(key, platform) else { continue };
            let Some(spec) = id.as_str().filter(|id| !id.is_empty() && id.len() <= MAX_ID_LEN).and_then(|id| reg.get(id)) else { continue };
            if let Some(holder) = default_holder(reg, chord, platform).filter(|h| h.id != spec.id) {
                entry(&mut lists, holder, platform).retain(|(_, c)| *c != chord);
            }
            let list = entry(&mut lists, spec, platform);
            if !list.iter().any(|(_, c)| *c == chord) {
                list.push((text, chord));
            }
        }
    }
    let mut overrides = Overrides::new();
    for (id, list) in lists {
        let Some(spec) = reg.get(id) else { continue };
        let defaults = default_chords(spec, platform);
        let unchanged = list.len() == defaults.len() && list.iter().zip(&defaults).all(|((_, a), (_, b))| a == b);
        if !unchanged {
            let _ = overrides.insert(CommandRef::new(id).key(), list.into_iter().map(|(text, _)| text).collect());
        }
    }
    overrides
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The keys a command has, through the command.
    fn keys(s: &mut crate::Session, id: &str) -> Vec<String> {
        let r = s.run("tools.customizeKeyboard", &json!({"command": id})).unwrap();
        r["keys"].as_array().unwrap().iter().map(|k| k.as_str().unwrap().to_string()).collect()
    }

    /// The command a key runs, through the command.
    fn holder(s: &mut crate::Session, key: &str) -> Option<String> {
        let r = s.run("tools.customizeKeyboard", &json!({"key": key})).unwrap();
        r["assignedTo"].as_str().map(str::to_string)
    }

    #[test]
    fn switching_shortcut_defaults_keeps_assignments_and_releases_old_mnemonics() {
        let en = Arc::new(crate::cmd::registry());
        let es = en.for_desktop_shortcuts("es", false);
        let spanish = overrides_from_legacy(&es, &json!({"assigned": {"Mod+N": "format.italic"}}));
        let mut overrides = Overrides::new();
        switch_shortcut_defaults(&es, &en, &spanish, &Overrides::new(), &mut overrides);
        let check = |reg: &Registry, keys: &Overrides, key: &str| registry_keymap(reg, keys).holder(&Chord::parse(key).unwrap()).map(|cmd| cmd.id);
        assert_eq!(check(&en, &overrides, "Mod+K").as_deref(), Some("insert.link"));
        assert_eq!(check(&en, &overrides, "Mod+N").as_deref(), Some("format.italic"));
        let mut spanish = spanish;
        switch_shortcut_defaults(&en, &es, &overrides, &overrides, &mut spanish);
        assert_eq!(check(&es, &spanish, "Mod+N").as_deref(), Some("format.italic"));
        assert_eq!(check(&es, &spanish, "Mod+K").as_deref(), Some("format.italic"));
    }

    #[test]
    fn switching_shortcut_defaults_preserves_hidden_edits_and_non_single_keys() {
        let en = Arc::new(crate::cmd::registry());
        let es = en.for_desktop_shortcuts("es", false);
        let mut english = overrides_from_legacy(&en, &json!({"assigned": {"Mod+N": "format.bold"}}));
        english.insert("insert.link", vec![]);
        english.insert("format.italic", vec!["Mod+I".into(), "F2 F2".into()]);
        let mut spanish = Overrides::new();
        switch_shortcut_defaults(&en, &es, &english, &Overrides::new(), &mut spanish);
        assert!(spanish.get("format.italic").unwrap().iter().any(|key| key == "F2 F2"));
        let initial = spanish.clone();
        spanish.insert("file.save", vec!["F6".into()]);
        switch_shortcut_defaults(&es, &en, &spanish, &initial, &mut english);
        let map = registry_keymap(&en, &english);
        assert_eq!(map.holder(&Chord::parse("Mod+N").unwrap()).unwrap().id, "format.bold");
        assert!(map.holder(&Chord::parse("Mod+K").unwrap()).is_none());
        assert_eq!(map.holder(&Chord::parse("F6").unwrap()).unwrap().id, "file.save");
        assert!(english.get("format.italic").unwrap().iter().any(|key| key == "F2 F2"));
    }

    /// #368: an assignment takes a built-in key from its command, a removed built-in key runs
    /// nothing, and Reset All brings the built-ins back; agents do it without the dialog.
    #[test]
    fn user_keys_override_and_remove_built_ins() {
        let mut s = crate::Session::new(wordcraft_doc::Document::new());
        let bold = keys(&mut s, "format.bold");
        let italic = keys(&mut s, "format.italic");
        let underline = keys(&mut s, "format.underline");
        assert!(!bold.is_empty() && !italic.is_empty() && !underline.is_empty());

        // Mod+B to Italic: Bold loses it.
        let r = s.run("tools.customizeKeyboard", &json!({"assign": {"command": "format.italic", "key": "Mod+B"}, "key": "Mod+B"})).unwrap();
        assert_eq!((r["replaced"].as_str(), r["assignedTo"].as_str()), (Some("format.bold"), Some("format.italic")));
        assert!(s.ui_requests.is_empty(), "programmatic calls never open dialogs");
        assert!(keys(&mut s, "format.bold").is_empty());
        let now = keys(&mut s, "format.italic");
        assert_eq!(now.len(), italic.len() + 1);
        assert!(now.starts_with(&italic), "{now:?}");
        assert!(!s.keymap().is_empty());
        assert_eq!(r["custom"], serde_json::to_value(s.keymap()).unwrap());

        // Removing it from Italic leaves Mod+B doing nothing; Bold doesn't get it back.
        let r = s.run("tools.customizeKeyboard", &json!({"remove": {"command": "format.italic", "key": "Mod+B"}})).unwrap();
        assert_eq!(r["removed"], json!(true));
        assert_eq!(holder(&mut s, "Mod+B"), None);
        assert!(keys(&mut s, "format.bold").is_empty());

        // Removing a built-in key disables it; a new key works.
        let first = underline[0].clone();
        s.run("tools.customizeKeyboard", &json!({"remove": {"command": "format.underline", "key": first}})).unwrap();
        assert_eq!(holder(&mut s, &first), None);
        s.run("tools.customizeKeyboard", &json!({"assign": {"command": "format.underline", "key": "Mod+Alt+Shift+U"}})).unwrap();
        assert_eq!(holder(&mut s, "Mod+Shift+Alt+U").as_deref(), Some("format.underline"));

        // Mistakes are errors.
        assert!(s.run("tools.customizeKeyboard", &json!({"assign": {"command": "no.such.command", "key": "Mod+Q"}})).is_err());
        assert!(s.run("tools.customizeKeyboard", &json!({"assign": {"command": "format.bold", "key": "Hyper+Q"}})).is_err());
        if !cfg!(target_os = "macos") {
            assert!(
                s.run("tools.customizeKeyboard", &json!({"assign": {"command": "format.bold", "key": "Alt+Q"}})).is_err(),
                "Alt+Q is the command search"
            );
        }

        s.run("tools.customizeKeyboard", &json!({"reset": true})).unwrap();
        assert!(s.keymap().is_empty());
        assert_eq!(keys(&mut s, "format.bold"), bold);
        assert_eq!(keys(&mut s, "format.italic"), italic);
        assert_eq!(keys(&mut s, "format.underline"), underline);
        assert!(s.ui_requests.is_empty());

        s.run("tools.customizeKeyboard", &json!({})).unwrap();
        assert_eq!(s.ui_requests.last(), Some(&json!({"open": "customizeKeyboard"})));
    }

    /// The old saved map reads as the overrides it stands for; its junk is dropped.
    #[test]
    fn legacy_saved_maps_import_as_overrides() {
        let reg = crate::cmd::registry();
        let chord = |text: &str| Chord::parse(text).unwrap();
        let saved = json!({
            "assigned": {"Mod+B": "format.italic", "Hyper+X": "format.bold", "Mod+Q": 7, "Mod+J": "no.such", "Mod+I": "format.italic"},
            "removed": ["Mod+U", 3, "F99"]
        });
        let o = overrides_from_legacy(&reg, &saved);
        let mut ids: Vec<&str> = o.iter().map(|(k, _)| k).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["format.bold", "format.italic", "format.underline"], "{o:?}");

        let keymap = registry_keymap(&reg, &o);
        let id = |c: &str| keymap.holder(&chord(c)).map(|c| c.id);
        assert_eq!(id("Mod+B").as_deref(), Some("format.italic"), "the assignment wins");
        assert_eq!(id("Mod+I").as_deref(), Some("format.italic"), "Italic keeps its own key");
        assert_eq!(id("Mod+U"), None, "the removed built-in key runs nothing");
        let platform = keymap.platform();
        let bold = keymap.bindings(&CommandRef::new("format.bold"));
        assert!(!bold.iter().any(|b| b.trigger.chord.effective(platform) == chord("Mod+B").effective(platform)), "{bold:?}");
        assert!(keymap.problems().is_empty(), "{:?}", keymap.problems());

        // An assignment of a command's own built-in key changes nothing.
        assert!(overrides_from_legacy(&reg, &json!({"assigned": {"Mod+I": "format.italic"}})).is_empty());
        for v in [json!(null), json!(5), json!("x"), json!({"assigned": [1], "removed": {"a": 1}})] {
            assert!(overrides_from_legacy(&reg, &v).is_empty(), "{v}");
        }
    }
}
