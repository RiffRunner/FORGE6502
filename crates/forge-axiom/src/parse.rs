use super::*;
mod incremental;
pub use incremental::{Frontend, ParseStats};
#[derive(Clone, Debug, Serialize)]
pub struct Program {
    pub enums: BTreeMap<String, u16>,
    pub layouts: BTreeMap<String, Vec<(String, Ty)>>,
    pub packed: BTreeMap<String, (String, Option<u16>)>,
    pub target: BTreeMap<String, String>,
    pub vectors: Option<String>,
    pub globals: Vec<Global>,
    pub functions: Vec<Function>,
    pub assembly: Vec<(Span, String)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub graphics: Vec<ChrAsset>,
    pub assertions: Vec<Expr>,
}
#[derive(Clone, Debug, Serialize)]
pub struct ChrAsset {
    pub span: Span,
    pub bank: u16,
    pub offset: u16,
    pub path: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Global {
    pub span: Span,
    pub kind: String,
    pub name: String,
    pub ty: Ty,
    pub count: Option<u16>,
    pub init: Vec<Expr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<Table>,
    pub attrs: Attrs,
}
#[derive(Clone, Debug, Serialize)]
pub struct Table {
    pub index: String,
    pub expression: Expr,
}
#[derive(Clone, Debug, Serialize)]
pub struct Function {
    pub span: Span,
    pub native: bool,
    pub name: String,
    pub args: Vec<(String, Ty)>,
    pub ret: Option<Ty>,
    pub body: Vec<Stmt>,
    pub attrs: Attrs,
}
pub type Attrs = BTreeMap<String, String>;
#[derive(Clone, Debug, Serialize)]
pub struct Stmt {
    pub span: Span,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub rare: bool,
    pub op: Op,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Placement {
    Auto,
    Zp,
    Ram,
    A,
    X,
    Y,
}
#[derive(Clone, Debug, Serialize)]
pub enum Op {
    Local(Placement, String, Ty, Expr),
    Set(Expr, String, Expr),
    Call(Expr),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    While(Option<Expr>, Vec<Stmt>),
    Repeat(u16, Vec<Stmt>),
    IndexedRepeat(u16, String, Vec<Stmt>),
    Break,
    Continue,
    Return(Option<Expr>),
    Asm(String),
    Label(String),
    Assert(Expr),
    Match(Expr, Vec<(Expr, Vec<Stmt>)>, Vec<Stmt>),
}
#[derive(Clone, Debug, Serialize)]
pub struct Expr {
    pub span: Span,
    pub kind: Kind,
}
#[derive(Clone, Debug, Serialize)]
pub enum Kind {
    Num(i32),
    EnumValue(Ty, i32),
    Var(String),
    Index(String, Box<Expr>),
    Window(String, Box<Expr>, Box<Expr>),
    Invoke(String, Vec<Expr>),
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
}
#[derive(Clone, Debug)]
pub(super) struct Token {
    pub text: String,
    pub span: Span,
}
pub(super) fn lex(src: &str) -> Result<Vec<Token>> {
    if src.len() > 8 * 1024 * 1024 {
        return err(Span::default(), "E0021", "AXIOM unit exceeds 8 MiB");
    }
    let b = src.as_bytes();
    let mut i = 0;
    let mut line = 1;
    let mut col = 1;
    let mut out = vec![];
    let mut raw = false;
    while i < b.len() {
        let s = i;
        let span = Span {
            start: i,
            end: i + 1,
            line,
            column: col,
        };
        let mut emit = true;
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && !matches!(b[i], b'"' | b'\n' | b'\r') {
                    i += 1
                }
                if b.get(i) != Some(&b'"') {
                    return err(span, "E0030", "unterminated path");
                }
                i += 1;
            }
            b' ' | b'\t' | b'\r' | b'\n' => {
                i += 1;
                emit = false
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1
                }
                emit = false
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && &b[i..i + 2] != b"*/" {
                    i += 1
                }
                if i + 1 >= b.len() {
                    return err(span, "E0001", "unterminated comment");
                }
                i += 2;
                emit = false
            }
            b'{' if raw => {
                i += 1;
                let mut quote = false;
                let mut comment = false;
                while i < b.len() {
                    match b[i] {
                        b'\n' => comment = false,
                        b';' if !quote => comment = true,
                        b'"' if !comment => quote = !quote,
                        b'}' if !quote && !comment => break,
                        _ => {}
                    }
                    i += 1
                }
                if i == b.len() {
                    return err(span, "E0002", "unterminated assembly block");
                }
                i += 1
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'0'..=b'9' | b'$' => {
                i += 1;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.')
                {
                    i += 1
                }
            }
            _ => {
                let len = [
                    "*%=", "*|=", "*?=", "/=", "%=", "+%=", "-%=", "+|=", "-|=", "+?=", "-?=",
                    "<<=", ">>=", "->", "==", "!=", "<=", ">=", "&&", "||", "<<", ">>", "+%", "-%",
                    "+|", "-|", "+?", "-?", "&=", "|=", "^=", "*%", "*|", "*?",
                ]
                .iter()
                .find(|x| src[i..].starts_with(**x))
                .map_or(1, |x| x.len());
                if !b[i].is_ascii() || !b"~@(){}[];,:+-*/%=<>!&|^?".contains(&b[i]) {
                    return err(
                        Span {
                            end: i + src[i..].chars().next().unwrap().len_utf8(),
                            ..span
                        },
                        "E0003",
                        "invalid token",
                    );
                }
                i += len
            }
        }
        for &c in &b[s..i] {
            if c == b'\n' {
                line += 1;
                col = 1
            } else {
                col += 1
            }
        }
        if emit {
            if out.len() >= 524_288 {
                return err(span, "E0021", "AXIOM unit exceeds 524288 tokens");
            }
            let t = &src[s..i];
            raw = t == "asm";
            out.push(Token {
                text: t.into(),
                span: Span { end: i, ..span },
            })
        }
    }
    out.push(Token {
        text: String::new(),
        span: Span {
            start: i,
            end: i,
            line,
            column: col,
        },
    });
    Ok(out)
}
pub fn number(s: &str) -> Option<i32> {
    let s = s.replace('_', "");
    if let Some(h) = s.strip_prefix('$').or_else(|| s.strip_prefix("0x")) {
        i32::from_str_radix(h, 16).ok()
    } else if let Some(h) = s.strip_prefix("0b") {
        i32::from_str_radix(h, 2).ok()
    } else {
        s.parse().ok()
    }
}
pub fn parse(src: &str) -> Result<Program> {
    Parser {
        tokens: lex(src)?,
        pos: 0,
        depth: 0,
        enums: BTreeMap::new(),
        bodies: None,
    }
    .program()
}
struct Parser {
    bodies: Option<Vec<incremental::Body>>,
    enums: BTreeMap<String, u16>,
    tokens: Vec<Token>,
    pos: usize,
    depth: u16,
}
impl Parser {
    fn at(&self) -> &str {
        &self.tokens[self.pos].text
    }
    fn span(&self) -> Span {
        self.tokens[self.pos].span
    }
    fn next(&mut self) -> String {
        let t = self.at().to_owned();
        if !t.is_empty() {
            self.pos += 1
        }
        t
    }
    fn eat(&mut self, t: &str) -> bool {
        if self.at() == t {
            self.next();
            true
        } else {
            false
        }
    }
    fn need(&mut self, t: &str) -> Result<()> {
        if !self.eat(t) {
            return err(
                self.span(),
                "E0010",
                format!("expected '{t}', found '{}'", self.at()),
            );
        }
        Ok(())
    }
    fn ident(&mut self) -> Result<String> {
        if !self
            .at()
            .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        {
            return err(self.span(), "E0011", "expected identifier");
        }
        Ok(self.next())
    }
    fn integer(&mut self) -> Result<u16> {
        let sp = self.span();
        number(&self.next())
            .and_then(|n| n.try_into().ok())
            .ok_or_else(|| diag(sp, "E0012", "expected unsigned 16-bit literal"))
    }
    fn ty(&mut self) -> Result<Ty> {
        let sp = self.span();
        match self.next().as_str() {
            "u8" => Ok(Ty::U8),
            "i8" => Ok(Ty::I8),
            "u16" => Ok(Ty::U16),
            "i16" => Ok(Ty::I16),
            "bool" => Ok(Ty::Bool),
            "ptr8" => Ok(Ty::Ptr8),
            "q4" => Ok(Ty::Q4),
            "q8" => Ok(Ty::Q8),
            name if self.enums.contains_key(name) => Ok(Ty::Enum(self.enums[name])),
            _ => err(
                sp,
                "E0013",
                "expected bool, u8, i8, u16, i16, ptr8, q4, q8 or an enum",
            ),
        }
    }
    fn attrs(&mut self) -> Result<Attrs> {
        let mut a = Attrs::new();
        while self.eat("@") {
            let s = self.span();
            let key = self.ident()?;
            if key == "incbin" {
                return err(s, "E0030", "use = incbin(\"path\") on a ROM array");
            }
            let mut v = String::new();
            if self.eat("(") {
                while !self.eat(")") {
                    if self.at().is_empty() {
                        return err(s, "E0014", "unclosed attribute");
                    }
                    v += &self.next()
                }
            }
            if a.insert(key.clone(), v).is_some() {
                return err(s, "E0015", format!("duplicate @{key}"));
            }
        }
        Ok(a)
    }
    fn raw(&mut self) -> Result<String> {
        let s = self.span();
        let t = self.next();
        if !t.starts_with('{') || !t.ends_with('}') {
            return err(s, "E0016", "expected asm { ... }");
        }
        // Scope boundaries are emitted by the compiler. Accepting these
        // directives here would let inline assembly escape its opcode policy.
        for (i, line) in t.lines().enumerate() {
            let mut quoted = false;
            let mut directive = String::new();
            for ch in line.chars() {
                if ch == '"' {
                    quoted = !quoted;
                }
                if !quoted && ch == ';' {
                    break;
                }
                if !quoted {
                    directive.push(ch);
                }
            }
            let lower = directive.to_ascii_lowercase();
            if lower.contains(".explicit") || lower.contains(".endexplicit") {
                return err(
                    Span {
                        line: s.line + i,
                        ..s
                    },
                    "E0031",
                    "compiler assembly scope marker is reserved",
                );
            }
        }
        Ok(t[1..t.len() - 1].to_owned())
    }
    fn program(&mut self) -> Result<Program> {
        let mut p = Program {
            enums: BTreeMap::new(),
            layouts: BTreeMap::new(),
            packed: BTreeMap::new(),
            target: BTreeMap::new(),
            vectors: None,
            globals: vec![],
            functions: vec![],
            assembly: vec![],
            graphics: vec![],
            assertions: vec![],
        };
        let mut target = false;
        while !self.at().is_empty() {
            let mut attrs = self.attrs()?;
            let span = self.span();
            let kind = self.next();
            match kind.as_str() {
                "enum" | "bits" | "packed" => {
                    let n = self.ident()?;
                    if p.layouts.contains_key(&n)
                        || p.enums.contains_key(&n)
                        || matches!(
                            n.as_str(),
                            "u8" | "u16" | "i8" | "i16" | "bool" | "q4" | "q8" | "ptr8"
                        )
                    {
                        return err(span, "E0025", "type already defined");
                    }
                    self.need("{")?;
                    let id = u16::try_from(self.enums.len())
                        .map_err(|_| diag(span, "E0025", "too many types"))?;
                    let mut fields = vec![];
                    let mut seen = BTreeSet::new();
                    let mut value = 0i32;
                    let mut assigned = BTreeSet::new();
                    while !self.eat("}") {
                        let s = self.span();
                        let field = self.ident()?;
                        if !seen.insert(field.clone()) {
                            return err(s, "E0026", "duplicate field");
                        }
                        if kind == "packed" {
                            self.need(":")?;
                            fields.push((field, self.ty()?));
                        } else {
                            if self.eat("=") {
                                value = i32::from(self.integer()?)
                            }
                            if value > if kind == "bits" { 7 } else { 255 }
                                || !assigned.insert(value)
                            {
                                return err(s, "E0027", "invalid or duplicate discriminant");
                            }
                            let (ty, v) = if kind == "bits" {
                                (Ty::U8, Kind::Num(1 << value))
                            } else {
                                (Ty::Enum(id), Kind::EnumValue(Ty::Enum(id), value))
                            };
                            p.globals.push(Global {
                                span: s,
                                kind: "const".into(),
                                name: format!("{n}.{field}"),
                                ty,
                                count: None,
                                init: vec![Expr { span: s, kind: v }],
                                table: None,
                                attrs: Attrs::new(),
                            });
                            value += 1;
                        }
                        if !self.eat(",") {
                            self.need("}")?;
                            break;
                        }
                    }
                    if seen.is_empty() {
                        return err(span, "E0028", "empty type");
                    }
                    if kind == "packed" {
                        p.layouts.insert(n, fields);
                    } else if kind == "enum" {
                        self.enums.insert(n.clone(), id);
                        p.enums.insert(n, id);
                    }
                }
                "target" => {
                    if target {
                        return err(span, "E0017", "duplicate target");
                    }
                    target = true;
                    p.vectors = attrs.remove("vectors");
                    if let Some(names) = &p.vectors
                        && (names.split(',').count() != 3
                            || names.split(',').any(|n| {
                                !n.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                                    || !n.bytes().all(|b| {
                                        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.')
                                    })
                            }))
                    {
                        return err(
                            span,
                            "E0134",
                            "use @vectors(nmi_label, reset_label, irq_label)",
                        );
                    }
                    self.need("nes")?;
                    self.need("{")?;
                    while !self.eat("}") {
                        let k = self.ident()?;
                        self.need("=")?;
                        let v = self.next();
                        if p.target.insert(k.clone(), v).is_some() {
                            return err(span, "E0018", format!("duplicate setting {k}"));
                        }
                        self.eat(";");
                    }
                }
                "chr" => {
                    self.need("(")?;
                    let bank = self.integer()?;
                    self.need(",")?;
                    let offset = self.integer()?;
                    self.need(")")?;
                    self.need("=")?;
                    self.need("incbin")?;
                    self.need("(")?;
                    let path = self.next();
                    if !path.starts_with('"')
                        || path.len() < 3
                        || path.contains(';')
                        || path.contains('\0')
                    {
                        return err(span, "E0030", "chr requires a quoted, nonempty binary path");
                    }
                    self.need(")")?;
                    p.graphics.push(ChrAsset {
                        span,
                        bank,
                        offset,
                        path: path[1..path.len() - 1].to_owned(),
                    });
                }
                "zp" | "ram" | "reg" | "const" | "rom" | "sram" => {
                    let name = self.ident()?;
                    self.need(":")?;
                    let arr = self.eat("[");
                    if let Some(fields) = p.layouts.get(self.at()) {
                        if !matches!(kind.as_str(), "ram" | "sram" | "zp") {
                            return err(span, "E0029", "packed values require mutable storage");
                        }
                        let len = fields
                            .iter()
                            .try_fold(0u16, |a, (_, t)| a.checked_add(t.bytes()))
                            .ok_or_else(|| diag(span, "E0029", "packed value too large"))?;
                        let layout = self.next();
                        let count = if arr {
                            self.need(";")?;
                            let c = self.integer()?;
                            self.need("]")?;
                            Some(c)
                        } else {
                            None
                        };
                        let len = len
                            .checked_mul(count.unwrap_or(1))
                            .ok_or_else(|| diag(span, "E0029", "packed array too large"))?;
                        p.packed.insert(name.clone(), (layout, count));
                        p.globals.push(Global {
                            span,
                            kind,
                            name,
                            ty: Ty::U8,
                            count: Some(len),
                            init: vec![],
                            table: None,
                            attrs,
                        });
                        self.eat(";");
                        continue;
                    }
                    let ty = self.ty()?;
                    let count = if arr {
                        self.need(";")?;
                        let n = self.integer()?;
                        self.need("]")?;
                        Some(n)
                    } else {
                        None
                    };
                    let mut init = vec![];
                    let mut table = None;
                    if self.eat("=") {
                        if kind == "rom" && arr && self.eat("incbin") {
                            self.need("(")?;
                            let path = self.next();
                            if ty != Ty::U8
                                || !path.starts_with('"')
                                || path.len() < 3
                                || path.contains(';')
                                || attrs.contains_key("incbin")
                            {
                                return err(
                                    span,
                                    "E0030",
                                    "incbin requires a u8 ROM array and a quoted file path",
                                );
                            }
                            attrs.insert("incbin".into(), path);
                            self.need(")")?;
                        } else if arr && kind != "reg" && self.eat("table") {
                            self.need("(")?;
                            let index = self.ident()?;
                            self.need(",")?;
                            let expression = self.expr(0)?;
                            self.need(")")?;
                            table = Some(Table { index, expression });
                        } else if arr && kind != "reg" {
                            self.need("[")?;
                            while !self.eat("]") {
                                init.push(self.expr(0)?);
                                if !self.eat(",") {
                                    self.need("]")?;
                                    break;
                                }
                            }
                        } else {
                            init.push(self.expr(0)?)
                        }
                    }
                    p.globals.push(Global {
                        span,
                        kind,
                        name,
                        ty,
                        count,
                        init,
                        table,
                        attrs,
                    });
                    self.eat(";");
                    continue;
                }
                "asm" => p.assembly.push((span, self.raw()?)),
                "assert" => p.assertions.push(self.expr(0)?),
                "fn" | "native" => {
                    let native = kind == "native";
                    if native {
                        self.need("fn")?;
                    }
                    let name = self.ident()?;
                    let mut args = vec![];
                    self.need("(")?;
                    while !self.eat(")") {
                        let n = self.ident()?;
                        self.need(":")?;
                        args.push((n, self.ty()?));
                        if !self.eat(",") {
                            self.need(")")?;
                            break;
                        }
                    }
                    let ret = if self.eat("->") {
                        Some(self.ty()?)
                    } else {
                        None
                    };
                    let body = if native {
                        self.need(";")?;
                        vec![]
                    } else {
                        let start = self.pos;
                        let body = self.block()?;
                        if let Some(spans) = &mut self.bodies {
                            spans.push(incremental::Body {
                                open: self.tokens[start].span,
                                close: self.tokens[self.pos - 1].span,
                                tokens: self.pos - start,
                                index: p.functions.len(),
                                enums: self.enums.len(),
                            });
                        }
                        body
                    };
                    p.functions.push(Function {
                        span,
                        native,
                        name,
                        args,
                        ret,
                        body,
                        attrs,
                    });
                    self.eat(";");
                    continue;
                }
                _ => return err(span, "E0019", format!("unknown declaration '{kind}'")),
            }
            if !attrs.is_empty() {
                return err(span, "E0020", "attribute not supported here");
            }
            self.eat(";");
        }
        Ok(p)
    }
    fn enter(&mut self) -> Result<()> {
        self.depth += 1;
        if self.depth > 64 {
            return err(self.span(), "E0021", "nesting limit exceeded");
        }
        Ok(())
    }
    fn block(&mut self) -> Result<Vec<Stmt>> {
        self.enter()?;
        self.need("{")?;
        let mut b = vec![];
        while !self.eat("}") {
            b.push(self.stmt()?);
            self.eat(";");
        }
        self.depth -= 1;
        Ok(b)
    }
    fn stmt(&mut self) -> Result<Stmt> {
        let span = self.span();
        let rare = self.eat("@");
        if rare {
            self.need("rare")?;
            if self.at() != "if" {
                return err(span, "E0236", "@rare can only mark a conditional statement");
            }
        }
        let op = match self.at() {
            "local" => {
                self.next();
                let place = if self.eat("zp") {
                    Placement::Zp
                } else if self.eat("ram") {
                    Placement::Ram
                } else if self.at() == "reg"
                    && self.tokens.get(self.pos + 1).is_some_and(|t| t.text == "(")
                {
                    self.next();
                    self.need("(")?;
                    let span = self.span();
                    let register = match self.next().as_str() {
                        "a" => Placement::A,
                        "x" => Placement::X,
                        "y" => Placement::Y,
                        _ => {
                            return err(
                                span,
                                "E0234",
                                "use local reg(a), local reg(x) or local reg(y) for a byte transfer",
                            );
                        }
                    };
                    self.need(")")?;
                    register
                } else {
                    Placement::Auto
                };
                let name = self.ident()?;
                self.need(":")?;
                let ty = self.ty()?;
                self.need("=")?;
                Op::Local(place, name, ty, self.expr(0)?)
            }
            "if" => {
                self.enter()?;
                self.next();
                let c = self.expr(0)?;
                let a = self.block()?;
                let b = if self.eat("else") {
                    if self.at() == "if" {
                        vec![self.stmt()?]
                    } else {
                        self.block()?
                    }
                } else {
                    vec![]
                };
                self.depth -= 1;
                Op::If(c, a, b)
            }
            "match" => {
                self.next();
                let selector = self.expr(0)?;
                self.need("{")?;
                let mut arms = vec![];
                while self.eat("case") {
                    arms.push((self.expr(0)?, self.block()?));
                }
                self.need("else")?;
                let other = self.block()?;
                self.need("}")?;
                Op::Match(selector, arms, other)
            }
            "while" => {
                self.next();
                Op::While(Some(self.expr(0)?), self.block()?)
            }
            "loop" => {
                self.next();
                Op::While(None, self.block()?)
            }
            "repeat" => {
                self.next();
                let count = self.integer()?;
                if self.eat("as") {
                    Op::IndexedRepeat(count, self.ident()?, self.block()?)
                } else {
                    Op::Repeat(count, self.block()?)
                }
            }
            "break" => {
                self.next();
                Op::Break
            }
            "continue" => {
                self.next();
                Op::Continue
            }
            "return" => {
                self.next();
                Op::Return(if matches!(self.at(), ";" | "}") {
                    None
                } else {
                    Some(self.expr(0)?)
                })
            }
            "assert" => {
                self.next();
                Op::Assert(self.expr(0)?)
            }
            "asm" => {
                self.next();
                Op::Asm(self.raw()?)
            }
            "label" => {
                self.next();
                Op::Label(self.ident()?)
            }
            _ => {
                let lhs = self.expr(0)?;
                if matches!(
                    self.at(),
                    "=" | "+%="
                        | "-%="
                        | "+|="
                        | "-|="
                        | "*%="
                        | "*|="
                        | "*?="
                        | "/="
                        | "%="
                        | "+?="
                        | "-?="
                        | "&="
                        | "|="
                        | "^="
                        | "<<="
                        | ">>="
                ) {
                    Op::Set(lhs, self.next(), self.expr(0)?)
                } else if matches!(lhs.kind, Kind::Invoke(..)) {
                    Op::Call(lhs)
                } else {
                    return err(self.span(), "E0022", "expected assignment or function call");
                }
            }
        };
        Ok(Stmt {
            rare,
            span: Span {
                end: self.tokens[self.pos - 1].span.end,
                ..span
            },
            op,
        })
    }
    fn expr(&mut self, min: u8) -> Result<Expr> {
        self.enter()?;
        let span = self.span();
        let mut left = match self.at() {
            "(" => {
                self.next();
                let e = self.expr(0)?;
                self.need(")")?;
                e.kind
            }
            "!" | "~" | "-" => Kind::Unary(self.next(), Box::new(self.expr(12)?)),
            t if t.starts_with(|c: char| c.is_ascii_digit() || c == '$') => Kind::Num(
                number(&self.next())
                    .ok_or_else(|| diag(span, "E0023", "invalid integer literal"))?,
            ),
            _ => {
                let n = self.ident()?;
                if self.eat("(") {
                    let mut args = vec![];
                    while !self.eat(")") {
                        args.push(self.expr(0)?);
                        if !self.eat(",") {
                            self.need(")")?;
                            break;
                        }
                    }
                    Kind::Invoke(n, args)
                } else if self.eat("[") {
                    let idx = self.expr(0)?;
                    let index = if self.eat(",") {
                        Kind::Window(n, Box::new(idx), Box::new(self.expr(0)?))
                    } else {
                        Kind::Index(n, Box::new(idx))
                    };
                    self.need("]")?;
                    index
                } else {
                    Kind::Var(n)
                }
            }
        };
        let mut count = 0;
        loop {
            let expr = Expr {
                span: Span {
                    end: self.tokens[self.pos - 1].span.end,
                    ..span
                },
                kind: left,
            };
            let prec = match self.at() {
                "||" => 1,
                "&&" => 2,
                "==" | "!=" => 3,
                "<" | "<=" | ">" | ">=" => 4,
                "|" => 5,
                "^" => 6,
                "&" => 7,
                "<<" | ">>" => 8,
                "+%" | "-%" | "+|" | "-|" | "+?" | "-?" | "+" | "-" => 9,
                "*%" | "*|" | "*?" | "*" | "/" | "%" => 10,
                _ => 0,
            };
            if prec == 0 || prec < min {
                self.depth -= 1;
                if min == 0 {
                    validate_depth(&expr, 0)?;
                }
                return Ok(expr);
            }
            count += 1;
            if count > 64 {
                return err(span, "E0021", "expression too long");
            }
            let op = self.next();
            let right = self.expr(prec + 1)?;
            left = Kind::Binary(op, Box::new(expr), Box::new(right))
        }
    }
}

// The parser's recursion limit alone misses left-associated infix chains.
fn validate_depth(e: &Expr, level: usize) -> Result<()> {
    if level > 64 {
        return err(e.span, "E0021", "expression tree exceeds 64 levels");
    }
    match &e.kind {
        Kind::Unary(_, a) | Kind::Index(_, a) => validate_depth(a, level + 1)?,
        Kind::Binary(_, a, b) | Kind::Window(_, a, b) => {
            validate_depth(a, level + 1)?;
            validate_depth(b, level + 1)?;
        }
        Kind::Invoke(_, args) => {
            for arg in args {
                validate_depth(arg, level + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}
