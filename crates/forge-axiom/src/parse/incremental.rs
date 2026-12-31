//! Single-document syntax reuse for persistent compilation. The input is the
//! expanded translation unit. Compare literal bytes on both sides of a pair of
//! previously parsed braces. If the new interior doesn't parse as exactly one
//! block, run the ordinary parser for its whole-file diagnostic and limits.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Body {
    pub open: Span,
    pub close: Span,
    pub index: usize,
    pub tokens: usize,
    pub enums: usize,
}

#[derive(Default, Clone, Debug, Serialize)]
pub struct ParseStats {
    pub mode: &'static str,
    pub parsed_bytes: usize,
    pub unit_bytes: usize,
    pub reused_bodies: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
}

#[derive(Default)]
pub struct Frontend {
    snapshot: Option<Snapshot>,
    stats: ParseStats,
}
struct Snapshot {
    text: String,
    syntax: Program,
    bodies: Vec<Body>,
    tokens: usize,
}

impl Frontend {
    pub fn stats(&self) -> &ParseStats {
        &self.stats
    }
    pub fn parse(&mut self, text: &str) -> Result<&Program> {
        let stats = self.snapshot.as_mut().and_then(|old| old.try_edit(text));
        self.stats = if let Some(hit) = stats {
            hit
        } else {
            let mut parser = Parser {
                tokens: lex(text)?,
                pos: 0,
                depth: 0,
                enums: BTreeMap::new(),
                bodies: Some(vec![]),
            };
            let syntax = parser.program()?;
            self.snapshot = Some(Snapshot {
                text: text.into(),
                syntax,
                bodies: parser.bodies.unwrap(),
                tokens: parser.tokens.len() - 1,
            });
            ParseStats {
                mode: "full",
                parsed_bytes: text.len(),
                unit_bytes: text.len(),
                ..ParseStats::default()
            }
        };
        Ok(&self.snapshot.as_ref().unwrap().syntax)
    }
}

impl Snapshot {
    fn try_edit(&mut self, text: &str) -> Option<ParseStats> {
        if text.len() > 8 * 1024 * 1024 {
            return None;
        }
        if self.text == text {
            return Some(ParseStats {
                mode: "unchanged",
                unit_bytes: text.len(),
                reused_bodies: self.bodies.len(),
                ..ParseStats::default()
            });
        }
        // The first difference can be inside a UTF-8 character. Only use it
        // for index comparison. All string slices are at verified boundaries.
        let prefix = common_prefix(self.text.as_bytes(), text.as_bytes());
        let at = self
            .bodies
            .partition_point(|b| b.open.end <= prefix)
            .checked_sub(1)?;
        let old = self.bodies[at];
        if prefix > old.close.start {
            return None;
        }
        let tail = &self.text[old.close.start..];
        let end = text.len().checked_sub(tail.len())?;
        if end < prefix || !text.ends_with(tail) {
            return None;
        }
        let block = text.get(old.open.start..end + 1)?;
        let mut tokens = lex(block).ok()?;
        let count = tokens.len() - 1;
        let total = self.tokens - old.tokens + count;
        if total > 524_288 {
            return None;
        }
        for token in &mut tokens {
            let s = &mut token.span;
            s.start += old.open.start;
            s.end += old.open.start;
            if s.line == 1 {
                s.column += old.open.column - 1;
            }
            s.line += old.open.line - 1;
        }
        let close = tokens.get(count.checked_sub(1)?)?.span;
        // Preserve enum visibility at this declaration, including the case
        // where the body starts using a type declared much later in the unit.
        let enums = self
            .syntax
            .enums
            .iter()
            .filter(|(_, i)| usize::from(**i) < old.enums)
            .map(|(name, i)| (name.clone(), *i))
            .collect();
        let mut parser = Parser {
            tokens,
            pos: 0,
            depth: 0,
            enums,
            bodies: None,
        };
        let body = parser.block().ok()?;
        if parser.pos != count || close.start != end || close.end != end + 1 {
            return None;
        }
        // Commit only after checking the complete replacement. Subsequent
        // semantic validation and placement always run against current inputs.
        let name = self.syntax.functions[old.index].name.clone();
        if close != old.close {
            let update = Shift {
                old: old.close,
                new: close,
            };
            update.tail(&mut self.syntax, old.index);
            for b in &mut self.bodies[at + 1..] {
                update.span(&mut b.open);
                update.span(&mut b.close);
            }
        }
        self.syntax.functions[old.index].body = body;
        self.bodies[at].close = close;
        self.bodies[at].tokens = count;
        self.tokens = total;
        self.text.clear();
        self.text.push_str(text);
        Some(ParseStats {
            mode: "body",
            unit_bytes: text.len(),
            parsed_bytes: block.len(),
            reused_bodies: self.bodies.len() - 1,
            function: Some(name),
        })
    }
}

fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len());
    let mut i = 0;
    while i + 64 <= n && a[i..i + 64] == b[i..i + 64] {
        i += 64;
    }
    while i < n && a[i] == b[i] {
        i += 1;
    }
    i
}

/// Rebase everything that starts after the replaced function. The old and
/// new closing braces anchor both absolute byte positions and line numbers.
/// Columns shift only for tokens on the original closing brace's line.
struct Shift {
    old: Span,
    new: Span,
}
impl Shift {
    fn span(&self, s: &mut Span) {
        if s.start < self.old.end {
            return;
        }
        s.start = s.start - self.old.start + self.new.start;
        s.end = s.end - self.old.start + self.new.start;
        if s.line == self.old.line {
            s.column = s.column - self.old.column + self.new.column;
        }
        s.line = s.line - self.old.line + self.new.line;
    }
    fn tail(&self, p: &mut Program, index: usize) {
        for g in &mut p.globals {
            if g.span.start < self.old.end {
                continue;
            }
            self.span(&mut g.span);
            for e in &mut g.init {
                self.expr(e);
            }
            if let Some(t) = &mut g.table {
                self.expr(&mut t.expression);
            }
        }
        for f in &mut p.functions[index + 1..] {
            self.span(&mut f.span);
            self.stmts(&mut f.body);
        }
        for asset in &mut p.graphics {
            self.span(&mut asset.span);
        }
        for (s, _) in &mut p.assembly {
            self.span(s);
        }
        for e in &mut p.assertions {
            self.expr(e);
        }
    }
    fn stmts(&self, stmts: &mut [Stmt]) {
        for s in stmts {
            self.span(&mut s.span);
            match &mut s.op {
                Op::Local(_, _, _, v) | Op::Call(v) | Op::Assert(v) | Op::Return(Some(v)) => {
                    self.expr(v)
                }
                Op::Set(a, _, b) => {
                    self.expr(a);
                    self.expr(b);
                }
                Op::If(v, a, b) => {
                    self.expr(v);
                    self.stmts(a);
                    self.stmts(b);
                }
                Op::While(test, body) => {
                    if let Some(e) = test {
                        self.expr(e);
                    }
                    self.stmts(body);
                }
                Op::Repeat(_, body) | Op::IndexedRepeat(_, _, body) => self.stmts(body),
                Op::Match(v, cases, other) => {
                    self.expr(v);
                    for (e, body) in cases {
                        self.expr(e);
                        self.stmts(body);
                    }
                    self.stmts(other);
                }
                Op::Return(None) | Op::Break | Op::Continue | Op::Asm(_) | Op::Label(_) => {}
            }
        }
    }
    fn expr(&self, e: &mut Expr) {
        self.span(&mut e.span);
        match &mut e.kind {
            Kind::Num(_) | Kind::EnumValue(_, _) | Kind::Var(_) => {}
            Kind::Index(_, a) | Kind::Unary(_, a) => self.expr(a),
            Kind::Window(_, a, b) | Kind::Binary(_, a, b) => {
                self.expr(a);
                self.expr(b);
            }
            Kind::Invoke(_, args) => {
                for arg in args {
                    self.expr(arg);
                }
            }
        }
    }
}
