//! `ask`: GeenioAI, the AI assistant, carries out one prompt on a document with WordCraft's commands, through a
//! FANTASTICO account. The turn runs on a thread of its own; this one prints its progress and asks its questions.

use std::io::IsTerminal;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use wordcraft_assistant::{Agent, Config, Delta, Event, Observer};
use wordcraft_engine::file_access::{AutomationRoots, confine_process, unconfined};
use wordcraft_mcp::Headless;

use super::{
    CliError, Document, Io, Result, RunOutput, Session, Value, check_output_place, clip, engine_error, errln, escape_output_path, escape_peer, json,
    new_session, open, password_from, plain_copy, set_author, unicode,
};
use crate::args::AskArgs;

pub(super) fn ask(a: AskArgs, io: &mut Io) -> Result<()> {
    let save = a.save.as_deref().map(|p| unicode(p).map(str::to_owned)).transpose()?;
    let roots = AutomationRoots::new(a.read_root.as_deref(), a.write_root.as_deref()).map_err(|e| CliError::Failed(format!("ask: {e}")))?;
    let key = std::env::var("FANTASTICO_KEY").ok().filter(|v| !v.trim().is_empty()).ok_or("ask needs a FANTASTICO key in $FANTASTICO_KEY")?;
    let mut provider = wordcraft_fantastico::Direct::new(&key).map_err(engine_error)?;
    // Without --model the account suggests one; a project key has no account to ask.
    let model = match &a.model {
        Some(m) => m.clone(),
        None if key.trim().starts_with("sk-fant-") => return Err(CliError::Usage("ask with a project key (sk-fant-…) needs --model".into())),
        None => {
            let account = provider.account().map_err(engine_error)?;
            account.model.filter(|m| !m.trim().is_empty()).ok_or("the FANTASTICO account suggests no model: name one with --model")?
        }
    };
    let mut s = match &a.file {
        Some(f) => open(f, password_from(&a.open)?.as_deref())?,
        None => new_session(a.template.as_deref())?,
    };
    if let Some(name) = &a.author {
        set_author(&mut s, name).map_err(CliError::Failed)?;
    }
    // Before the model is asked (and paid): an output that can't be written fails now.
    if let Some(out) = &save {
        check_output(out, &s.doc)?;
    }
    let mut backend = confined(roots);
    if let Some(roots) = backend.automation_roots() {
        // Shared rule 18 (#7124): an agent entry point never runs unconfined, in any thread.
        confine_process(roots.clone());
    }
    backend.session = s;
    let mut config = Config::new(model);
    config.max_steps = a.max_steps.unwrap_or(config.max_steps);

    let mut out = RunOutput::default();
    let mut printed = String::new();
    let (tx, rx) = channel();
    let turn = std::thread::scope(|scope| {
        let worker = scope.spawn(|| Agent::new(config).send(&mut provider, &mut backend, &a.prompt, &mut Progress(tx)));
        show_progress(&rx, a.yes, &mut printed, &mut out, io);
        worker.join()
    });
    let turn = match turn {
        Ok(turn) => turn.map(|t| t.reply).map_err(|e| e.to_string()),
        Err(_) => Err("the assistant stopped unexpectedly".to_string()),
    };
    // --save is the person's own output, so the assistant's roots don't limit it.
    finish(turn, &printed, out, io, || save.map(|p| unconfined(|| save_document(&mut backend.session, &p)).map(|()| p)))
}

/// The assistant's way into the document: every file its tools read or write stays inside `roots`, and with none given
/// it may touch no file. `--file` and `--save` are the person's own.
fn confined(roots: Option<Arc<AutomationRoots>>) -> Headless {
    Headless::default().with_automation_roots(Some(roots.unwrap_or_else(AutomationRoots::none)))
}

/// Whether `out` can be written: its place, and that the document can take its format.
fn check_output(out: &str, doc: &Document) -> Result<()> {
    check_output_place(out)?;
    if !out.to_ascii_lowercase().ends_with(".png") {
        wordcraft_engine::cmd::file::radio_export_warning(doc, out, &json!({"path": out})).map_err(engine_error)?;
        wordcraft_engine::io::save_bytes(out, doc).map_err(engine_error)?;
    }
    Ok(())
}

fn save_document(s: &mut Session, out: &str) -> std::result::Result<(), String> {
    let r = if out.to_ascii_lowercase().ends_with(".png") {
        s.run("file.exportPng", &json!({"path": out}))
    } else {
        s.run("file.save", &json!({"path": out, "copy": plain_copy(out)}))
    };
    r.map(|_| ()).map_err(|e| format!("{out}: {e}"))
}

/// The end of `ask`, once the turn is over: the part of the reply that wasn't streamed goes to stdout, then the document
/// is written (`save`) even when the turn stopped early or stdout is closed (`ask … | head -1`): the file was asked for,
/// and a reader that left doesn't cancel it. Neither the turn's error nor the save's hides the other.
fn finish(
    turn: std::result::Result<String, String>,
    printed: &str,
    mut out: RunOutput,
    io: &mut Io,
    save: impl FnOnce() -> Option<std::result::Result<String, String>>,
) -> Result<()> {
    match &turn {
        Ok(reply) if printed.trim() == reply.trim() => out.write(io, |o| writeln!(o)),
        Ok(reply) => {
            let gap = if printed.is_empty() { "" } else { "\n" };
            out.write(io, |o| writeln!(o, "{gap}{}", for_terminal(reply.trim())));
        }
        // The error's line starts on its own.
        Err(_) if !printed.is_empty() => out.write(io, |o| writeln!(o)),
        Err(_) => {}
    }
    let saved = save();
    if let Some(Ok(path)) = &saved {
        out.write(io, |o| writeln!(o, "wrote {}", escape_output_path(path)));
    }
    match (turn, saved) {
        (Err(t), Some(Err(s))) => Err(engine_error(format!("{t}; and the document could not be saved: {s}"))),
        (Err(e), _) | (Ok(_), Some(Err(e))) => Err(engine_error(e)),
        _ => out.failure.map_or(Ok(()), Err),
    }
}

/// The model's text as a terminal may show it: lines and tabs stay, other control characters (an escape sequence could
/// drive the terminal) are shown as escapes.
fn for_terminal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() && !matches!(c, '\n' | '\t') { out.extend(c.escape_unicode()) } else { out.push(c) }
    }
    out
}

/// What the turn tells the thread that owns the terminal.
enum Update {
    /// A line of progress.
    Line(String),
    /// A reply starts streaming, or starts over.
    Start,
    Text(String),
    /// May this tool run?
    Confirm {
        name: String,
        arguments: String,
        reply: Sender<bool>,
    },
}

struct Progress(Sender<Update>);

impl Progress {
    fn send(&self, update: Update) -> bool {
        self.0.send(update).is_ok()
    }
}

impl Observer for Progress {
    fn confirm(&mut self, name: &str, arguments: &Value) -> bool {
        let (reply, answer) = channel();
        // In full: a path the question left out would be allowed unseen.
        let arguments = escape_peer(&arguments.to_string());
        self.send(Update::Confirm { name: name.to_owned(), arguments, reply }) && answer.recv().unwrap_or(false)
    }

    fn event(&mut self, event: Event<'_>) {
        self.send(match event {
            Event::ToolCall { name, arguments } => Update::Line(format!("→ {name} {}", escape_peer(&clip(&arguments.to_string())))),
            Event::ToolResult { ok: false, text, .. } => Update::Line(format!("  error: {}", escape_peer(&clip(text)))),
            Event::Declined { name } => Update::Line(format!("  declined `{name}`")),
            Event::Stream(Delta::Start) => Update::Start,
            Event::Stream(Delta::Text(t)) => Update::Text(t.to_owned()),
            Event::Text(_) | Event::ToolResult { .. } => return,
        });
    }
}

/// Shows the turn's progress until it ends: the reply on stdout as it arrives (`printed` is what went out of the last
/// one, so the end doesn't repeat it), the rest on stderr, its questions on the terminal.
fn show_progress(updates: &Receiver<Update>, yes: bool, printed: &mut String, out: &mut RunOutput, io: &mut Io) {
    for update in updates {
        match update {
            Update::Line(line) => errln!(io, "{line}"),
            Update::Start => {
                if !printed.is_empty() {
                    out.write(io, |o| writeln!(o));
                }
                printed.clear();
            }
            Update::Text(text) => {
                out.write(io, |o| write!(o, "{}", for_terminal(&text)));
                printed.push_str(&text);
            }
            Update::Confirm { name, arguments, reply } => {
                // A turn that ended meanwhile needs no answer.
                let _ = reply.send(yes || confirm(io, &name, &arguments));
            }
        }
    }
}

fn confirm(io: &mut Io, name: &str, arguments: &str) -> bool {
    if !std::io::stdin().is_terminal() {
        errln!(io, "  declined `{name}` {arguments}: pass --yes to allow it");
        return false;
    }
    let _ = write!(io.err, "  allow `{name}` {arguments}? [y/N] ").and_then(|()| io.err.flush());
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).is_ok() && matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

#[cfg(test)]
mod tests;
