//! LaTeX ↔ math tree (Word's LaTeX equation input and conversion).
//!
//! Input covers the commands people type in equations: `\frac`, `\sqrt[n]{}`, scripts, big
//! operators with limits, `\left…\middle…\right`, matrix and `cases`/`aligned` environments,
//! accents, `\overbrace`/`\underbrace`, `\text`/`\mathrm`/`\mathbf`/`\mathbb`…, function names,
//! spacing and every named symbol in [`crate::math_symbols`]. Unknown commands stay as text.

use crate::math::{
    Arg, ColJc, FracKind, MAX_DEPTH, MNode, MRun, MScr, MSty, ScriptKind, WRAP_DEPTH, any_too_deep, is_nary_char, math_class, merge_runs, too_deep,
};
use crate::math_linear::{FUNCTION_NAMES, map_args};
use crate::math_symbols::{name_of, symbol};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tok<'a> {
    Cmd(&'a str),
    Open,
    Close,
    Sup,
    Sub,
    Amp,
    Row,
    Ch(char),
}

/// Maximum characters read from a single LaTeX input.
///
/// Bounds AST allocation, optional-argument buffering, and worst-case parsing work on
/// hostile or untrusted inputs (e.g. `equation.set`, `insert.equation`, `equation.convert`),
/// matching [`crate::math_linear::parse`]'s 20,000-character limit.
pub(crate) const MAX_LATEX_CHARS: usize = 20_000;

/// Commands whose `{…}` argument is text, where spaces are part of the content.
const TEXT_COMMANDS: &[&str] = &["text", "textrm", "mbox", "textnormal", "textbf", "textit"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextMode {
    Math,
    /// A text command was just read; its `{` starts text, where spaces count (#448).
    ExpectTextGroup,
    /// Inside a text argument at the given nested brace depth.
    InText {
        depth: u32,
    },
}

struct Tokenizer<'a> {
    rest: &'a str,
    remaining: usize,
    text_mode: TextMode,
    last_was_space: bool,
}

impl<'a> Tokenizer<'a> {
    fn new(s: &'a str) -> Self {
        Self { rest: s, remaining: MAX_LATEX_CHARS, text_mode: TextMode::Math, last_was_space: false }
    }

    fn is_truncated(&self) -> bool {
        self.remaining == 0 && !self.rest.is_empty()
    }

    fn next_char_slice(&mut self) -> Option<(char, &'a str)> {
        if self.remaining == 0 {
            return None;
        }
        let c = self.rest.chars().next()?;
        let (slice, tail) = self.rest.split_at_checked(c.len_utf8())?;
        self.rest = tail;
        self.remaining -= 1;
        Some((c, slice))
    }

    fn take_ascii_word(&mut self) -> &'a str {
        let len = self.rest.bytes().take(self.remaining).take_while(u8::is_ascii_alphabetic).count();
        let Some((word, tail)) = self.rest.split_at_checked(len) else { return "" };
        self.rest = tail;
        self.remaining -= len;
        word
    }

    fn next_escape(&mut self) -> Option<Tok<'a>> {
        let name = self.take_ascii_word();
        if name.is_empty() {
            return match self.next_char_slice() {
                Some(('\\', _)) => Some(Tok::Row),
                Some((_, sym)) => Some(Tok::Cmd(sym)),
                None => None,
            };
        }
        if !matches!(self.text_mode, TextMode::InText { .. }) && TEXT_COMMANDS.contains(&name) {
            self.text_mode = TextMode::ExpectTextGroup;
        }
        Some(Tok::Cmd(name))
    }
}

impl<'a> Iterator for Tokenizer<'a> {
    type Item = Tok<'a>;

    fn next(&mut self) -> Option<Tok<'a>> {
        while let Some((c, _)) = self.next_char_slice() {
            if matches!(self.text_mode, TextMode::InText { .. }) && matches!(c, ' ' | '\t' | '\n' | '\r') {
                // A run of white space is one space, as in LaTeX.
                if !self.last_was_space {
                    self.last_was_space = true;
                    return Some(Tok::Ch(' '));
                }
                continue;
            }
            let prev_mode = self.text_mode;
            if prev_mode == TextMode::ExpectTextGroup {
                self.text_mode = TextMode::Math;
            }
            let tok = match c {
                '\\' => match self.next_escape() {
                    Some(t) => t,
                    None => continue,
                },
                '{' => {
                    self.text_mode = match prev_mode {
                        TextMode::InText { depth } => TextMode::InText { depth: depth.saturating_add(1) },
                        TextMode::ExpectTextGroup => TextMode::InText { depth: 0 },
                        TextMode::Math => TextMode::Math,
                    };
                    Tok::Open
                }
                '}' => {
                    self.text_mode = match prev_mode {
                        TextMode::InText { depth } if depth > 0 => TextMode::InText { depth: depth - 1 },
                        _ => TextMode::Math,
                    };
                    Tok::Close
                }
                '^' => Tok::Sup,
                '_' => Tok::Sub,
                '&' => Tok::Amp,
                // White space between a text command and its `{` doesn't end the wait.
                ' ' | '\t' | '\n' | '\r' => {
                    self.text_mode = prev_mode;
                    continue;
                }
                '~' => Tok::Ch('\u{A0}'),
                c => Tok::Ch(c),
            };
            self.last_was_space = false;
            return Some(tok);
        }
        None
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (0, Some(self.remaining.min(self.rest.len())))
    }
}

impl std::iter::FusedIterator for Tokenizer<'_> {}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
enum LegacyTok {
    Cmd(String),
    Open,
    Close,
    Sup,
    Sub,
    Amp,
    Row,
    Ch(char),
}

#[cfg(test)]
impl Tok<'_> {
    fn into_legacy(self) -> LegacyTok {
        match self {
            Self::Cmd(s) => LegacyTok::Cmd(s.to_string()),
            Self::Open => LegacyTok::Open,
            Self::Close => LegacyTok::Close,
            Self::Sup => LegacyTok::Sup,
            Self::Sub => LegacyTok::Sub,
            Self::Amp => LegacyTok::Amp,
            Self::Row => LegacyTok::Row,
            Self::Ch(c) => LegacyTok::Ch(c),
        }
    }
}

#[cfg(test)]
fn tokenize_legacy(s: &str) -> Vec<LegacyTok> {
    let cs: Vec<char> = s.chars().take(MAX_LATEX_CHARS).collect();
    let mut out = Vec::new();
    let mut i = 0;
    // A text command was just read: its `{` starts text, where spaces count (#448).
    let mut text_next = false;
    // Brace depth inside a text argument.
    let mut text_depth: Option<u32> = None;
    while let Some(&c) = cs.get(i) {
        i += 1;
        if text_depth.is_some() && matches!(c, ' ' | '\t' | '\n' | '\r') {
            // A run of white space is one space, as in LaTeX.
            if out.last() != Some(&LegacyTok::Ch(' ')) {
                out.push(LegacyTok::Ch(' '));
            }
            continue;
        }
        let was_text_next = std::mem::take(&mut text_next);
        match c {
            '\\' => {
                let start = i;
                while cs.get(i).is_some_and(char::is_ascii_alphabetic) {
                    i += 1;
                }
                if i == start {
                    match cs.get(i) {
                        Some('\\') => {
                            i += 1;
                            out.push(LegacyTok::Row);
                        }
                        Some(&c) => {
                            i += 1;
                            out.push(LegacyTok::Cmd(c.to_string()));
                        }
                        None => {}
                    }
                } else {
                    let name: String = cs.get(start..i).unwrap_or(&[]).iter().collect();
                    text_next = text_depth.is_none() && TEXT_COMMANDS.contains(&name.as_str());
                    out.push(LegacyTok::Cmd(name));
                }
            }
            '{' => {
                text_depth = match text_depth {
                    Some(d) => Some(d.saturating_add(1)),
                    None if was_text_next => Some(0),
                    None => None,
                };
                out.push(LegacyTok::Open);
            }
            '}' => {
                text_depth = match text_depth {
                    Some(0) | None => None,
                    Some(d) => Some(d.saturating_sub(1)),
                };
                out.push(LegacyTok::Close);
            }
            '^' => out.push(LegacyTok::Sup),
            '_' => out.push(LegacyTok::Sub),
            '&' => out.push(LegacyTok::Amp),
            // White space between a text command and its `{` doesn't end the wait.
            ' ' | '\t' | '\n' | '\r' => text_next = was_text_next,
            '~' => out.push(LegacyTok::Ch('\u{A0}')),
            c => out.push(LegacyTok::Ch(c)),
        }
    }
    out
}

/// Parse LaTeX math into nodes. Never fails.
pub fn parse_latex(s: &str) -> Arg {
    let mut p = Lp::new(TokenSource::Live(Tokenizer::new(s)), 0);
    let out = parse_rest(&mut p);
    if out.iter().any(|n| matches!(n, MNode::Run(r) if !r.nor && r.text.contains('#'))) {
        return vec![MNode::EqArr { rows: vec![out] }];
    }
    out
}

fn parse_rest(p: &mut Lp<'_>) -> Arg {
    let mut out = Vec::new();
    while p.peek().is_some() {
        out.extend(p.seq(false));
        // A stray `}` or `&`/`\\` at the top level.
        if p.next() == Some(Tok::Amp) {
            out.push(run("&"));
        }
    }
    merge_runs(out)
}

/// A postfix LaTeX operator typed directly after an already-built node.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Postfix {
    Sup(Arg),
    Sub(Arg),
    Limits(crate::math::LimLoc),
}

/// Whether unescaped `{` and `}` tokens in `s` are balanced (never closing an unopened group
/// and leaving no group open). Escaped `\{` and `\}` are commands, not group braces.
/// Returns `false` if `s` exceeds [`MAX_LATEX_CHARS`].
pub(crate) fn has_balanced_braces(s: &str) -> bool {
    let mut depth: usize = 0;
    let mut toks = Tokenizer::new(s);
    for tok in toks.by_ref() {
        match tok {
            Tok::Open => depth = depth.saturating_add(1),
            Tok::Close => {
                let Some(d) = depth.checked_sub(1) else { return false };
                depth = d;
            }
            _ => {}
        }
    }
    depth == 0 && !toks.is_truncated()
}

/// Parse LaTeX math typed right after an already-built node: leading postfix operators (`^`,
/// `_`, `\limits`, `\nolimits`) are returned separately so the caller can style newly typed
/// arguments before attaching them to the preceding node without re-parsing it.
pub(crate) fn parse_latex_after(s: &str) -> (Vec<Postfix>, Arg) {
    let mut p = Lp::new(TokenSource::Live(Tokenizer::new(s)), 0);
    let mut ops = Vec::new();
    while let Some(tok) = p.peek() {
        match tok {
            Tok::Sup => {
                p.next();
                ops.push(Postfix::Sup(merge_runs(p.arg())));
            }
            Tok::Sub => {
                p.next();
                ops.push(Postfix::Sub(merge_runs(p.arg())));
            }
            Tok::Cmd("limits") => {
                p.next();
                ops.push(Postfix::Limits(crate::math::LimLoc::UndOvr));
            }
            Tok::Cmd("nolimits") => {
                p.next();
                ops.push(Postfix::Limits(crate::math::LimLoc::SubSup));
            }
            Tok::Cmd("displaystyle" | "textstyle") => {
                p.next();
            }
            _ => break,
        }
    }
    (ops, parse_rest(&mut p))
}

/// Attach leading postfix operators to `prev`, then append `rest` (folding `rest` into an
/// empty n-ary operator's operand just as [`parse_latex`] does).
pub(crate) fn apply_postfix(prev: MNode, ops: Vec<Postfix>, rest: Arg) -> Arg {
    let mut out = vec![prev];
    for op in ops {
        match op {
            Postfix::Sup(s) | Postfix::Sub(s) if out.last().is_some_and(too_deep) => {
                out.extend(s);
            }
            Postfix::Sup(s) => {
                let base = out.pop();
                out.push(script(base, true, s));
            }
            Postfix::Sub(s) => {
                let base = out.pop();
                out.push(script(base, false, s));
            }
            Postfix::Limits(loc) => {
                if let Some(MNode::Nary { lim_loc, .. }) = out.last_mut() {
                    *lim_loc = Some(loc);
                }
            }
        }
    }
    let take_operand = matches!(out.last(), Some(MNode::Nary { e, .. }) if e.is_empty());
    if take_operand {
        out.extend(split_nary_stops(rest));
        return merge_runs(nary_operands(out, 0));
    }
    out.extend(rest);
    merge_runs(out)
}

fn run(t: &str) -> MNode {
    MNode::Run(MRun::new(t))
}

fn nary(chr: char) -> MNode {
    MNode::Nary { chr, lim_loc: None, grow: false, sub_hide: true, sup_hide: true, sub: Vec::new(), sup: Vec::new(), e: Vec::new() }
}

enum TokenSource<'a> {
    Live(Tokenizer<'a>),
    Buffered(std::vec::IntoIter<Tok<'a>>),
}

impl<'a> Iterator for TokenSource<'a> {
    type Item = Tok<'a>;

    fn next(&mut self) -> Option<Tok<'a>> {
        match self {
            Self::Live(t) => t.next(),
            Self::Buffered(b) => b.next(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Live(t) => t.size_hint(),
            Self::Buffered(b) => b.size_hint(),
        }
    }
}

impl std::iter::FusedIterator for TokenSource<'_> {}

struct Lp<'a> {
    tokens: std::iter::Peekable<TokenSource<'a>>,
    depth: usize,
    exhausted: bool,
}

impl<'a> Lp<'a> {
    fn new(source: TokenSource<'a>, depth: usize) -> Self {
        Self { tokens: source.peekable(), depth, exhausted: false }
    }

    fn peek(&mut self) -> Option<Tok<'a>> {
        if self.exhausted { None } else { self.tokens.peek().copied() }
    }

    fn next(&mut self) -> Option<Tok<'a>> {
        if self.exhausted { None } else { self.tokens.next() }
    }

    fn exhaust(&mut self) {
        self.exhausted = true;
    }

    /// A sequence up to `}` (in a group), `&`, `\\`, `\right`, `\middle` or `\end`.
    fn seq(&mut self, in_group: bool) -> Arg {
        self.depth += 1;
        let mut out: Arg = Vec::new();
        if self.depth > MAX_DEPTH {
            self.exhaust();
            self.depth -= 1;
            return out;
        }
        while let Some(tok) = self.peek() {
            match tok {
                Tok::Close if in_group => break,
                Tok::Close | Tok::Amp | Tok::Row => break,
                Tok::Cmd("right" | "middle" | "end") => break,
                Tok::Sup | Tok::Sub => {
                    self.next();
                    let s = self.arg();
                    if out.last().is_some_and(too_deep) {
                        // Too deep to wrap (`x^1^1^1…`): the operator is dropped, the script kept.
                        out.extend(s);
                    } else {
                        let base = out.pop();
                        out.push(script(base, tok == Tok::Sup, s));
                    }
                }
                Tok::Cmd(c @ ("limits" | "nolimits" | "displaystyle" | "textstyle")) => {
                    self.next();
                    if c == "nolimits"
                        && let Some(MNode::Nary { lim_loc, .. }) = out.last_mut()
                    {
                        *lim_loc = Some(crate::math::LimLoc::SubSup);
                    }
                    if c == "limits"
                        && let Some(MNode::Nary { lim_loc, .. }) = out.last_mut()
                    {
                        *lim_loc = Some(crate::math::LimLoc::UndOvr);
                    }
                }
                _ => {
                    let a = self.atom();
                    out.extend(a);
                }
            }
        }
        self.depth -= 1;
        // Big operators take the following term as their operand.
        nary_operands(out, self.depth)
    }

    /// A command argument: a `{group}` or one token.
    fn arg(&mut self) -> Arg {
        match self.peek() {
            Some(Tok::Open) => {
                self.next();
                let g = self.seq(true);
                if self.peek() == Some(Tok::Close) {
                    self.next();
                }
                g
            }
            Some(_) => self.atom(),
            None => Vec::new(),
        }
    }

    /// `[optional]` argument.
    fn opt(&mut self) -> Option<Arg> {
        if self.peek() != Some(Tok::Ch('[')) {
            return None;
        }
        self.next();
        let mut toks = Vec::new();
        let mut level = 0i32;
        while let Some(t) = self.next() {
            match t {
                Tok::Ch(']') if level == 0 => break,
                Tok::Open => level += 1,
                Tok::Close => level -= 1,
                _ => {}
            }
            toks.push(t);
        }
        let mut p = Lp::new(TokenSource::Buffered(toks.into_iter()), self.depth);
        Some(p.seq(false))
    }

    /// The text of a `{…}` argument, verbatim.
    fn raw_arg(&mut self) -> String {
        let mut s = String::new();
        if self.peek() != Some(Tok::Open) {
            if let Some(Tok::Ch(c)) = self.peek() {
                self.next();
                s.push(c);
            }
            return s;
        }
        self.next();
        let mut level = 0i32;
        // The previous token was a control word (`\backslash{}`: the empty braces end its name).
        let mut after_word = false;
        while let Some(t) = self.next() {
            let was_word = std::mem::replace(&mut after_word, matches!(t, Tok::Cmd(c) if c.chars().all(|c| c.is_ascii_alphabetic())));
            match t {
                Tok::Close if level == 0 => break,
                Tok::Open if was_word && self.peek() == Some(Tok::Close) => {
                    self.next();
                }
                Tok::Open => {
                    level += 1;
                    s.push('{');
                }
                Tok::Close => {
                    level -= 1;
                    s.push('}');
                }
                Tok::Ch(c) => s.push(c),
                Tok::Cmd(c) => {
                    if c.chars().all(|c| c.is_ascii_alphabetic()) {
                        match symbol(c) {
                            Some(sym) => s.push(sym),
                            None => s.push_str(c),
                        }
                    } else {
                        s.push_str(c);
                    }
                    if c == " " {
                        s.push(' ');
                    }
                }
                Tok::Sup => s.push('^'),
                Tok::Sub => s.push('_'),
                Tok::Amp => s.push('&'),
                Tok::Row => s.push('\n'),
            }
        }
        s
    }

    /// A delimiter after `\left`, `\right`, `\middle`, `\big…`.
    fn delim(&mut self) -> Option<char> {
        let t = self.next()?;
        match t {
            Tok::Ch('.') => None,
            Tok::Ch(c) => Some(c),
            Tok::Cmd(c) => match c {
                "{" => Some('{'),
                "}" => Some('}'),
                "|" => Some('‖'),
                other => symbol(other),
            },
            _ => None,
        }
    }

    fn atom(&mut self) -> Arg {
        if self.depth > MAX_DEPTH {
            self.exhaust();
            return Vec::new();
        }
        self.depth += 1;
        let out = self.atom_inner();
        self.depth -= 1;
        out
    }

    fn atom_inner(&mut self) -> Arg {
        let Some(t) = self.next() else { return Vec::new() };
        match t {
            Tok::Open => {
                let g = self.seq(true);
                if self.peek() == Some(Tok::Close) {
                    self.next();
                }
                g
            }
            Tok::Ch(c) if is_nary_char(c) => vec![nary(c)],
            Tok::Ch(c) => vec![run(&c.to_string())],
            Tok::Close | Tok::Amp | Tok::Row | Tok::Sup | Tok::Sub => Vec::new(),
            Tok::Cmd(c) => self.command(c),
        }
    }

    fn command(&mut self, c: &str) -> Arg {
        let styled = |a: Arg, sty: Option<MSty>, scr: MScr, nor: bool| -> Arg { restyle(a, sty, scr, nor) };
        let one = |n: MNode| vec![n];
        match c {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let num = self.arg();
                let den = self.arg();
                one(MNode::Frac { kind: FracKind::Bar, num, den })
            }
            "genfrac" => {
                let beg = delim_arg(&self.arg());
                let end = delim_arg(&self.arg());
                let thickness = self.arg();
                let _style = self.arg();
                let num = self.arg();
                let den = self.arg();
                let kind = if is_zero_length(&thickness) { FracKind::NoBar } else { FracKind::Bar };
                let frac = MNode::Frac { kind, num, den };
                if beg.is_none() && end.is_none() {
                    one(frac)
                } else {
                    one(MNode::Delim { beg, end, sep: None, grow: true, shp_match: false, elems: vec![vec![frac]] })
                }
            }
            "binom" | "dbinom" | "tbinom" => {
                let n = self.arg();
                let k = self.arg();
                one(MNode::Delim {
                    beg: Some('('),
                    end: Some(')'),
                    sep: None,
                    grow: true,
                    shp_match: false,
                    elems: vec![vec![MNode::Frac { kind: FracKind::NoBar, num: n, den: k }]],
                })
            }
            "sqrt" => {
                let deg = self.opt().unwrap_or_default();
                let e = self.arg();
                one(MNode::Rad { deg_hide: deg.is_empty(), deg, e })
            }
            "left" => {
                let beg = self.delim();
                let mut elems = vec![self.seq(false)];
                let mut sep = None;
                let mut end = None;
                while let Some(Tok::Cmd(k)) = self.peek() {
                    self.next();
                    if k == "middle" {
                        sep = self.delim().or(Some('|'));
                        elems.push(self.seq(false));
                    } else {
                        if k == "right" {
                            end = self.delim();
                        }
                        break;
                    }
                }
                one(MNode::Delim { beg, end, sep, grow: true, shp_match: false, elems })
            }
            "bigl" | "Bigl" | "biggl" | "Biggl" | "bigr" | "Bigr" | "biggr" | "Biggr" | "big" | "Big" | "bigg" | "Bigg" => {
                self.delim().map(|d| vec![run(&d.to_string())]).unwrap_or_default()
            }
            "begin" => {
                let env = self.raw_arg();
                self.environment(env.trim())
            }
            "text" | "textrm" | "mbox" | "textnormal" => {
                let t = self.raw_arg();
                one(MNode::Run(MRun { text: t, nor: true, sty: Some(MSty::Plain), ..Default::default() }))
            }
            "textbf" => {
                let t = self.raw_arg();
                one(MNode::Run(MRun { text: t, nor: true, sty: Some(MSty::Bold), ..Default::default() }))
            }
            "textit" => {
                let t = self.raw_arg();
                one(MNode::Run(MRun { text: t, nor: true, sty: Some(MSty::Italic), ..Default::default() }))
            }
            "operatorname" => {
                let starred = self.peek() == Some(Tok::Ch('*'));
                if starred {
                    self.next();
                }
                let t = self.raw_arg();
                let name = vec![MNode::Run(MRun::plain(t))];
                if starred && self.peek() == Some(Tok::Sub) {
                    self.next();
                    let lim = self.arg();
                    vec![MNode::Lim { upper: false, e: name, lim }]
                } else {
                    self.apply(name)
                }
            }
            "tag" => {
                let starred = self.peek() == Some(Tok::Ch('*'));
                if starred {
                    self.next();
                }
                let t = self.raw_arg();
                let num_str = if starred { format!("#{t}") } else { format!("# ({t})") };
                let mut r = MRun::new(num_str);
                r.lit = false;
                vec![MNode::Run(r)]
            }
            "mathrm" | "rm" => {
                let a = self.arg();
                styled(a, Some(MSty::Plain), MScr::Roman, false)
            }
            "mathbf" | "bf" => {
                let a = self.arg();
                styled(a, Some(MSty::Bold), MScr::Roman, false)
            }
            "mathit" => {
                let a = self.arg();
                styled(a, Some(MSty::Italic), MScr::Roman, false)
            }
            "boldsymbol" | "bm" => {
                let a = self.arg();
                styled(a, Some(MSty::BoldItalic), MScr::Roman, false)
            }
            "mathbb" => {
                let a = self.arg();
                styled(a, None, MScr::DoubleStruck, false)
            }
            "mathcal" | "mathscr" => {
                let a = self.arg();
                styled(a, None, MScr::Script, false)
            }
            "mathfrak" => {
                let a = self.arg();
                styled(a, None, MScr::Fraktur, false)
            }
            "mathsf" => {
                let a = self.arg();
                styled(a, None, MScr::SansSerif, false)
            }
            "mathtt" => {
                let a = self.arg();
                styled(a, None, MScr::Monospace, false)
            }
            "overline" => one(MNode::Bar { top: true, e: self.arg() }),
            "underline" => one(MNode::Bar { top: false, e: self.arg() }),
            "boxed" | "fbox" => one(MNode::BorderBox { hide: [false; 4], strike: [false; 4], e: self.arg() }),
            "phantom" => one(MNode::Phant { show: false, zero_wid: false, zero_asc: false, zero_desc: false, e: self.arg() }),
            "overbrace" | "underbrace" | "overparen" | "underparen" | "overbracket" | "underbracket" => {
                let top = c.starts_with("over");
                let chr = match c {
                    "overbrace" => '⏞',
                    "underbrace" => '⏟',
                    "overparen" => '⏜',
                    "underparen" => '⏝',
                    "overbracket" => '⎴',
                    _ => '⎵',
                };
                let e = self.arg();
                let g = MNode::GroupChr { chr, top, e };
                let want = if top { Tok::Sup } else { Tok::Sub };
                if self.peek() == Some(want) {
                    self.next();
                    let lim = self.arg();
                    one(MNode::Lim { upper: top, e: vec![g], lim })
                } else {
                    one(g)
                }
            }
            "stackrel" | "overset" => {
                let over = self.arg();
                let base = self.arg();
                one(MNode::Lim { upper: true, e: base, lim: over })
            }
            "underset" => {
                let under = self.arg();
                let base = self.arg();
                one(MNode::Lim { upper: false, e: base, lim: under })
            }
            "hat" | "widehat" | "tilde" | "widetilde" | "dot" | "ddot" | "dddot" | "check" | "breve" | "acute" | "grave" | "vec" | "bar"
            | "overrightarrow" | "overleftarrow" | "overleftrightarrow" | "mathring" => {
                let chr = match c {
                    "hat" | "widehat" => '\u{302}',
                    "tilde" | "widetilde" => '\u{303}',
                    "dot" => '\u{307}',
                    "ddot" => '\u{308}',
                    "dddot" => '\u{20DB}',
                    "check" => '\u{30C}',
                    "breve" => '\u{306}',
                    "acute" => '\u{301}',
                    "grave" => '\u{300}',
                    "bar" => '\u{305}',
                    "overleftarrow" => '\u{20D6}',
                    "overleftrightarrow" => '\u{20E1}',
                    "mathring" => '\u{30A}',
                    _ => '\u{20D7}',
                };
                one(MNode::Acc { chr, e: self.arg() })
            }
            "," | "thinspace" => vec![run("\u{2009}")],
            ":" | ">" | "medspace" => vec![run("\u{205F}")],
            ";" | "thickspace" => vec![run("\u{2005}")],
            "!" | "negthinspace" => Vec::new(),
            "qquad" => vec![run("\u{2003}\u{2003}")],
            "{" | "}" | "%" | "$" | "#" | "&" | "_" | " " => {
                // Escaped characters (`#` must not number the equation; `_`, `{` and `}` must not
                // rebuild as subscripts or groups; `\ ` must survive whitespace normalization).
                let mut r = MRun::new(c);
                r.lit = matches!(c, "#" | "_" | "{" | "}" | " ");
                vec![MNode::Run(r)]
            }
            "|" => vec![run("‖")],
            name if FUNCTION_NAMES.contains(&name) => {
                let plain = vec![MNode::Run(MRun::plain(name))];
                let limits = matches!(name, "lim" | "liminf" | "limsup" | "max" | "min" | "sup" | "inf" | "det" | "gcd" | "Pr");
                let named = if limits && self.peek() == Some(Tok::Sub) {
                    self.next();
                    let lim = self.arg();
                    vec![MNode::Lim { upper: false, e: plain, lim }]
                } else if let Some(t @ (Tok::Sup | Tok::Sub)) = self.peek() {
                    self.next();
                    let s = self.arg();
                    vec![script(Some(MNode::Run(MRun::plain(name))), t == Tok::Sup, s)]
                } else {
                    plain
                };
                self.apply(named)
            }
            name => match symbol(name) {
                Some(ch) if is_nary_char(ch) => vec![nary(ch)],
                Some(ch) => vec![run(&ch.to_string())],
                None => vec![run(&format!("\\{name}"))],
            },
        }
    }

    /// A function name applied to the next atom (with its scripts).
    fn apply(&mut self, name: Arg) -> Arg {
        let mut e = self.atom();
        while let Some(t @ (Tok::Sup | Tok::Sub)) = self.peek() {
            self.next();
            let s = self.arg();
            if any_too_deep(&e) {
                e.extend(s);
                continue;
            }
            let base = if e.len() == 1 { e.pop() } else { Some(group(std::mem::take(&mut e))) };
            e.push(script(base, t == Tok::Sup, s));
        }
        if e.is_empty() {
            return name;
        }
        vec![MNode::Func { name, e }]
    }

    fn environment(&mut self, env: &str) -> Arg {
        let base = env.trim_end_matches('*');
        let mut col_jc = Vec::new();
        if base == "array" || base == "tabular" {
            let _ = self.opt();
            let spec = self.raw_arg();
            for ch in spec.chars() {
                match ch {
                    'l' | 'L' => col_jc.push(ColJc::Left),
                    'r' | 'R' => col_jc.push(ColJc::Right),
                    'c' | 'C' => col_jc.push(ColJc::Center),
                    _ => {}
                }
            }
        } else if base == "aligned" {
            let _ = self.opt();
        }
        // Rows of `&`-separated cells up to `\end{…}`.
        let mut rows: Vec<Vec<Arg>> = vec![vec![]];
        loop {
            let cell = self.seq(false);
            if let Some(r) = rows.last_mut() {
                r.push(cell);
            }
            match self.next() {
                Some(Tok::Row) => rows.push(vec![]),
                Some(Tok::Cmd("end")) => {
                    let _ = self.raw_arg();
                    break;
                }
                Some(_) => {}
                None => break,
            }
        }
        // A trailing `\\` leaves an empty last row.
        if rows.len() > 1 && rows.last().is_some_and(|r| r.iter().all(|c| c.is_empty())) {
            rows.pop();
        }
        let delims = match base {
            "pmatrix" => Some((Some('('), Some(')'))),
            "bmatrix" => Some((Some('['), Some(']'))),
            "Bmatrix" => Some((Some('{'), Some('}'))),
            "vmatrix" => Some((Some('|'), Some('|'))),
            "Vmatrix" => Some((Some('‖'), Some('‖'))),
            _ => None,
        };
        let wrap = |inner: MNode, beg: Option<char>, end: Option<char>| MNode::Delim {
            beg,
            end,
            sep: None,
            grow: true,
            shp_match: false,
            elems: vec![vec![inner]],
        };
        match base {
            "matrix" | "pmatrix" | "bmatrix" | "Bmatrix" | "vmatrix" | "Vmatrix" | "smallmatrix" | "array" | "tabular" => {
                let m = MNode::Matrix { rows, col_jc };
                match delims {
                    Some((b, e)) => vec![wrap(m, b, e)],
                    None => vec![m],
                }
            }
            "cases" | "dcases" => {
                let eq = MNode::EqArr { rows: rows.into_iter().map(join_cells).collect() };
                vec![wrap(eq, Some('{'), None)]
            }
            "rcases" => {
                let eq = MNode::EqArr { rows: rows.into_iter().map(join_cells).collect() };
                vec![wrap(eq, None, Some('}'))]
            }
            _ => vec![MNode::EqArr { rows: rows.into_iter().map(join_cells).collect() }],
        }
    }
}

/// Cells of an aligned row joined with `&` alignment marks.
fn join_cells(cells: Vec<Arg>) -> Arg {
    let mut out = Vec::new();
    for (i, c) in cells.into_iter().enumerate() {
        if i > 0 {
            out.push(run("&"));
        }
        out.extend(c);
    }
    merge_runs(out)
}

fn group(a: Arg) -> MNode {
    MNode::Delim { beg: None, end: None, sep: None, grow: true, shp_match: false, elems: vec![a] }
}

fn script(base: Option<MNode>, sup: bool, s: Arg) -> MNode {
    match base {
        Some(MNode::Nary { chr, lim_loc, grow, sub_hide, sup_hide, sub, sup: sp, e }) if e.is_empty() => {
            if sup {
                MNode::Nary { chr, lim_loc, grow, sub_hide, sup_hide: false, sub, sup: s, e }
            } else {
                MNode::Nary { chr, lim_loc, grow, sub_hide: false, sup_hide, sub: s, sup: sp, e }
            }
        }
        Some(MNode::Script { kind: ScriptKind::Sub, base, sub, .. }) if sup => MNode::Script { kind: ScriptKind::SubSup, base, sub, sup: s },
        Some(MNode::Script { kind: ScriptKind::Sup, base, sup: sp, .. }) if !sup => MNode::Script { kind: ScriptKind::SubSup, base, sub: s, sup: sp },
        b => {
            let base = b.map(|b| vec![b]).unwrap_or_default();
            if sup {
                MNode::Script { kind: ScriptKind::Sup, base, sub: Vec::new(), sup: s }
            } else {
                MNode::Script { kind: ScriptKind::Sub, base, sub: s, sup: Vec::new() }
            }
        }
    }
}

fn is_nary_stop(c: char) -> bool {
    matches!(math_class(c), crate::math::MClass::Rel | crate::math::MClass::Bin | crate::math::MClass::Punct) || c == '&'
}

/// Split plain math runs at their first operator boundary so [`nary_operands`] stops at `+`,
/// `=`, `,` or `&` even after `rest` has been merged by [`parse_rest`] or bold restyling.
fn split_nary_stops(a: Arg) -> Arg {
    let mut out = Vec::with_capacity(a.len());
    for n in a {
        match n {
            MNode::Run(mut r) if !r.nor && !r.lit => {
                if let Some((byte, _)) = r.text.char_indices().find(|&(b, c)| b > 0 && is_nary_stop(c)) {
                    let tail = r.text.split_off(byte);
                    let mut rest_run = r.clone();
                    rest_run.text = tail;
                    rest_run.brk = None;
                    out.push(MNode::Run(r));
                    out.push(MNode::Run(rest_run));
                } else {
                    out.push(MNode::Run(r));
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Big operators without an operand take the atoms after them up to a relation or binary operator.
/// `depth` is how deep the operators already sit; past [`WRAP_DEPTH`] they stay without operand
/// (`\sum\sum\sum…` must not nest once per operator).
fn nary_operands(a: Arg, depth: usize) -> Arg {
    let mut out: Arg = Vec::with_capacity(a.len());
    let mut it = a.into_iter().peekable();
    while let Some(n) = it.next() {
        match n {
            MNode::Nary { chr, lim_loc, grow, sub_hide, sup_hide, sub, sup, e } if e.is_empty() && depth < WRAP_DEPTH => {
                let mut body = Vec::new();
                while let Some(next) = it.peek() {
                    let stop = match next {
                        MNode::Run(r) => r.text.chars().next().is_some_and(is_nary_stop),
                        _ => false,
                    };
                    if stop {
                        break;
                    }
                    if let Some(x) = it.next() {
                        body.push(x);
                    }
                }
                let body = merge_runs(nary_operands(body, depth + 1));
                if any_too_deep(&body) {
                    // No room to wrap the operand: it follows the operator.
                    out.push(MNode::Nary { chr, lim_loc, grow, sub_hide, sup_hide, sub, sup, e });
                    out.extend(body);
                } else {
                    out.push(MNode::Nary { chr, lim_loc, grow, sub_hide, sup_hide, sub, sup, e: body });
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Set a style on every run inside.
fn restyle(a: Arg, sty: Option<MSty>, scr: MScr, nor: bool) -> Arg {
    a.into_iter()
        .map(|n| match n {
            MNode::Run(mut r) => {
                if sty.is_some() {
                    r.sty = sty;
                }
                if scr != MScr::Roman {
                    r.scr = scr;
                }
                r.nor |= nor;
                MNode::Run(r)
            }
            other => map_args(other, &|a| restyle(a, sty, scr, nor)),
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Out.

/// The equation as LaTeX.
pub fn to_latex(nodes: &[MNode]) -> String {
    let mut s = String::new();
    arg(nodes, &mut s, 0);
    s.trim().to_string()
}

fn arg(a: &[MNode], s: &mut String, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    for n in a {
        node(n, s, depth + 1);
    }
}

fn braced(a: &[MNode], s: &mut String, depth: usize) {
    s.push('{');
    arg(a, s, depth);
    s.push('}');
}

fn chars(text: &str, s: &mut String) {
    for c in text.chars() {
        match c {
            '{' | '}' | '%' | '$' | '#' | '&' | '_' => {
                s.push('\\');
                s.push(c);
            }
            '\\' => s.push_str("\\backslash "),
            '−' => s.push('-'),
            c if c.is_ascii() => s.push(c),
            c => match name_of(c) {
                Some(n) if !matches!(n, "sqrt" | "matrix" | "of" | "above" | "below" | "box" | "rect") => {
                    s.push('\\');
                    s.push_str(n);
                    s.push(' ');
                }
                _ => s.push(c),
            },
        }
    }
}

/// Text inside `\text{…}`: only what LaTeX would read as markup is escaped.
fn text_chars(text: &str, s: &mut String) {
    for c in text.chars() {
        match c {
            '{' | '}' | '%' | '$' | '#' | '&' | '_' | '~' => {
                s.push('\\');
                s.push(c);
            }
            // `{}` ends the command name without adding a space (spaces count in text).
            '\\' => s.push_str("\\backslash{}"),
            c => s.push(c),
        }
    }
}

/// The delimiter of a `\genfrac` argument: one character, or none for `{}` and anything else.
fn delim_arg(a: &[MNode]) -> Option<char> {
    let [MNode::Run(r)] = a else { return None };
    let mut cs = r.text.chars();
    match (cs.next(), cs.next()) {
        (Some(c), None) if c != '.' => Some(c),
        _ => None,
    }
}

/// Whether a `\genfrac` thickness is a zero length such as `0pt`, `0.0pt` or `0 em`. An empty
/// thickness means the default rule and anything that is not a plain number and unit is not zero.
fn is_zero_length(a: &[MNode]) -> bool {
    let mut text = String::new();
    for n in a {
        let MNode::Run(r) = n else { return false };
        text.extend(r.text.chars().filter(|c| !c.is_whitespace() && !matches!(c, '\u{2009}' | '\u{205F}' | '\u{2005}')));
    }
    let number = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &text[number.len()..];
    !number.is_empty()
        && matches!(unit, "pt" | "em" | "ex" | "mm" | "cm" | "in" | "bp" | "pc" | "sp" | "mu")
        && number.parse::<f64>().is_ok_and(|v| v == 0.0)
}

fn delim_tex(c: Option<char>) -> String {
    match c {
        None => ".".into(),
        Some('{') => "\\{".into(),
        Some('}') => "\\}".into(),
        Some('‖') => "\\|".into(),
        Some(c) if c.is_ascii() => c.to_string(),
        Some(c) => name_of(c).map(|n| format!("\\{n} ")).unwrap_or_else(|| c.to_string()),
    }
}

fn group_chr_tex(chr: char, top: bool) -> &'static str {
    match chr {
        '⏜' => "\\overparen",
        '⏝' => "\\underparen",
        '⎴' => "\\overbracket",
        '⎵' => "\\underbracket",
        _ if top => "\\overbrace",
        _ => "\\underbrace",
    }
}

fn node(node: &MNode, output: &mut String, depth: usize) {
    match node {
        MNode::Run(run) => run_node(run, output),
        MNode::Frac { kind, num, den } => fraction_node(*kind, num, den, output, depth),
        MNode::Script { kind, base, sub, sup } => script_node(*kind, base, sub, sup, output, depth),
        MNode::Rad { deg, deg_hide, e } => radical_node(deg, *deg_hide, e, output, depth),
        MNode::Nary { .. } => nary_node(node, output, depth),
        MNode::Delim { beg, end, sep, elems, .. } => delimiter_node(*beg, *end, *sep, elems, output, depth),
        MNode::Func { name, e } => {
            arg(name, output, depth);
            braced(e, output, depth);
        }
        MNode::Lim { upper, e, lim } => limit_node(*upper, e, lim, output, depth),
        MNode::Acc { chr, e } => accent_node(*chr, e, output, depth),
        MNode::Bar { top, e } => {
            output.push_str(if *top { "\\overline" } else { "\\underline" });
            braced(e, output, depth);
        }
        MNode::BorderBox { e, .. } => {
            output.push_str("\\boxed");
            braced(e, output, depth);
        }
        MNode::Boxed { e } => braced(e, output, depth),
        MNode::GroupChr { chr, top, e } => {
            output.push_str(group_chr_tex(*chr, *top));
            braced(e, output, depth);
        }
        MNode::EqArr { rows } => equation_array_node(rows, output, depth),
        MNode::Matrix { rows, .. } => matrix_node(rows, output, depth),
        MNode::Phant { e, .. } => {
            output.push_str("\\phantom");
            braced(e, output, depth);
        }
    }
}

fn run_node(run: &MRun, output: &mut String) {
    let (open, close) = if run.nor {
        ("\\text{", "}")
    } else {
        match (run.sty, run.scr) {
            (_, MScr::DoubleStruck) => ("\\mathbb{", "}"),
            (_, MScr::Script) => ("\\mathcal{", "}"),
            (_, MScr::Fraktur) => ("\\mathfrak{", "}"),
            (_, MScr::SansSerif) => ("\\mathsf{", "}"),
            (_, MScr::Monospace) => ("\\mathtt{", "}"),
            (Some(MSty::Bold), _) => ("\\mathbf{", "}"),
            (Some(MSty::BoldItalic), _) => ("\\boldsymbol{", "}"),
            (Some(MSty::Plain), _) if run.text.chars().any(char::is_alphabetic) => {
                if FUNCTION_NAMES.contains(&run.text.as_str()) {
                    output.push('\\');
                    output.push_str(&run.text);
                    output.push(' ');
                    return;
                }
                ("\\mathrm{", "}")
            }
            _ => ("", ""),
        }
    };
    output.push_str(open);
    if run.nor {
        text_chars(&run.text, output)
    } else {
        chars(&run.text, output)
    }
    output.push_str(close);
}

fn fraction_node(kind: FracKind, numerator: &[MNode], denominator: &[MNode], output: &mut String, depth: usize) {
    match kind {
        FracKind::NoBar => {
            output.push_str("\\genfrac{}{}{0pt}{}");
            braced(numerator, output, depth);
            braced(denominator, output, depth);
        }
        FracKind::Linear | FracKind::Skewed => {
            braced(numerator, output, depth);
            output.push('/');
            braced(denominator, output, depth);
        }
        FracKind::Bar => {
            output.push_str("\\frac");
            braced(numerator, output, depth);
            braced(denominator, output, depth);
        }
    }
}

fn script_node(kind: ScriptKind, base: &[MNode], sub: &[MNode], sup: &[MNode], output: &mut String, depth: usize) {
    if kind == ScriptKind::Pre {
        output.push_str("{}_");
        braced(sub, output, depth);
        output.push('^');
        braced(sup, output, depth);
        braced(base, output, depth);
        return;
    }
    braced(base, output, depth);
    if matches!(kind, ScriptKind::Sub | ScriptKind::SubSup) {
        output.push('_');
        braced(sub, output, depth);
    }
    if matches!(kind, ScriptKind::Sup | ScriptKind::SubSup) {
        output.push('^');
        braced(sup, output, depth);
    }
}

fn radical_node(degree: &[MNode], degree_hidden: bool, expression: &[MNode], output: &mut String, depth: usize) {
    output.push_str("\\sqrt");
    if !degree_hidden && !degree.is_empty() {
        output.push('[');
        arg(degree, output, depth);
        output.push(']');
    }
    braced(expression, output, depth);
}

fn nary_node(node: &MNode, output: &mut String, depth: usize) {
    let MNode::Nary { chr, lim_loc, sub_hide, sup_hide, sub, sup, e, .. } = node else { return };
    match name_of(*chr) {
        Some(name) => {
            output.push('\\');
            output.push_str(name);
        }
        None => output.push(*chr),
    }
    match lim_loc {
        Some(crate::math::LimLoc::UndOvr) => output.push_str("\\limits"),
        Some(crate::math::LimLoc::SubSup) if !crate::math::is_integral(*chr) => output.push_str("\\nolimits"),
        _ => {}
    }
    if !sub_hide && !sub.is_empty() {
        output.push('_');
        braced(sub, output, depth);
    }
    if !sup_hide && !sup.is_empty() {
        output.push('^');
        braced(sup, output, depth);
    }
    output.push(' ');
    braced(e, output, depth);
}

fn delimiter_node(begin: Option<char>, end: Option<char>, separator: Option<char>, elements: &[Arg], output: &mut String, depth: usize) {
    output.push_str("\\left");
    output.push_str(&delim_tex(begin));
    let middle = separator.map(|c| format!("\\middle{}", delim_tex(Some(c)))).unwrap_or_else(|| "\\middle|".to_string());
    for (index, element) in elements.iter().enumerate() {
        if index > 0 {
            output.push_str(&middle);
        }
        arg(element, output, depth);
    }
    output.push_str("\\right");
    output.push_str(&delim_tex(end));
}

fn limit_node(upper: bool, expression: &[MNode], limit: &[MNode], output: &mut String, depth: usize) {
    let simple = matches!(expression, [MNode::Run(run)] if run.sty == Some(MSty::Plain) && FUNCTION_NAMES.contains(&run.text.as_str()));
    if simple && !upper {
        arg(expression, output, depth);
        output.push('_');
        braced(limit, output, depth);
    } else if let [MNode::GroupChr { chr, top, e: inner }] = expression {
        output.push_str(group_chr_tex(*chr, *top));
        braced(inner, output, depth);
        output.push(if upper { '^' } else { '_' });
        braced(limit, output, depth);
    } else {
        output.push_str(if upper { "\\overset" } else { "\\underset" });
        braced(limit, output, depth);
        braced(expression, output, depth);
    }
}

fn accent_node(character: char, expression: &[MNode], output: &mut String, depth: usize) {
    let command = match character {
        '\u{302}' => "hat",
        '\u{303}' => "tilde",
        '\u{307}' => "dot",
        '\u{308}' => "ddot",
        '\u{20DB}' => "dddot",
        '\u{30C}' => "check",
        '\u{306}' => "breve",
        '\u{301}' => "acute",
        '\u{300}' => "grave",
        '\u{305}' | '\u{AF}' => "bar",
        '\u{20D6}' => "overleftarrow",
        '\u{20E1}' => "overleftrightarrow",
        _ => "vec",
    };
    output.push('\\');
    output.push_str(command);
    braced(expression, output, depth);
}

fn equation_array_node(rows: &[Arg], output: &mut String, depth: usize) {
    if rows.len() == 1
        && let Some(row) = rows.first()
        && crate::math::has_number_mark(row)
    {
        arg(row, output, depth);
        return;
    }
    output.push_str("\\begin{aligned}");
    for (index, row) in rows.iter().enumerate() {
        if index > 0 {
            output.push_str("\\\\");
        }
        for child_node in row {
            match child_node {
                MNode::Run(run) if !run.lit && run.text.contains('&') => {
                    for (index, part) in run.text.split('&').enumerate() {
                        if index > 0 {
                            output.push('&');
                        }
                        let mut piece = run.clone();
                        piece.text = part.to_string();
                        run_node(&piece, output);
                    }
                }
                other => node(other, output, depth + 1),
            }
        }
    }
    output.push_str("\\end{aligned}");
}

fn matrix_node(rows: &[Vec<Arg>], output: &mut String, depth: usize) {
    output.push_str("\\begin{matrix}");
    for (row_index, row) in rows.iter().enumerate() {
        if row_index > 0 {
            output.push_str("\\\\");
        }
        for (column, cell) in row.iter().enumerate() {
            if column > 0 {
                output.push('&');
            }
            arg(cell, output, depth);
        }
    }
    output.push_str("\\end{matrix}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{LimLoc, MathJc};

    #[test]
    fn latex_structures() {
        let n = parse_latex(r"x=\frac{-b\pm\sqrt{b^2-4ac}}{2a}");
        assert_eq!(crate::math::to_linear(&n), "x=(-b±√(b^2-4ac))/2a");
        let n = parse_latex(r"\sum_{i=1}^{n} i^2 = \frac{n(n+1)(2n+1)}{6}");
        let MNode::Nary { chr, sub, sup, e, .. } = &n[0] else { panic!("{n:#?}") };
        assert_eq!((*chr, sub.len(), sup.len()), ('∑', 1, 1));
        assert!(matches!(e.first(), Some(MNode::Script { .. })), "{e:#?}");
        let n = parse_latex(r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}");
        assert!(
            matches!(&n[0], MNode::Delim { beg: Some('('), elems, .. } if matches!(elems[0][0], MNode::Matrix { ref rows, .. } if rows.len() == 2))
        );
        let n = parse_latex(r"f(x)=\begin{cases} x & x\ge 0\\ -x & x<0\end{cases}");
        assert!(n.iter().any(|m| matches!(m, MNode::Delim { beg: Some('{'), end: None, .. })), "{n:#?}");
        let n = parse_latex(r"\lim_{n\to\infty}\left(1+\frac{1}{n}\right)^n");
        assert!(matches!(&n[0], MNode::Func { .. }), "{n:#?}");
        let n = parse_latex(r"\mathbb{R}\hat{x}\text{ if }\overbrace{a+b}^{k}");
        assert!(matches!(&n[0], MNode::Run(r) if r.scr == MScr::DoubleStruck));
        let _ = (LimLoc::UndOvr, MathJc::Center);
    }

    #[test]
    fn latex_binom_round_trip() {
        let a = parse_latex(r"\binom{n}{k}");
        let l = to_latex(&a);
        assert_eq!(parse_latex(&l), a, "exported as {l}");
        let nobar = |n: &str, k: &str| MNode::Frac { kind: FracKind::NoBar, num: parse_latex(n), den: parse_latex(k) };
        let b = parse_latex(r"\genfrac{}{}{0pt}{}{n}{k}");
        assert_eq!(b, vec![nobar("n", "k")]);
        assert_eq!(parse_latex(&to_latex(&b)), b);
        // Other spellings of a zero thickness.
        for z in ["0 pt", "0.0pt", r"0\,pt", "0em"] {
            let c = parse_latex(&format!(r"\genfrac{{}}{{}}{{{z}}}{{}}{{n}}{{k}}"));
            assert_eq!(c, vec![nobar("n", "k")], "thickness {z}");
        }
        // A non-zero or default thickness keeps the bar.
        for t in ["1pt", "0.4pt", ""] {
            let c = parse_latex(&format!(r"\genfrac{{}}{{}}{{{t}}}{{}}{{n}}{{k}}"));
            let bar = MNode::Frac { kind: FracKind::Bar, num: parse_latex("n"), den: parse_latex("k") };
            assert_eq!(c, vec![bar], "thickness {t:?}");
        }
        // Delimiters are kept.
        let d = parse_latex(r"\genfrac(){0pt}{}{n}{k}");
        assert_eq!(d, a);
        let e = parse_latex(r"\genfrac[]{0pt}{}{n}{k}");
        assert!(matches!(&e[..], [MNode::Delim { beg: Some('['), end: Some(']'), .. }]), "{e:#?}");
        assert_eq!(parse_latex(&to_latex(&e)), e);
    }

    #[test]
    fn latex_round_trip() {
        for lin in ["x=(-b±√(b^2-4ac))/2a", "∑_(i=1)^n▒i^2", "√(3&x)", "a⃗+x̂", "■(a&b@c&d)", "sin⁡x+cos⁡y", "e^(-x^2)"] {
            let n = crate::math::parse_linear(lin);
            let tex = to_latex(&n);
            let back = parse_latex(&tex);
            assert_eq!(crate::math::to_linear(&back), crate::math::to_linear(&n), "{lin} → {tex}");
        }
    }

    #[test]
    fn group_character_latex_roundtrip() {
        for cmd in ["\\overparen{a+b}", "\\underparen{a+b}", "\\overbracket{x}", "\\underbracket{x}"] {
            let n = parse_latex(cmd);
            let tex = to_latex(&n);
            assert_eq!(tex, cmd);
        }
    }

    #[test]
    fn hostile_latex_never_panics() {
        for s in ["", "\\", "{", "}", "^", "_", "\\frac", "\\sqrt[", "\\left(", "\\right)", "\\begin{matrix", "&&\\\\", "{{{{", "\\end{x}", "a^^b__c"]
        {
            let _ = to_latex(&parse_latex(s));
        }
        let deep = "{".repeat(5000);
        let _ = parse_latex(&deep);
        let deep = "\\frac{".repeat(3000);
        let _ = parse_latex(&deep);
        let deep = "\\sqrt".repeat(5000);
        let _ = parse_latex(&deep);
        let deep = "\\hat".repeat(5000) + "x";
        let _ = parse_latex(&deep);
    }

    #[test]
    fn array_column_specs_and_aligned_optional_args() {
        let n = parse_latex(r"\begin{array}{lcr} a & b & c \\ d & e & f \end{array}");
        let MNode::Matrix { rows, col_jc } = &n[0] else { panic!("{n:#?}") };
        assert_eq!(col_jc, &[ColJc::Left, ColJc::Center, ColJc::Right]);
        assert_eq!(rows.len(), 2);
        assert_eq!(crate::math::to_linear(&rows[0][0]), "a");
        assert_eq!(crate::math::to_linear(&rows[0][1]), "b");
        assert_eq!(crate::math::to_linear(&rows[0][2]), "c");

        let n = parse_latex(r"\begin{aligned}[t] x &= 1 \\ y &= 2 \end{aligned}");
        assert!(matches!(&n[0], MNode::EqArr { rows } if rows.len() == 2));
    }

    #[test]
    fn operatorname_starred_and_tag() {
        let n = parse_latex(r"\operatorname*{argmin}_{x} f(x)");
        assert!(matches!(&n[0], MNode::Lim { upper: false, .. }));

        let n = parse_latex(r"E=mc^2 \tag{1}");
        let MNode::EqArr { rows } = &n[0] else { panic!("{n:#?}") };
        assert!(crate::math::has_number_mark(&rows[0]));

        let n = parse_latex(r"E=mc^2 \tag*{(A)}");
        let MNode::EqArr { rows } = &n[0] else { panic!("{n:#?}") };
        assert!(crate::math::has_number_mark(&rows[0]));
    }

    #[test]
    fn delim_preserves_custom_separator() {
        let delim = MNode::Delim {
            beg: Some('{'),
            end: Some('}'),
            sep: Some('‖'),
            grow: true,
            shp_match: false,
            elems: vec![vec![MNode::Run(MRun::new("x"))], vec![MNode::Run(MRun::new("y"))]],
        };
        let tex = to_latex(&[delim]);
        assert!(tex.contains(r"\middle\|"), "Expected \\middle\\|, got: {tex}");
    }

    fn assert_tokenizer_matches_legacy(input: &str) -> Result<bool, proptest::test_runner::TestCaseError> {
        let expected = tokenize_legacy(input);
        let mut toks = Tokenizer::new(input);
        let mut actual = Vec::new();
        loop {
            let rem = expected.len().saturating_sub(actual.len());
            let (lo, hi) = toks.size_hint();
            proptest::prop_assert!(lo <= rem && hi.is_some_and(|u| rem <= u), "bad size_hint {:?} for rem={}", (lo, hi), rem);
            let Some(tok) = toks.next() else { break };
            actual.push(tok.into_legacy());
        }
        proptest::prop_assert_eq!(actual, expected, "input len {}", input.chars().count());
        proptest::prop_assert_eq!(toks.size_hint(), (0, Some(0)));
        proptest::prop_assert!(toks.next().is_none());
        Ok(toks.is_truncated())
    }

    #[test]
    fn streaming_tokenizer_matches_legacy_at_max_chars_boundaries() {
        let cases = [
            (format!("{}a", "a".repeat(MAX_LATEX_CHARS - 2)), false),
            ("a".repeat(MAX_LATEX_CHARS), false),
            (format!("{}x^{{10}}", "a".repeat(MAX_LATEX_CHARS)), true),
            (format!("{}{{tail", "a".repeat(MAX_LATEX_CHARS)), true),
            (format!("{}\\alpha", "a".repeat(MAX_LATEX_CHARS - 3)), true),
            (format!("{}\\\\", "a".repeat(MAX_LATEX_CHARS - 1)), true),
            (format!("{}\\α", "a".repeat(MAX_LATEX_CHARS - 1)), true),
            (format!("{}\\text{{a   b}}", "a".repeat(MAX_LATEX_CHARS - 9)), true),
            (format!("\\text{{{}   b}}", "a".repeat(MAX_LATEX_CHARS - 7)), true),
        ];
        for (input, expect_truncated) in cases {
            let truncated = assert_tokenizer_matches_legacy(&input).unwrap();
            assert_eq!(truncated, expect_truncated, "input len {}", input.chars().count());
            if expect_truncated {
                assert!(!has_balanced_braces(&input), "truncated input must report unbalanced");
            } else if input.chars().count() == MAX_LATEX_CHARS {
                assert!(has_balanced_braces(&input), "exact-limit balanced input must report balanced");
            }
        }
    }

    fn arb_tokenizer_piece() -> proptest::strategy::BoxedStrategy<String> {
        use proptest::prelude::Strategy;
        use proptest::sample::select;
        select(
            &[
                r"\text",
                r"\textrm",
                r"\mbox",
                r"\textnormal",
                r"\textbf",
                r"\textit",
                r"\alpha",
                r"\frac",
                r"\\",
                r"\ ",
                r"\{",
                r"\}",
                r"\α",
                r"\",
                " ",
                "\t",
                "\n",
                "\r",
                "{",
                "}",
                "^",
                "_",
                "&",
                "~",
                "a",
                "Z",
                "0",
                "é",
                "α",
            ][..],
        )
        .prop_map(str::to_string)
        .boxed()
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig { failure_persistence: None, ..proptest::prelude::ProptestConfig::default() })]

        #[test]
        fn streaming_tokenizer_matches_legacy_on_arbitrary_unicode(s in ".*") {
            assert_tokenizer_matches_legacy(&s)?;
        }

        #[test]
        fn streaming_tokenizer_matches_legacy_on_structured_latex(parts in proptest::collection::vec(arb_tokenizer_piece(), 0..=40)) {
            let s = parts.concat();
            assert_tokenizer_matches_legacy(&s)?;
        }
    }
}
