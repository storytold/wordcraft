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

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Cmd(String),
    Open,
    Close,
    Sup,
    Sub,
    Amp,
    Row,
    Ch(char),
}

/// Commands whose `{…}` argument is text, where spaces are part of the content.
const TEXT_COMMANDS: &[&str] = &["text", "textrm", "mbox", "textnormal", "textbf", "textit", "tag"];

fn tokenize(s: &str) -> Vec<Tok> {
    let cs: Vec<char> = s.chars().take(20_000).collect();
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
            if out.last() != Some(&Tok::Ch(' ')) {
                out.push(Tok::Ch(' '));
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
                            out.push(Tok::Row);
                        }
                        Some(&c) => {
                            i += 1;
                            out.push(Tok::Cmd(c.to_string()));
                        }
                        None => {}
                    }
                } else {
                    let name: String = cs.get(start..i).unwrap_or(&[]).iter().collect();
                    text_next = text_depth.is_none() && TEXT_COMMANDS.contains(&name.as_str());
                    out.push(Tok::Cmd(name));
                }
            }
            '{' => {
                text_depth = match text_depth {
                    Some(d) => Some(d.saturating_add(1)),
                    None if was_text_next => Some(0),
                    None => None,
                };
                out.push(Tok::Open);
            }
            '}' => {
                text_depth = match text_depth {
                    Some(0) | None => None,
                    Some(d) => Some(d.saturating_sub(1)),
                };
                out.push(Tok::Close);
            }
            '^' => out.push(Tok::Sup),
            '_' => out.push(Tok::Sub),
            '&' => out.push(Tok::Amp),
            // White space (or `*` on `\tag*{…}`) between a text command and its `{` doesn't end the wait.
            ' ' | '\t' | '\n' | '\r' => text_next = was_text_next,
            '*' if was_text_next => {
                text_next = true;
                out.push(Tok::Ch('*'));
            }
            '~' => out.push(Tok::Ch('\u{A0}')),
            c => out.push(Tok::Ch(c)),
        }
    }
    out
}

/// Parse LaTeX math into nodes. Never fails.
pub fn parse_latex(s: &str) -> Arg {
    let mut p = Lp { t: tokenize(s), i: 0, depth: 0, row_tags: Some(Vec::new()) };
    let mut out = Vec::new();
    while p.i < p.t.len() {
        out.extend(p.seq(false));
        // A stray `}` or `&`/`\\` at the top level.
        match p.t.get(p.i) {
            Some(Tok::Amp) => out.push(run("&")),
            Some(Tok::Row) => {}
            Some(Tok::Close) => {}
            _ => {}
        }
        p.i += 1;
    }
    if let Some(tags) = p.row_tags.take() {
        out.extend(tags);
    }
    let out = merge_runs(out);
    if crate::math::has_number_mark(&out) {
        return vec![MNode::EqArr { rows: vec![out] }];
    }
    out
}

fn run(t: &str) -> MNode {
    MNode::Run(MRun::new(t))
}

struct Lp {
    t: Vec<Tok>,
    i: usize,
    depth: usize,
    /// Deferred `\tag` / `\tag*` nodes collected anywhere in the current equation row and appended
    /// after the row's content (none inside matrices or optional arguments).
    row_tags: Option<Vec<MNode>>,
}

impl Lp {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }

    /// A sequence up to `}` (in a group), `&`, `\\`, `\right`, `\middle` or `\end`.
    fn seq(&mut self, in_group: bool) -> Arg {
        self.depth += 1;
        let mut out: Arg = Vec::new();
        if self.depth > MAX_DEPTH {
            self.i = self.t.len();
            self.depth -= 1;
            return out;
        }
        while let Some(tok) = self.peek().cloned() {
            match tok {
                Tok::Close if in_group => break,
                Tok::Close | Tok::Amp | Tok::Row => break,
                Tok::Cmd(ref c) if matches!(c.as_str(), "right" | "middle" | "end") => break,
                Tok::Sup | Tok::Sub => {
                    self.i += 1;
                    let s = self.arg();
                    if out.last().is_some_and(too_deep) {
                        // Too deep to wrap (`x^1^1^1…`): the operator is dropped, the script kept.
                        out.extend(s);
                    } else {
                        let base = out.pop();
                        out.push(script(base, tok == Tok::Sup, s));
                    }
                }
                Tok::Cmd(ref c) if c == "limits" || c == "nolimits" || c == "displaystyle" || c == "textstyle" => {
                    self.i += 1;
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
                Tok::Cmd(ref c) if c == "tag" && self.row_tags.is_some() => {
                    self.i += 1;
                    let _ = self.defer_tag();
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
                self.i += 1;
                let g = self.seq(true);
                if self.peek() == Some(&Tok::Close) {
                    self.i += 1;
                }
                g
            }
            Some(_) => self.atom(),
            None => Vec::new(),
        }
    }

    /// `[optional]` argument.
    fn opt(&mut self) -> Option<Arg> {
        if self.peek() != Some(&Tok::Ch('[')) {
            return None;
        }
        self.i += 1;
        let mut toks = Vec::new();
        let mut level = 0i32;
        while let Some(t) = self.peek().cloned() {
            self.i += 1;
            match t {
                Tok::Ch(']') if level == 0 => break,
                Tok::Open => level += 1,
                Tok::Close => level -= 1,
                _ => {}
            }
            toks.push(t);
        }
        let mut p = Lp { t: toks, i: 0, depth: self.depth, row_tags: None };
        Some(p.seq(false))
    }

    /// The text of a `{…}` argument, verbatim.
    fn raw_arg(&mut self) -> String {
        let mut s = String::new();
        if self.peek() != Some(&Tok::Open) {
            if let Some(Tok::Ch(c)) = self.peek().cloned() {
                self.i += 1;
                s.push(c);
            }
            return s;
        }
        self.i += 1;
        let mut level = 0i32;
        // The previous token was a control word (`\backslash{}`: the empty braces end its name).
        let mut after_word = false;
        while let Some(t) = self.peek().cloned() {
            self.i += 1;
            let was_word = std::mem::replace(&mut after_word, matches!(&t, Tok::Cmd(c) if c.chars().all(|c| c.is_ascii_alphabetic())));
            match t {
                Tok::Close if level == 0 => break,
                Tok::Open if was_word && self.peek() == Some(&Tok::Close) => self.i += 1,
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
                        match symbol(&c) {
                            Some(sym) => s.push(sym),
                            None => s.push_str(&c),
                        }
                    } else {
                        s.push_str(&c);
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
        let t = self.peek().cloned()?;
        self.i += 1;
        match t {
            Tok::Ch('.') => None,
            Tok::Ch(c) => Some(c),
            Tok::Cmd(c) => match c.as_str() {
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
            self.i = self.t.len();
            return Vec::new();
        }
        self.depth += 1;
        let out = self.atom_inner();
        self.depth -= 1;
        out
    }

    fn atom_inner(&mut self) -> Arg {
        let Some(t) = self.peek().cloned() else { return Vec::new() };
        self.i += 1;
        match t {
            Tok::Open => {
                let g = self.seq(true);
                if self.peek() == Some(&Tok::Close) {
                    self.i += 1;
                }
                g
            }
            Tok::Ch(c) => vec![run(&c.to_string())],
            Tok::Close | Tok::Amp | Tok::Row | Tok::Sup | Tok::Sub => Vec::new(),
            Tok::Cmd(c) => self.command(&c),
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
                while let Some(Tok::Cmd(k)) = self.peek().cloned() {
                    self.i += 1;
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
                let starred = self.peek() == Some(&Tok::Ch('*'));
                if starred {
                    self.i += 1;
                }
                let t = self.raw_arg();
                let name = vec![MNode::Run(MRun::plain(t))];
                self.defer_leading_tags();
                if starred && self.peek() == Some(&Tok::Sub) {
                    self.i += 1;
                    let lim = self.arg();
                    vec![MNode::Lim { upper: false, e: name, lim }]
                } else {
                    self.apply(name)
                }
            }
            "tag" => self.defer_tag(),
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
                if self.peek() == Some(&want) {
                    self.i += 1;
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
            " " => vec![run(" ")],
            "qquad" => vec![run("\u{2003}\u{2003}")],
            "{" | "}" | "%" | "$" | "#" | "&" | "_" => {
                // Escaped characters (literal `#` and `&` must not number or align the equation).
                let mut r = MRun::new(c);
                r.lit = matches!(c, "#" | "&");
                vec![MNode::Run(r)]
            }
            "|" => vec![run("‖")],
            name if FUNCTION_NAMES.contains(&name) => {
                let plain = vec![MNode::Run(MRun::plain(name))];
                let limits = matches!(name, "lim" | "liminf" | "limsup" | "max" | "min" | "sup" | "inf" | "det" | "gcd" | "Pr");
                self.defer_leading_tags();
                let named = if limits && self.peek() == Some(&Tok::Sub) {
                    self.i += 1;
                    let lim = self.arg();
                    vec![MNode::Lim { upper: false, e: plain, lim }]
                } else if matches!(self.peek(), Some(Tok::Sup) | Some(Tok::Sub)) {
                    let sup = self.peek() == Some(&Tok::Sup);
                    self.i += 1;
                    let s = self.arg();
                    vec![script(Some(MNode::Run(MRun::plain(name))), sup, s)]
                } else {
                    plain
                };
                self.apply(named)
            }
            name => match symbol(name) {
                Some(ch) if is_nary_char(ch) => vec![MNode::Nary {
                    chr: ch,
                    lim_loc: None,
                    grow: false,
                    sub_hide: true,
                    sup_hide: true,
                    sub: Vec::new(),
                    sup: Vec::new(),
                    e: Vec::new(),
                }],
                Some(ch) => vec![run(&ch.to_string())],
                None => vec![run(&format!("\\{name}"))],
            },
        }
    }

    /// The end of the sequence being read: no more input, or the `}`, `&`, `\\`, `\right`,
    /// `\middle` or `\end` that closes it.
    fn at_seq_end(&self) -> bool {
        match self.peek() {
            None | Some(Tok::Close | Tok::Amp | Tok::Row) => true,
            Some(Tok::Cmd(c)) => matches!(c.as_str(), "right" | "middle" | "end"),
            Some(_) => false,
        }
    }

    /// Defer any leading `\tag` / `\tag*` tokens when `row_tags` is active.
    fn defer_leading_tags(&mut self) {
        while self.row_tags.is_some() && matches!(self.peek(), Some(Tok::Cmd(c)) if c == "tag") {
            self.i += 1;
            let _ = self.defer_tag();
        }
    }

    /// A function name applied to the next atom (with its scripts).
    fn apply(&mut self, name: Arg) -> Arg {
        self.defer_leading_tags();
        if self.at_seq_end() {
            return name;
        }
        let mut e = self.atom();
        while let Some(t @ (Tok::Sup | Tok::Sub)) = self.peek().cloned() {
            self.i += 1;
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

    /// Parse `\tag{…}` / `\tag*{…}` after `\tag`, deferring it to the current row's end when
    /// `row_tags` is active. Any `&` in the tag text becomes a literal run (`lit = true`) so it is
    /// distinct from alignment tabs; a second tag on the same row is kept as literal text so
    /// nothing is silently dropped.
    fn defer_tag(&mut self) -> Arg {
        let starred = self.peek() == Some(&Tok::Ch('*'));
        if starred {
            self.i += 1;
        }
        let t = self.raw_arg();
        let num_str = if starred { format!("#{t}") } else { format!("# ({t})") };
        let force_lit = self.row_tags.as_ref().is_some_and(|tags| !tags.is_empty());
        let mut nodes = Vec::new();
        if force_lit {
            let mut r = MRun::new(num_str);
            r.lit = true;
            nodes.push(MNode::Run(r));
        } else {
            for (index, part) in num_str.split('&').enumerate() {
                if index > 0 {
                    let mut amp = MRun::new("&");
                    amp.lit = true;
                    nodes.push(MNode::Run(amp));
                }
                if !part.is_empty() {
                    let mut r = MRun::new(part);
                    r.lit = false;
                    nodes.push(MNode::Run(r));
                }
            }
        }
        if let Some(tags) = self.row_tags.as_mut() {
            tags.extend(nodes);
            Vec::new()
        } else {
            nodes
        }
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
        let is_matrix = matches!(base, "matrix" | "pmatrix" | "bmatrix" | "Bmatrix" | "vmatrix" | "Vmatrix" | "smallmatrix" | "array" | "tabular");
        let outer_tags = self.row_tags.take();
        // Rows of `&`-separated cells up to `\end{…}`.
        let mut rows: Vec<Vec<Arg>> = vec![vec![]];
        let mut row_tag_lists: Vec<Vec<MNode>> = vec![Vec::new()];
        if !is_matrix {
            self.row_tags = Some(Vec::new());
        }
        loop {
            let cell = self.seq(false);
            if let Some(r) = rows.last_mut() {
                r.push(cell);
            }
            match self.peek().cloned() {
                Some(Tok::Amp) => self.i += 1,
                Some(Tok::Row) => {
                    self.i += 1;
                    if !is_matrix
                        && let Some(tags) = self.row_tags.replace(Vec::new())
                        && let Some(slot) = row_tag_lists.last_mut()
                    {
                        *slot = tags;
                    }
                    rows.push(vec![]);
                    row_tag_lists.push(Vec::new());
                }
                Some(Tok::Cmd(k)) if k == "end" => {
                    self.i += 1;
                    let _ = self.raw_arg();
                    break;
                }
                Some(Tok::Close) => self.i += 1,
                Some(_) => self.i += 1,
                None => break,
            }
        }
        if !is_matrix
            && let Some(tags) = self.row_tags.take()
            && let Some(slot) = row_tag_lists.last_mut()
        {
            *slot = tags;
        }
        self.row_tags = outer_tags;
        // A trailing `\\` leaves an empty last row.
        if rows.len() > 1 && rows.last().is_some_and(|r| r.iter().all(|c| c.is_empty())) && row_tag_lists.last().is_some_and(Vec::is_empty) {
            rows.pop();
            row_tag_lists.pop();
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
        let eq_rows = |rows: Vec<Vec<Arg>>, tag_lists: Vec<Vec<MNode>>| -> Vec<Arg> {
            rows.into_iter()
                .zip(tag_lists)
                .map(|(cells, tags)| {
                    let mut row = join_cells(cells);
                    row.extend(tags);
                    merge_runs(row)
                })
                .collect()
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
                let eq = MNode::EqArr { rows: eq_rows(rows, row_tag_lists) };
                vec![wrap(eq, Some('{'), None)]
            }
            "rcases" => {
                let eq = MNode::EqArr { rows: eq_rows(rows, row_tag_lists) };
                vec![wrap(eq, None, Some('}'))]
            }
            _ => vec![MNode::EqArr { rows: eq_rows(rows, row_tag_lists) }],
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
                        MNode::Run(r) => r.text.chars().next().is_some_and(|c| {
                            matches!(math_class(c), crate::math::MClass::Rel | crate::math::MClass::Bin | crate::math::MClass::Punct)
                                || (matches!(c, '&' | '#') && !r.lit && !r.nor)
                        }),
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
    if let [MNode::EqArr { rows }] = nodes {
        top_equation_array_node(rows, &mut s, 1);
    } else {
        arg(nodes, &mut s, 0);
    }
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

fn plain_tag_run(run: &MRun) -> bool {
    !run.nor
        && run.sty.is_none()
        && run.scr == MScr::Roman
        && run.size.is_none()
        && run.color.is_none()
        && run.font.is_none()
        && run.brk.is_none()
        && ((!run.lit && !run.text.contains(['\n', '\t', '\r', '&'])) || (run.lit && !run.text.is_empty() && run.text.chars().all(|c| c == '&')))
}

/// Split a row at its top-level equation-number `#` when the trailing number is plain text that
/// `\tag{…}` or `\tag*{…}` can represent.
fn split_tag_row(row: &[MNode]) -> Option<(Arg, String)> {
    let mut eq = Vec::new();
    for (i, n) in row.iter().enumerate() {
        if let MNode::Run(r) = n
            && !r.lit
            && !r.nor
            && let Some(b) = r.text.find('#')
        {
            if b > 0 {
                let mut left = r.clone();
                left.text.truncate(b);
                eq.push(MNode::Run(left));
            }
            let mut tail = String::new();
            let rest = r.text.get(b + 1..).unwrap_or("");
            if !rest.is_empty() {
                let mut right = r.clone();
                right.text = rest.to_string();
                if !plain_tag_run(&right) {
                    return None;
                }
                tail.push_str(rest);
            }
            for after in row.get(i + 1..).unwrap_or(&[]) {
                let MNode::Run(t) = after else { return None };
                if !plain_tag_run(t) {
                    return None;
                }
                tail.push_str(&t.text);
            }
            if tail.contains("  ") {
                return None;
            }
            return Some((eq, tail));
        }
        eq.push(n.clone());
    }
    None
}

fn emit_tag(tail: &str, output: &mut String) {
    if let Some(inner) = tail.strip_prefix(" (").and_then(|s| s.strip_suffix(')')) {
        output.push_str("\\tag{");
        text_chars(inner, output);
        output.push('}');
    } else {
        output.push_str("\\tag*{");
        text_chars(tail, output);
        output.push('}');
    }
}

fn emit_aligned_nodes(row: &[MNode], output: &mut String, depth: usize) {
    for child_node in row {
        match child_node {
            MNode::Run(run) if !run.lit && !run.nor && run.text.contains('&') => {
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

fn top_equation_array_node(rows: &[Arg], output: &mut String, depth: usize) {
    if let [row] = rows
        && !row.iter().any(|n| matches!(n, MNode::Run(r) if !r.lit && !r.nor && r.text.contains('&')))
        && let Some((eq, tail)) = split_tag_row(row)
    {
        arg(&eq, output, depth);
        emit_tag(&tail, output);
        return;
    }
    let split: Vec<Option<(Arg, String)>> = rows.iter().map(|row| split_tag_row(row)).collect();
    if split.iter().all(Option::is_none) {
        equation_array_node(rows, output, depth);
        return;
    }
    output.push_str("\\begin{align*}");
    for (index, (row, tagged)) in rows.iter().zip(split.iter()).enumerate() {
        if index > 0 {
            output.push_str("\\\\");
        }
        if let Some((eq, tail)) = tagged {
            emit_aligned_nodes(eq, output, depth);
            emit_tag(tail, output);
        } else {
            emit_aligned_nodes(row, output, depth);
        }
    }
    output.push_str("\\end{align*}");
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
        emit_aligned_nodes(row, output, depth);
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
    fn equation_number_tag_and_literal_hash_round_trip() {
        // Single-line numbered equations with \tag and \tag* round-trip cleanly and keep linear form.
        for (input, expected_tex, expected_lin) in [
            (r"E=mc^2 \tag{1}", r"E=m{c}^{2}\tag{1}", "E=mc^2# (1)"),
            (r"E=mc^2 \tag*{A}", r"E=m{c}^{2}\tag*{A}", "E=mc^2#A"),
            (r"E=mc^2 \tag*{(A)}", r"E=m{c}^{2}\tag*{(A)}", "E=mc^2#(A)"),
            (r"a+b=c \tag{2.3a}", r"a+b=c\tag{2.3a}", "a+b=c# (2.3a)"),
            (r"E=mc^2 \tag{Eq. 1}", r"E=m{c}^{2}\tag{Eq. 1}", "E=mc^2# (Eq. 1)"),
            (r"E=mc^2 \tag*{App. A}", r"E=m{c}^{2}\tag*{App. A}", "E=mc^2#App. A"),
        ] {
            let nodes = parse_latex(input);
            let [MNode::EqArr { rows }] = &nodes[..] else { panic!("{input} -> {nodes:#?}") };
            assert_eq!(rows.len(), 1);
            assert!(crate::math::has_number_mark(&rows[0]), "{input} -> {nodes:#?}");
            let tex = to_latex(&nodes);
            assert_eq!(tex, expected_tex, "{input}");
            assert_eq!(parse_latex(&tex), nodes, "{input} round-trip via {tex}");
            assert_eq!(crate::math::to_linear(&nodes), expected_lin, "{input} linear");
        }

        // Multi-line aligned/align environments with numbers use `align*` (valid in amsmath/MathJax/KaTeX);
        // unnumbered arrays stay `aligned`.
        for (input, expected_tex, row_marks) in [
            (r"\begin{aligned} a &= 1 \tag{1} \\ b &= 2 \end{aligned}", r"\begin{align*}a&=1\tag{1}\\b&=2\end{align*}", [true, false]),
            (r"\begin{align} a &= 1 \tag{1} \\ b &= 2 \tag*{A} \end{align}", r"\begin{align*}a&=1\tag{1}\\b&=2\tag*{A}\end{align*}", [true, true]),
            (r"\begin{aligned} a &= 1 \\ b &= 2 \end{aligned}", r"\begin{aligned}a&=1\\b&=2\end{aligned}", [false, false]),
        ] {
            let nodes = parse_latex(input);
            let [MNode::EqArr { rows }] = &nodes[..] else { panic!("{input} -> {nodes:#?}") };
            assert_eq!(rows.len(), 2);
            assert_eq!([crate::math::has_number_mark(&rows[0]), crate::math::has_number_mark(&rows[1])], row_marks, "{input}");
            let tex = to_latex(&nodes);
            assert_eq!(tex, expected_tex, "{input}");
            assert_eq!(parse_latex(&tex), nodes, "{input} round-trip via {tex}");
        }

        let single_aligned_tagged = parse_latex(r"\begin{aligned} a &= 1 \tag{1} \end{aligned}");
        assert_eq!(to_latex(&single_aligned_tagged), r"\begin{align*}a&=1\tag{1}\end{align*}");
        assert_eq!(parse_latex(&to_latex(&single_aligned_tagged)), single_aligned_tagged);

        // Nested or sibling EqArr with a number mark must keep `main` output (no `\tag` or `align*`).
        let numbered_single = MNode::EqArr { rows: vec![vec![MNode::Run(MRun::new("x=1# (1)"))]] };
        let numbered_multi = MNode::EqArr { rows: vec![vec![MNode::Run(MRun::new("a&=1# (1)"))], vec![MNode::Run(MRun::new("b&=2"))]] };
        for (label, nodes, expected) in [
            (
                "in frac",
                vec![MNode::Frac { kind: FracKind::Bar, num: vec![numbered_multi.clone()], den: vec![MNode::Run(MRun::new("2"))] }],
                r"\frac{\begin{aligned}a&=1\# (1)\\b&=2\end{aligned}}{2}",
            ),
            (
                "in delim",
                vec![MNode::Delim {
                    beg: Some('('),
                    end: Some(')'),
                    sep: None,
                    grow: true,
                    shp_match: false,
                    elems: vec![vec![numbered_multi.clone()]],
                }],
                r"\left(\begin{aligned}a&=1\# (1)\\b&=2\end{aligned}\right)",
            ),
            (
                "in matrix",
                vec![MNode::Matrix { rows: vec![vec![vec![numbered_single.clone()]]], col_jc: Vec::new() }],
                r"\begin{matrix}x=1\# (1)\end{matrix}",
            ),
            ("sibling single", vec![MNode::Run(MRun::new("x+")), numbered_single], r"x+x=1\# (1)"),
            ("sibling multi", vec![MNode::Run(MRun::new("x+")), numbered_multi], r"x+\begin{aligned}a&=1\# (1)\\b&=2\end{aligned}"),
        ] {
            assert_eq!(to_latex(&nodes), expected, "{label}");
        }

        // Literal `\#` alone, in an expression, and inside `\text{...}` is not wrapped in EqArr.
        for (input, expected_tex, expected_lin) in
            [(r"\#", r"\#", "#"), (r"n = \# S", r"n=\#S", "n=#S"), (r"\text{item \#1}", r"\text{item \#1}", "item #1")]
        {
            let nodes = parse_latex(input);
            assert!(!matches!(nodes.as_slice(), [MNode::EqArr { .. }]), "{input} must not wrap in EqArr: {nodes:#?}");
            assert!(!crate::math::has_number_mark(&nodes), "{input} must not have number mark: {nodes:#?}");
            let tex = to_latex(&nodes);
            assert_eq!(tex, expected_tex, "{input}");
            assert_eq!(parse_latex(&tex), nodes, "{input} round-trip via {tex}");
            assert_eq!(crate::math::to_linear(&nodes), expected_lin, "{input} linear");
        }

        // An equation with both a literal `\#` and a `\tag{1}` keeps both across round-trip.
        let both = parse_latex(r"n = \# S \tag{1}");
        let [MNode::EqArr { rows }] = &both[..] else { panic!("{both:#?}") };
        assert!(crate::math::has_number_mark(&rows[0]), "{both:#?}");
        assert!(rows[0].iter().any(|n| matches!(n, MNode::Run(r) if r.lit && r.text == "#")), "{both:#?}");
        let both_tex = to_latex(&both);
        assert_eq!(both_tex, r"n=\#S\tag{1}");
        assert_eq!(parse_latex(&both_tex), both, "round-trip via {both_tex}");
        assert_eq!(crate::math::to_linear(&both), "n=#S# (1)");

        // Structured number parts that cannot be written as plain `\tag` fall back to `main` output.
        let structured = vec![MNode::EqArr {
            rows: vec![vec![
                MNode::Run(MRun::new("x=1#")),
                MNode::Frac { kind: FracKind::Bar, num: vec![MNode::Run(MRun::new("1"))], den: vec![MNode::Run(MRun::new("2"))] },
            ]],
        }];
        assert_eq!(to_latex(&structured), r"x=1\#\frac{1}{2}");

        let structured_amp = vec![MNode::EqArr {
            rows: vec![vec![
                MNode::Run(MRun::new("a&=1#")),
                MNode::Frac { kind: FracKind::Bar, num: vec![MNode::Run(MRun::new("1"))], den: vec![MNode::Run(MRun::new("2"))] },
            ]],
        }];
        assert_eq!(to_latex(&structured_amp), r"a\&=1\#\frac{1}{2}");
    }

    #[test]
    fn nary_at_end_keeps_equation_number_tag() {
        // \sum, \int and \prod before \tag / \tag* must not pull the number mark into their operand.
        for (input, expected_tex) in [
            (r"E=\sum_i x_i\tag{1}", r"E=\sum_{i} {{x}_{i}}\tag{1}"),
            (r"E=\sum_i x \tag{1}", r"E=\sum_{i} {x}\tag{1}"),
            (r"E=\sum_{i=1}^{n} x_i \tag*{A}", r"E=\sum_{i=1}^{n} {{x}_{i}}\tag*{A}"),
            (r"I=\int_0^1 f(x) dx \tag{2}", r"I=\int_{0}^{1} {f(x)dx}\tag{2}"),
            (r"I=\int f \tag*{B}", r"I=\int {f}\tag*{B}"),
            (r"P=\prod_{k=1}^{n} a_k \tag{3}", r"P=\prod_{k=1}^{n} {{a}_{k}}\tag{3}"),
            (r"P=\prod_k a_k \tag*{C}", r"P=\prod_{k} {{a}_{k}}\tag*{C}"),
            (r"S=\sum_i \sum_j x_{ij} \tag{4}", r"S=\sum_{i} {\sum_{j} {{x}_{ij}}}\tag{4}"),
            (r"S=\sum_i \sum_j x \tag*{D}", r"S=\sum_{i} {\sum_{j} {x}}\tag*{D}"),
        ] {
            let nodes = parse_latex(input);
            let [MNode::EqArr { rows }] = &nodes[..] else { panic!("{input} -> {nodes:#?}") };
            assert_eq!(rows.len(), 1, "{input}");
            assert!(crate::math::has_number_mark(&rows[0]), "{input} -> {nodes:#?}");
            let tex = to_latex(&nodes);
            assert_eq!(tex, expected_tex, "{input}");
            assert_eq!(parse_latex(&tex), nodes, "{input} round-trip via {tex}");
        }

        // Multi-line align with n-ary operators at the end of tagged rows.
        let aligned = parse_latex(r"\begin{align} a &= \sum_i x_i \tag{1} \\ b &= \int_0^1 f dx \tag*{A} \end{align}");
        let [MNode::EqArr { rows }] = &aligned[..] else { panic!("{aligned:#?}") };
        assert_eq!(rows.len(), 2);
        assert!(crate::math::has_number_mark(&rows[0]), "{aligned:#?}");
        assert!(crate::math::has_number_mark(&rows[1]), "{aligned:#?}");
        let aligned_tex = to_latex(&aligned);
        assert_eq!(aligned_tex, r"\begin{align*}a&=\sum_{i} {{x}_{i}}\tag{1}\\b&=\int_{0}^{1} {fdx}\tag*{A}\end{align*}");
        assert_eq!(parse_latex(&aligned_tex), aligned, "aligned round-trip via {aligned_tex}");

        // Counter-check: literal `\#` stays inside the n-ary operand and does not number the equation.
        let lit_only = parse_latex(r"\sum_i \# S_i");
        assert!(!matches!(lit_only.as_slice(), [MNode::EqArr { .. }]), "{lit_only:#?}");
        let [MNode::Nary { e, .. }] = &lit_only[..] else { panic!("{lit_only:#?}") };
        assert!(e.iter().any(|n| matches!(n, MNode::Run(r) if r.lit && r.text == "#")), "{e:#?}");
        let lit_tex = to_latex(&lit_only);
        assert_eq!(lit_tex, r"\sum_{i} {\#{S}_{i}}");
        assert_eq!(parse_latex(&lit_tex), lit_only, "lit round-trip via {lit_tex}");

        // Combined literal `\#` inside the operand and `\tag{5}` outside as the equation number.
        let lit_and_tag = parse_latex(r"\sum_i \# S_i \tag{5}");
        let [MNode::EqArr { rows }] = &lit_and_tag[..] else { panic!("{lit_and_tag:#?}") };
        assert!(crate::math::has_number_mark(&rows[0]), "{lit_and_tag:#?}");
        let lit_and_tag_tex = to_latex(&lit_and_tag);
        assert_eq!(lit_and_tag_tex, r"\sum_{i} {\#{S}_{i}}\tag{5}");
        assert_eq!(parse_latex(&lit_and_tag_tex), lit_and_tag, "lit+tag round-trip via {lit_and_tag_tex}");
    }

    #[test]
    fn tag_before_amp_and_anywhere_in_row() {
        // One-row and two-row `align` with `\tag` placed before `&`.
        for (input, expected_tex, expected_rows) in [
            (r"\begin{align} a \tag{1} &= b \end{align}", r"\begin{align*}a&=b\tag{1}\end{align*}", 1),
            (r"\begin{align} a \tag{1} &= b \\ c &= d \tag*{A} \end{align}", r"\begin{align*}a&=b\tag{1}\\c&=d\tag*{A}\end{align*}", 2),
            (
                r"\begin{align} \tag{1} a &= \sum_i x_i \\ b &= \int_0^1 \tag*{B} f dx \end{align}",
                r"\begin{align*}a&=\sum_{i} {{x}_{i}}\tag{1}\\b&=\int_{0}^{1} {fdx}\tag*{B}\end{align*}",
                2,
            ),
        ] {
            let nodes = parse_latex(input);
            let [MNode::EqArr { rows }] = &nodes[..] else { panic!("{input} -> {nodes:#?}") };
            assert_eq!(rows.len(), expected_rows, "{input}");
            let tex = to_latex(&nodes);
            assert_eq!(tex, expected_tex, "{input}");
            assert_eq!(parse_latex(&tex), nodes, "{input} round-trip via {tex}");
        }

        // Top-level `\tag` at start, middle, inside `{…}`, or before an n-ary operator.
        for (input, expected_tex) in [
            (r"\tag{1} x=y", r"x=y\tag{1}"),
            (r"\tag*{A} x=y", r"x=y\tag*{A}"),
            (r"x \tag{1} = y", r"x=y\tag{1}"),
            (r"{\tag{1}} x=y", r"x=y\tag{1}"),
            (r"\tag{1} \sum_i x_i", r"\sum_{i} {{x}_{i}}\tag{1}"),
            (r"\sum_i \tag{1} x_i", r"\sum_{i} {{x}_{i}}\tag{1}"),
        ] {
            let nodes = parse_latex(input);
            let [MNode::EqArr { rows }] = &nodes[..] else { panic!("{input} -> {nodes:#?}") };
            assert_eq!(rows.len(), 1, "{input}");
            assert!(crate::math::has_number_mark(&rows[0]), "{input} -> {nodes:#?}");
            let tex = to_latex(&nodes);
            assert_eq!(tex, expected_tex, "{input}");
            assert_eq!(parse_latex(&tex), nodes, "{input} round-trip via {tex}");
        }

        // Multiple `\tag` in one row keep both (nothing silently dropped) and fall back cleanly.
        let multi = parse_latex(r"\tag{1} x=y \tag{2}");
        let multi_lin = crate::math::to_linear(&multi);
        assert!(multi_lin.contains("(1)") && multi_lin.contains("(2)") && multi_lin.contains("x=y"), "{multi_lin}");
        let multi_tex = to_latex(&multi);
        assert!(!multi_tex.contains(r"\tag{") && multi_tex.contains("(1)") && multi_tex.contains("(2)"), "{multi_tex}");

        // Model-built rows (e.g. from DOCX) with `#` before `&` fall back instead of swallowing `&` into `\tag`.
        let docx_single = vec![MNode::EqArr { rows: vec![vec![MNode::Run(MRun::new("a# (1)&=b"))]] }];
        assert_eq!(to_latex(&docx_single), r"a\# (1)\&=b");

        let docx_multi = vec![MNode::EqArr {
            rows: vec![vec![MNode::Run(MRun::new("a# (1)")), MNode::Run(MRun::new("&=b"))], vec![MNode::Run(MRun::new("c&=d"))]],
        }];
        assert_eq!(to_latex(&docx_multi), r"\begin{aligned}a\# (1)&=b\\c&=d\end{aligned}");

        // Bare `#` after an n-ary operator ends the operand and stays at row level.
        for (input, expected_tex) in [
            (r"E=\sum_i x_i # (1)", r"E=\sum_{i} {{x}_{i}}\tag*{(1)}"),
            (r"E=\sum_i x_i #\ (1)", r"E=\sum_{i} {{x}_{i}}\tag{1}"),
            (r"\sum_i \prod_j x_j # (1)", r"\sum_{i} {\prod_{j} {{x}_{j}}}\tag*{(1)}"),
        ] {
            let nodes = parse_latex(input);
            let [MNode::EqArr { rows }] = &nodes[..] else { panic!("{input} -> {nodes:#?}") };
            assert!(crate::math::has_number_mark(&rows[0]), "{input} -> {nodes:#?}");
            let tex = to_latex(&nodes);
            assert_eq!(tex, expected_tex, "{input}");
            assert_eq!(parse_latex(&tex), nodes, "{input} round-trip via {tex}");
        }

        // `\tag` inside a matrix cell does not leak to a top-level EqArr.
        let in_matrix = parse_latex(r"\begin{pmatrix} a \tag{1} & b \end{pmatrix}");
        assert!(matches!(in_matrix.as_slice(), [MNode::Delim { .. }]), "{in_matrix:#?}");
        assert!(!to_latex(&in_matrix).contains(r"\tag"));
    }

    #[test]
    fn tag_whitespace_fallback() {
        for (label, row, expected_tex) in [
            ("tab", vec![MNode::Run(MRun::new("x=1# (A\tB)"))], "x=1\\# (A\tB)"),
            ("cr", vec![MNode::Run(MRun::new("x=1# (A\rB)"))], "x=1\\# (A\rB)"),
            ("double space", vec![MNode::Run(MRun::new("x=1# (A  B)"))], r"x=1\# (A  B)"),
            ("double space across runs", vec![MNode::Run(MRun::new("x=1# (A ")), MNode::Run(MRun::new(" B)"))], r"x=1\# (A  B)"),
        ] {
            let eq = vec![MNode::EqArr { rows: vec![row] }];
            let tex = to_latex(&eq);
            assert_eq!(tex, expected_tex, "{label}");
            assert!(!tex.contains(r"\tag"), "{label}: {tex}");
        }
    }

    #[test]
    fn escaped_amp_is_literal_and_text_amp_stays_intact() {
        // Escaped `\&` in a numbered one-line equation stays literal instead of turning into an alignment tab.
        let numbered_amp = parse_latex(r"E=a\&b \tag{1}");
        let [MNode::EqArr { rows }] = &numbered_amp[..] else { panic!("{numbered_amp:#?}") };
        assert!(rows[0].iter().any(|n| matches!(n, MNode::Run(r) if r.lit && r.text == "&")), "{numbered_amp:#?}");
        let tex = to_latex(&numbered_amp);
        assert_eq!(tex, r"E=a\&b\tag{1}");
        assert_eq!(parse_latex(&tex), numbered_amp, "round-trip via {tex}");

        // Escaped `\&` inside an aligned environment stays literal instead of splitting into an extra cell.
        let aligned_lit_amp = parse_latex(r"\begin{aligned} a \& b &= c \end{aligned}");
        let aligned_lit_tex = to_latex(&aligned_lit_amp);
        assert_eq!(aligned_lit_tex, r"\begin{aligned}a\&b&=c\end{aligned}");
        assert_eq!(parse_latex(&aligned_lit_tex), aligned_lit_amp, "round-trip via {aligned_lit_tex}");

        // Escaped `\&` inside a sum operand stays inside the operand as literal text.
        let sum_amp = parse_latex(r"\sum_i a \& b");
        let [MNode::Nary { e, .. }] = &sum_amp[..] else { panic!("{sum_amp:#?}") };
        assert!(e.iter().any(|n| matches!(n, MNode::Run(r) if r.lit && r.text == "&")), "{e:#?}");
        let sum_amp_tex = to_latex(&sum_amp);
        assert_eq!(sum_amp_tex, r"\sum_{i} {a\&b}");
        assert_eq!(parse_latex(&sum_amp_tex), sum_amp, "round-trip via {sum_amp_tex}");

        // `\text{a \& b}` inside unnumbered and numbered aligned blocks stays intact and is not split at `&`.
        for (input, expected_tex) in [
            (r"\begin{aligned}\text{a \& b}&=1\\c&=2\end{aligned}", r"\begin{aligned}\text{a \& b}&=1\\c&=2\end{aligned}"),
            (r"\begin{align}\text{a \& b}&=1\tag{1}\\c&=2\end{align}", r"\begin{align*}\text{a \& b}&=1\tag{1}\\c&=2\end{align*}"),
        ] {
            let nodes = parse_latex(input);
            let out = to_latex(&nodes);
            assert_eq!(out, expected_tex, "{input}");
            assert_eq!(parse_latex(&out), nodes, "{input} round-trip via {out}");
        }
    }

    #[test]
    fn function_operand_after_deferred_tag() {
        for (mid_tag, end_tag, round_trips) in [
            (r"\sin\tag{1} x", r"\sin x\tag{1}", true),
            (r"\sin\tag{1}^2 x", r"\sin^2 x\tag{1}", false),
            (r"\sin^2\tag*{A} x", r"\sin^2 x\tag*{A}", false),
            (r"\lim\tag{1}_{x} f", r"\lim_{x} f\tag{1}", true),
            (r"\operatorname{log}\tag{1} x", r"\operatorname{log} x\tag{1}", true),
            (r"\operatorname{sgn}\tag{1} x", r"\operatorname{sgn} x\tag{1}", false),
            (r"\operatorname*{arg}\tag{1}_{x} f", r"\operatorname*{arg}_{x} f\tag{1}", false),
        ] {
            let nodes = parse_latex(mid_tag);
            let end_nodes = parse_latex(end_tag);
            assert_eq!(nodes, end_nodes, "{mid_tag}");
            let tex = to_latex(&nodes);
            assert_eq!(tex, to_latex(&end_nodes), "{mid_tag} latex");
            if round_trips {
                assert_eq!(parse_latex(&tex), nodes, "{mid_tag} round-trip via {tex}");
            }
            assert_eq!(crate::math::to_linear(&nodes), crate::math::to_linear(&end_nodes), "{mid_tag} linear");
        }
        // Without a following operand, both the function name and the tag are preserved.
        let bare_fn = parse_latex(r"\sin\tag{1}");
        let [MNode::EqArr { rows }] = &bare_fn[..] else { panic!("{bare_fn:#?}") };
        assert!(crate::math::has_number_mark(&rows[0]), "{bare_fn:#?}");
        assert!(matches!(&rows[0][0], MNode::Run(r) if r.text == "sin"), "{bare_fn:#?}");
        let bare_tex = to_latex(&bare_fn);
        assert_eq!(bare_tex, r"\sin \tag{1}");
        assert_eq!(parse_latex(&bare_tex), bare_fn, "bare fn round-trip via {bare_tex}");
    }

    #[test]
    fn function_name_with_tag_preserves_seq_delimiters() {
        // `\\`, `&`, `}`, `\right`, `\middle`, and `\end` after `\sin\tag{1}` must not be consumed by `apply`.
        for (input, expected_tex) in [
            (r"\begin{align}a&=\sin\tag{1}\\b&=2\end{align}", r"\begin{align*}a&=\sin \tag{1}\\b&=2\end{align*}"),
            (r"\begin{align}\sin\tag{1}&=1\\b&=2\end{align}", r"\begin{align*}\sin &=1\tag{1}\\b&=2\end{align*}"),
            (r"\frac{\sin\tag{1}}{2}", r"\frac{\sin }{2}\tag{1}"),
            (r"\left(\sin\tag{1}\right)x", r"\left(\sin \right)x\tag{1}"),
            (r"\left(\sin\tag{1}\middle| y\right)", r"\left(\sin \middle|y\right)\tag{1}"),
        ] {
            let nodes = parse_latex(input);
            let tex = to_latex(&nodes);
            assert_eq!(tex, expected_tex, "{input}");
            assert_eq!(parse_latex(&tex), nodes, "{input} round-trip via {tex}");
        }
        // `\end` boundary: `\sin\tag{1}` before `\end{align}` leaves `\end{align}` intact so trailing `x` stays outside.
        let end_case = parse_latex(r"\begin{align}a&=\sin\tag{1}\end{align}x");
        let [MNode::EqArr { rows }, MNode::Run(trailing)] = end_case.as_slice() else { panic!("{end_case:#?}") };
        assert_eq!(rows.len(), 1, "{end_case:#?}");
        assert!(crate::math::has_number_mark(&rows[0]), "{end_case:#?}");
        assert_eq!(trailing.text, "x", "{end_case:#?}");
    }

    #[test]
    fn escaped_amp_inside_equation_tag_round_trips() {
        for (input, expected_tex, expected_rows) in [
            (r"x=1\tag{A\&B}", r"x=1\tag{A\&B}", 1),
            (r"x=1\tag*{A\&B}", r"x=1\tag*{A\&B}", 1),
            (r"\begin{align}a&=b\tag{A\&B}\\c&=d\end{align}", r"\begin{align*}a&=b\tag{A\&B}\\c&=d\end{align*}", 2),
            (r"\begin{align}a&=b\tag*{A\&B}\\c&=d\end{align}", r"\begin{align*}a&=b\tag*{A\&B}\\c&=d\end{align*}", 2),
        ] {
            let nodes = parse_latex(input);
            let [MNode::EqArr { rows }] = &nodes[..] else { panic!("{input} -> {nodes:#?}") };
            assert_eq!(rows.len(), expected_rows, "{input}");
            assert!(crate::math::has_number_mark(&rows[0]), "{input} -> {nodes:#?}");
            let tex = to_latex(&nodes);
            assert_eq!(tex, expected_tex, "{input}");
            assert!(tex.contains(r"\tag{A\&B}") || tex.contains(r"\tag*{A\&B}"), "{input} -> {tex}");
            assert_eq!(parse_latex(&tex), nodes, "{input} round-trip via {tex}");
        }
        // Counter-check: unescaped alignment `&` after `#` in a model row still falls back.
        let docx_single = vec![MNode::EqArr { rows: vec![vec![MNode::Run(MRun::new("a# (1)&=b"))]] }];
        assert_eq!(to_latex(&docx_single), r"a\# (1)\&=b");
    }

    #[test]
    fn escaped_space_in_raw_arg_is_single_space() {
        for (input, expected_tex) in [(r"x=1\tag{A\ B}", r"x=1\tag{A B}"), (r"x=1\tag*{A\ B}", r"x=1\tag*{A B}"), (r"\text{A\ B}", r"\text{A B}")] {
            let nodes = parse_latex(input);
            let tex = to_latex(&nodes);
            assert_eq!(tex, expected_tex, "{input}");
            assert_eq!(parse_latex(&tex), nodes, "{input} round-trip via {tex}");
        }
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
}
