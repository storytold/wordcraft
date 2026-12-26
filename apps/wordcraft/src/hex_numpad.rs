//! Windows hexadecimal Alt codes, enabled per user. Handle them before the framework sees
//! the keypad plus as Alt+= or the digits as a decimal Alt code.

use egui::{Event, Key, Modifiers};

/// Read only on a fresh Alt+keypad plus, so a change takes effect without a restart.
#[cfg(windows)]
fn enabled() -> bool {
    use winsafe::{HKEY, RegistryValue, co::RRF};
    match HKEY::CURRENT_USER.RegGetValue(Some(r"Control Panel\Input Method"), Some("EnableHexNumpad"), RRF::RT_REG_SZ | RRF::RT_REG_DWORD) {
        Ok(RegistryValue::Sz(value)) => value == "1",
        Ok(RegistryValue::Dword(1)) => true,
        _ => false,
    }
}

/// Immediate document windows also pass through this hook. Keep their holds separate and
/// tell the framework that an Alt release ends an entry rather than opening keytips.
#[cfg(windows)]
pub(super) fn filter(ctx: &egui::Context, raw: &mut egui::RawInput) {
    let id = egui::Id::unique(("wordcraft.hex_numpad", raw.viewport_id));
    let started = ctx.data_mut(|data| data.get_temp_mut_or_default::<Entry>(id).filter(&mut raw.events, enabled));
    if started {
        craft::ui::runtime::egui::input::alt_code_digits_taken(ctx, raw.viewport_id);
    }
}

#[derive(Clone, Default)]
struct Entry {
    code: Option<u32>,
    held: std::collections::HashSet<Key>,
    echo: Option<char>,
    carrier: Option<Key>,
}

fn alt_only(m: Modifiers) -> bool {
    m.alt && !m.ctrl && !m.shift && !m.command && !m.mac_cmd
}

fn starts(event: &Event) -> bool {
    matches!(event, Event::Key { physical_key: Some(Key::NumpadAdd), pressed: true, repeat: false, modifiers, .. } if alt_only(*modifiers))
}

fn digit(key: Key) -> Option<u32> {
    // The logical keys are 0…9 for either row and A…F for the letters.
    let [byte] = key.name().as_bytes() else { return None };
    char::from(*byte).to_digit(16)
}

impl Entry {
    fn filter(&mut self, events: &mut Vec<Event>, enabled: impl Fn() -> bool) -> bool {
        if self.code.is_none() && self.echo.is_none() && self.carrier.is_none() && !events.iter().any(starts) {
            return false;
        }
        let mut started = false;
        for event in std::mem::take(events) {
            if matches!(event, Event::WindowFocused(false) | Event::PointerButton { pressed: true, .. }) {
                *self = Self::default();
            }
            // Windows can send a synthetic key around the text echo. Only consume
            // the matching key without a physical identity, including its release.
            if let Event::Key { key, physical_key: None, pressed, .. } = &event {
                if *pressed && self.echo.and_then(|c| Key::from_name(&c.to_string())) == Some(*key) {
                    self.carrier = Some(*key);
                    continue;
                }
                if !*pressed && self.carrier == Some(*key) {
                    self.carrier = None;
                    continue;
                }
            }
            if matches!(event, Event::Key { pressed: true, .. }) {
                self.echo = None;
                self.carrier = None;
            }
            if self.code.is_none() && starts(&event) && enabled() {
                self.held.clear();
                self.code = Some(0);
                started = true;
                continue;
            }
            if let Event::Text(text) = &event
                && self.echo.take().is_some_and(|c| text == &c.to_string())
            {
                continue;
            }
            let Some(code) = self.code.as_mut() else {
                events.push(event);
                continue;
            };
            match &event {
                Event::Key { key: Key::AltLeft | Key::AltRight, pressed: false, .. } | Event::ModifiersChanged(Modifiers { alt: false, .. }) => {
                    let value = char::from_u32(*code).filter(|c| !c.is_control());
                    self.code = None;
                    events.push(event);
                    if let Some(c) = value {
                        events.push(Event::Text(c.to_string()));
                        self.echo = Some(c);
                    }
                    continue;
                }
                Event::Key { physical_key: Some(Key::NumpadAdd), .. } => continue,
                Event::Key { key, physical_key, pressed, repeat, modifiers, .. }
                    if (!*pressed || alt_only(*modifiers))
                        && let Some(n) = digit(*key) =>
                {
                    // Raw input arrives before egui marks a repeated press.
                    let identity = physical_key.unwrap_or(*key);
                    if !*pressed {
                        self.held.remove(&identity);
                    } else if self.held.insert(identity) && !*repeat {
                        *code = code.saturating_mul(16).saturating_add(n);
                    }
                    continue;
                }
                Event::Text(text) if text == "+" || (text.len() == 1 && text.as_bytes()[0].is_ascii_hexdigit()) => continue,
                Event::Key { pressed: true, .. } => self.code = None,
                _ => {}
            }
            events.push(event);
        }
        started
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, physical: Key, pressed: bool) -> Event {
        Event::Key { key, physical_key: Some(physical), pressed, repeat: false, modifiers: Modifiers::ALT }
    }

    fn plus() -> Event {
        key(Key::Plus, Key::NumpadAdd, true)
    }

    #[test]
    fn only_a_reserved_keypad_plus_starts_an_entry() {
        let mut entry = Entry::default();
        let alt_gr = Event::Key {
            key: Key::Plus,
            physical_key: Some(Key::NumpadAdd),
            pressed: true,
            repeat: false,
            modifiers: Modifiers { ctrl: true, ..Modifiers::ALT },
        };
        for (event, enabled) in
            [(plus(), false), (key(Key::Equals, Key::Equals, true), true), (key(Key::Plus, Key::Equals, true), true), (alt_gr, true)]
        {
            let mut events = vec![event.clone()];
            assert!(!entry.filter(&mut events, || enabled));
            assert_eq!(events, [event]);
        }
        let mut events = vec![plus()];
        assert!(entry.filter(&mut events, || true));
        assert!(events.is_empty(), "the equation shortcut must not see the keypad plus");
    }

    #[test]
    fn a_hex_hold_types_once_across_frames_and_leaves_the_next_key_alone() {
        let mut entry = Entry::default();
        let mut start = vec![plus(), Event::Text("+".into()), key(Key::Plus, Key::NumpadAdd, false)];
        assert!(entry.filter(&mut start, || true));
        assert!(start.is_empty());
        for (logical, physical) in [(Key::Num2, Key::Numpad2), (Key::Num0, Key::Numpad0), (Key::A, Key::A), (Key::C, Key::C)] {
            let mut events = vec![key(logical, physical, true), Event::Text(logical.name().into()), key(logical, physical, false)];
            assert!(!entry.filter(&mut events, || false));
            assert!(events.is_empty(), "no shortcut or decimal code sees the digits");
        }
        let up = key(Key::AltLeft, Key::AltLeft, false);
        let mut end = vec![up.clone(), Event::ModifiersChanged(Modifiers::NONE)];
        entry.filter(&mut end, || false);
        assert_eq!(end, [up, Event::Text("€".into()), Event::ModifiersChanged(Modifiers::NONE)]);
        let mut next = vec![
            Event::Text("€".into()),
            Event::Key { key: Key::E, physical_key: Some(Key::E), pressed: true, repeat: false, modifiers: Modifiers::NONE },
            Event::Text("€".into()),
        ];
        entry.filter(&mut next, || false);
        assert_eq!(next.len(), 2, "only the platform echo is consumed");
        assert_eq!(next.last(), Some(&Event::Text("€".into())));
    }

    #[test]
    fn held_digits_and_the_native_carrier_do_not_duplicate_input() {
        let mut entry = Entry::default();
        let mut start = vec![plus(), key(Key::Num5, Key::Numpad5, true)];
        entry.filter(&mut start, || true);
        let mut events = vec![
            key(Key::Num5, Key::Numpad5, true),
            key(Key::Num5, Key::Numpad5, false),
            key(Key::C, Key::C, true),
            key(Key::AltLeft, Key::AltLeft, false),
        ];
        entry.filter(&mut events, || true);
        assert_eq!(events.last(), Some(&Event::Text("\\".into())));
        let carrier = |pressed| Event::Key { key: Key::Backslash, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        let mut echo = vec![carrier(true), Event::Text("\\".into()), carrier(false)];
        entry.filter(&mut echo, || true);
        assert!(echo.is_empty());
    }

    #[test]
    fn losing_focus_cancels_the_entry_and_invalid_scalars_are_not_inserted() {
        let mut entry = Entry::default();
        for stop in [Event::WindowFocused(false), Event::ModifiersChanged(Modifiers::NONE)] {
            let mut events = vec![plus(), key(Key::D, Key::D, true)];
            for _ in 0..3 {
                events.push(key(Key::Num8, Key::Numpad8, true));
                events.push(key(Key::Num8, Key::Numpad8, false));
            }
            events.push(stop.clone());
            events.push(Event::ModifiersChanged(Modifiers::NONE));
            entry.filter(&mut events, || true);
            assert_eq!(events, [stop, Event::ModifiersChanged(Modifiers::NONE)]);
        }
        let mut events = vec![plus(), key(Key::A, Key::A, true), Event::WindowFocused(false), Event::ModifiersChanged(Modifiers::NONE)];
        entry.filter(&mut events, || true);
        assert_eq!(events, [Event::WindowFocused(false), Event::ModifiersChanged(Modifiers::NONE)]);
    }
}
