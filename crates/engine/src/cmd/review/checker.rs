//! Review › AI Grammar Checker: asks a checker the user runs beside WordCraft, connected through the
//! agent link or the control channel, to check the document. Nothing here starts a program or sends
//! text: the checker asks here for its next job (`review.checker`), reads the document through
//! its own connection, and is known to be there because it keeps asking.

use serde_json::{Value, json};

use crate::{CmdError, CmdResult, Session, p};

/// How long after it last asked a checker still counts as connected (seconds).
const GONE_AFTER: u64 = 10;
const MAX_NAME: usize = 64;

/// The connected checker and the job waiting for it.
#[derive(Clone, Debug, Default)]
pub struct Checker {
    pub(super) name: String,
    /// When it last asked, seconds since the Unix epoch.
    asked: u64,
    job: Option<Value>,
}

impl Session {
    /// The name of the checker Review › AI Grammar Checker would ask now, if one is connected.
    pub fn connected_checker(&self) -> Option<&str> {
        // A clock set back leaves `asked` ahead of now: gone until it asks again.
        let here = !self.checker.name.is_empty() && crate::cmd::now_unix().checked_sub(self.checker.asked).is_some_and(|s| s <= GONE_AFTER);
        here.then_some(self.checker.name.as_str())
    }
}

/// `review.checker`: a checker says it is there and takes the job waiting, if any.
pub(super) fn checker(s: &mut Session, v: &Value) -> CmdResult {
    let name: String = p::req_str(v, "name")?.trim().chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
    if name.is_empty() {
        return Err(CmdError::Params("`name` is the checker's name".into()));
    }
    // Not ready for a job yet (it is still reaching its model): it only gets an answer.
    if p::bool(v, "ready") == Some(false) {
        return Ok(json!({ "job": null }));
    }
    // The job is for the checker AI Grammar Checker named, so another one waits until that one is gone.
    if let Some(other) = s.connected_checker().filter(|other| *other != name) {
        return Err(CmdError::Failed(format!("the checker {other:?} is connected already")));
    }
    // A job left for a checker that then stopped answering isn't started later, when nobody expects it.
    let job = if s.connected_checker().is_some() { s.checker.job.take() } else { None };
    s.checker = Checker { name, asked: crate::cmd::now_unix(), job: None };
    Ok(json!({ "job": job }))
}

/// `review.runChecker`: leave a job for the connected checker, in place of one it hasn't taken yet.
pub(super) fn run_checker(s: &mut Session, v: &Value) -> CmdResult {
    let scope = p::str(v, "scope").unwrap_or("chapter");
    if !["paragraph", "chapter", "document"].contains(&scope) {
        return Err(CmdError::Params("`scope` is \"paragraph\", \"chapter\" or \"document\"".into()));
    }
    let Some(name) = s.connected_checker().map(str::to_string) else {
        return Err(CmdError::Failed("no checker is connected: start one, then try again".into()));
    };
    s.checker.job = Some(json!({"doc": s.document_id(), "scope": scope, "caret": super::pos_json(&s.sel.focus)}));
    Ok(json!({"sentTo": name}))
}
