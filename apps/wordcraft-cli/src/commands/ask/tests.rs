use super::super::{Command, Path, StoryRef, Write};
use super::*;
use wordcraft_mcp::Backend as _;

/// A reader that is gone.
struct Closed;

impl Write for Closed {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::BrokenPipe.into())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Err(std::io::ErrorKind::BrokenPipe.into())
    }
}

type Saved = Option<std::result::Result<String, String>>;

/// `finish` on a stdout that is read; what it returned and what stdout got.
fn finished(turn: std::result::Result<&str, &str>, printed: &str, saved: Saved) -> (Result<()>, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let r = finish(turn.map(str::to_owned).map_err(str::to_owned), printed, RunOutput::default(), &mut Io { out: &mut out, err: &mut err }, || saved);
    (r, String::from_utf8(out).unwrap())
}

/// Neither failure hides the other.
#[test]
fn ask_reports_both_the_turn_and_the_save_when_both_fail() {
    let both = finished(Err("the model failed"), "", Some(Err("out.docx: disk full".into()))).0.unwrap_err().to_string();
    assert!(both.contains("the model failed") && both.contains("disk full"), "{both}");
    assert_eq!(finished(Err("t"), "", Some(Ok("out.docx".into()))).0, Err(CliError::Failed("t".into())));
    assert_eq!(finished(Ok("hi"), "", Some(Err("s".into()))).0, Err(CliError::Failed("s".into())));
    assert_eq!(finished(Ok("hi"), "", None).0, Ok(()));
}

/// What was streamed isn't printed again; what wasn't follows on its own line.
#[test]
fn ask_prints_the_reply_once() {
    assert_eq!(finished(Ok("hi"), "hi", None).1, "\n");
    assert_eq!(finished(Ok("hi there"), "hi", None).1, "\nhi there\n");
    assert_eq!(finished(Ok("hi"), "", Some(Ok("out.docx".into()))).1, "hi\nwrote out.docx\n");
}

/// `ask … | head -1`: the reader leaves, the document is still written.
#[test]
fn ask_saves_even_when_stdout_is_closed() {
    let mut saved = false;
    let mut err = Vec::new();
    let r = finish(Ok("hi".into()), "", RunOutput::default(), &mut Io { out: &mut Closed, err: &mut err }, || {
        saved = true;
        Some(Ok("out.docx".into()))
    });
    assert!(saved);
    assert_eq!(r, Ok(()));
    // A failed save is still an error.
    let r = finish(Ok("hi".into()), "", RunOutput::default(), &mut Io { out: &mut Closed, err: &mut err }, || Some(Err("disk full".into())));
    assert_eq!(r, Err(CliError::Failed("disk full".into())));
}

/// A bad output is caught before the model is asked.
#[test]
fn ask_checks_its_output_before_the_work() {
    let doc = Document::new();
    let dir = std::env::temp_dir();
    let check = |name: &str| check_output(&dir.join(name).to_string_lossy(), &doc);
    assert!(check("no-such-folder-wc/out.docx").unwrap_err().to_string().contains("does not exist"));
    assert!(check("").unwrap_err().to_string().contains("folder"));
    assert!(check("out.nosuchformat").is_err());
    assert_eq!(check("out.docx"), Ok(()));
    assert_eq!(check("out.png"), Ok(()));
}

/// The assistant reaches no file without a root, and only the root's files with one.
#[test]
fn the_ask_assistant_touches_no_file_outside_its_roots() {
    let dir = std::env::temp_dir().join(format!("wordcraft-cli-ask-roots-{}", std::process::id()));
    let inside = dir.join("in");
    std::fs::create_dir_all(&inside).unwrap();
    let file = inside.join("a.txt");
    std::fs::write(&file, "hi").unwrap();
    let open = json!({"command": "file.open", "params": {"path": file.to_string_lossy()}});
    let save = json!({"command": "file.save", "params": {"path": dir.join("out.txt").to_string_lossy()}});
    let e = confined(None).call("engine.execute", open.clone()).unwrap_err();
    assert!(e.contains("not granted"), "{e}");
    assert!(confined(None).call("engine.execute", save.clone()).is_err());
    let mut backend = confined(AutomationRoots::new(Some(&inside), None).unwrap());
    assert!(backend.call("engine.execute", open).is_ok());
    assert!(backend.call("engine.execute", save).is_err(), "no write root, no writing");
    std::fs::remove_dir_all(&dir).ok();
}

/// The whole turn, with a scripted model: progress on stderr, the reply on stdout, and a file command declined where
/// nobody can be asked, its whole path shown.
#[test]
fn a_turn_shows_its_progress_and_declines_files_without_a_terminal() {
    let path = format!("{}/letter.docx", "long-folder-name/".repeat(40));
    let mut provider = wordcraft_assistant::Scripted::new([
        wordcraft_assistant::tool_reply(&[("a", "type_text", json!({"text": "Dear"}))]),
        wordcraft_assistant::tool_reply(&[("b", "save_document", json!({"path": path}))]),
        wordcraft_assistant::text_reply("Done\u{1b}[2J."),
    ]);
    let mut backend = confined(None);
    let (mut out, mut err, mut printed) = (Vec::new(), Vec::new(), String::new());
    let (tx, rx) = channel();
    let turn = std::thread::scope(|scope| {
        let worker = scope.spawn(|| Agent::new(Config::new("m")).send(&mut provider, &mut backend, "write", &mut Progress(tx)));
        // `cargo test` gives this process a terminal sometimes; the answer is then not ours to wait for.
        if !std::io::stdin().is_terminal() {
            show_progress(&rx, false, &mut printed, &mut RunOutput::default(), &mut Io { out: &mut out, err: &mut err });
        }
        drop(rx);
        worker.join().unwrap()
    })
    .unwrap();
    assert_eq!(turn.tool_calls, 2);
    assert!(backend.session.doc.shown_final_text(StoryRef::Body).contains("Dear"));
    if !std::io::stdin().is_terminal() {
        let err = String::from_utf8(err).unwrap();
        assert!(err.contains("→ type_text") && err.contains("declined `save_document`"), "{err}");
        assert!(err.contains("letter.docx"), "the question shows the whole path: {err}");
        assert!(!String::from_utf8(out).unwrap().contains('\u{1b}'));
    }
}

/// Without a key nothing is sent, and the error says where the key goes.
#[test]
fn ask_needs_a_key() {
    if std::env::var_os("FANTASTICO_KEY").is_none() {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(crate::run_program(["ask", "hello"], &mut out, &mut err), 1);
        assert!(String::from_utf8_lossy(&err).contains("FANTASTICO_KEY"));
    }
}

/// `ask` confines the whole process, so a host that runs the CLI in its own can't run it.
#[test]
fn ask_is_refused_in_a_host_process() {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(crate::run(["ask", "hello"], &mut out, &mut err), 2);
}

#[test]
fn ask_takes_one_prompt_and_options() {
    let parse = |argv: &[&str]| {
        let argv: Vec<std::ffi::OsString> = std::iter::once("ask").chain(argv.iter().copied()).map(Into::into).collect();
        match crate::args::parse(&argv)?.command {
            Command::Ask(a) => Ok(*a),
            other => panic!("{other:?}"),
        }
    };
    let a: std::result::Result<AskArgs, clap::Error> =
        parse(&[" draft a letter ", "--template", "letter", "--model", "m", "--max-steps", "5", "--yes", "--save", "o.docx"]);
    let a = a.unwrap();
    assert_eq!((a.prompt.as_str(), a.yes, a.max_steps), ("draft a letter", true, Some(5)));
    assert_eq!((a.template.as_deref(), a.model.as_deref(), a.save.as_deref()), (Some("letter"), Some("m"), Some(Path::new("o.docx"))));
    assert!(parse(&["p", "--file", "in.docx", "--author", "Claude", "--password", "x"]).is_ok());
    for bad in [
        &[][..],
        &["  "],
        &["a", "b"],
        &["p", "--model"],
        &["p", "--max-steps", "0"],
        &["p", "--max-steps", "99999999999999999999999"],
        &["p", "--file", "a.docx", "--template", "letter"],
        &["p", "--template", "nosuch"],
        &["p", "--frobnicate"],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}
