//! Print two WordCraft jobs to the disposable Windows file queue created by the QA harness.

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use craft::print::spool::Spool;
    use serde_json::json;
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };
    use wordcraft_ui_egui::{
        Services, WordApp,
        printing::{Feedback, Printer},
    };
    if let Some(code) = craft::print::spool::isolated::helper_main() {
        std::process::exit(code);
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [queue, case] = args.as_slice() else { return Err("expected a disposable queue name and case".into()) };
    if !queue.starts_with("WordCraft QA file ") {
        return Err("this test only uses the disposable Windows file queue".into());
    }
    let services = Services {
        print: Some(Spool::new(Arc::new(craft::host::InlineJobs))),
        print_papers: Some(wordcraft_ui_egui::native_print_papers),
        ..Default::default()
    };
    let mut doc = wordcraft_doc::Document::from_text("WordCraft printer form acceptance");
    doc.last_section.page_w = 612.0;
    doc.last_section.page_h = 792.0;
    let session = wordcraft_engine::Session::new(doc);
    let mut app = WordApp::new(session, services);
    let size = |app: &WordApp| (app.session.doc.last_section.page_w, app.session.doc.last_section.page_h);
    let document = size(&app);
    assert!((document.0 - 612.0).abs() < 1.0 && (document.1 - 792.0).abs() < 1.0, "{document:?}");
    app.printing.printers.push(Printer::new(queue).is_default(true));
    app.run("ui.printSettings", json!({"printer": queue}))?;
    let paper = match case.as_str() {
        "no-scaling" => json!("none"),
        "a4-form" => {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let page = app.run("ui.printPage", json!({}))?;
                let forms = page["printerPapers"].as_array().ok_or("no printer paper response")?;
                if let Some(form) = forms.iter().find(|f| {
                    let w = f["size"][0].as_f64().unwrap_or_default();
                    let h = f["size"][1].as_f64().unwrap_or_default();
                    (w - 595.276).abs() < 1.0 && (h - 841.89).abs() < 1.0
                }) {
                    break form["id"].clone();
                }
                if Instant::now() >= deadline {
                    return Err(format!("the virtual driver did not list A4: {forms:?}").into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        _ => return Err("unknown acceptance case".into()),
    };
    let settings = app.run("ui.printPage", json!({"paper": paper}))?;
    let job = app.run("ui.printSubmit", json!({"paper": paper}))?;
    app.printing.poll(&egui::Context::default());
    assert_eq!(size(&app), document);
    let Some(Feedback::Submitted(receipt)) = &app.printing.message else {
        return Err(format!("spooler did not accept the job: {:?}", app.printing.message).into());
    };
    println!("{}", json!({"case": case, "paper": paper, "document": document, "settings": settings, "receipt": receipt, "job": job}));
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
