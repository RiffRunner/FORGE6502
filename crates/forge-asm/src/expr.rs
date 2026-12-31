//! Bounded expression parser. Store postfix tokens in the object so malicious
//! nesting cannot overflow the linker stack or serde's recursion limit.
use super::*;

// Longest prefixes first. Share the grammar with serialized IR validation.
const BINARY: [(&str, u8); 20] = [
    ("||", 1),
    ("&&", 2),
    ("==", 6),
    ("!=", 6),
    ("<>", 6),
    ("<=", 7),
    (">=", 7),
    ("<<", 8),
    (">>", 8),
    ("|", 3),
    ("^", 4),
    ("&", 5),
    ("=", 6),
    ("<", 7),
    (">", 7),
    ("+", 9),
    ("-", 9),
    ("*", 10),
    ("/", 10),
    ("%", 10),
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Expr(#[serde(deserialize_with = "limits::bounded_vec::<_,_,1024>")] Vec<Token>);

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Token {
    Pc,
    Integer(i64),
    Symbol(String),
    Bank(String),
    // The parser keeps explicitly rooted names distinct until the namespace
    // has seen all declarations. No new object-format tokens are needed.
    #[serde(skip)]
    Root(String, bool),
    Unary(char),
    Binary(String),
}

impl Expr {
    pub(crate) fn constant(value: i64) -> Self {
        Self(vec![Token::Integer(value)])
    }
    pub(crate) fn literal(&self) -> bool {
        matches!(self.0.as_slice(), [Token::Integer(_)])
    }
    pub(crate) fn parse(
        text: &str,
        scope: &str,
        counters: &[(String, i64)],
        anonymous: usize,
    ) -> Result<Self, String> {
        // Common literal operands and bare symbols need only one token.
        // Keep complex syntax on the general parser with its diagnostics.
        if let Some(hex) = text.strip_prefix('$')
            && !hex.is_empty()
            && hex.bytes().all(|b| b.is_ascii_hexdigit())
            && let Ok(n) = i64::from_str_radix(hex, 16)
        {
            return Ok(Self::constant(n));
        }
        if counters.is_empty() && valid_name(text) {
            return Ok(Self(vec![Token::Symbol(scoped(text, scope))]));
        }
        let mut parser = Parser {
            rest: text,
            scope,
            counters,
            anonymous,
            tokens: vec![],
        };
        parser.expression(0, 0)?;
        parser.skip();
        if parser.tokens.len() > 1024 {
            return Err("expression exceeds token limit".into());
        }
        if !parser.rest.is_empty() {
            return Err(format!(
                "unexpected input '{}' after expression",
                parser.rest
            ));
        }
        Ok(Self(parser.tokens))
    }

    pub(crate) fn symbols(&self) -> impl Iterator<Item = &str> {
        self.0.iter().filter_map(|t| {
            if let Token::Symbol(s) | Token::Bank(s) | Token::Root(s, _) = t {
                Some(s.as_str())
            } else {
                None
            }
        })
    }

    /// Check the kind of a direct bank(label) before numeric evaluation
    /// erases it. Named integer constants can also name literal bank IDs.
    pub(crate) fn check_selection(
        &self,
        banks: &Banks,
        pc: Origin,
        prg: bool,
    ) -> Result<(), String> {
        for token in &self.0 {
            if let Token::Bank(label) = token
                && matches!(
                    (banks.get(label), prg),
                    (Some(Origin::Prg(_)), false) | (Some(Origin::Chr(_)), true)
                )
            {
                return Err(format!("bank({label}) selects the wrong ROM region"));
            }
        }
        if self.origin(banks, pc) != Origin::Scalar {
            return Err(
                "bank selection needs a bank number. Use bank(label) for an address".into(),
            );
        }
        Ok(())
    }

    /// Conservative address provenance, independent of the numeric value.
    /// Address differences within one bank and comparisons yield scalars.
    /// Combining conflicting banks remains ambiguous through alias chains.
    pub(crate) fn origin(&self, banks: &Banks, pc: Origin) -> Origin {
        use Origin::{Mixed, Scalar};
        let mut stack = Vec::new();
        for token in &self.0 {
            let source = match token {
                Token::Pc => pc,
                Token::Symbol(s) | Token::Root(s, false) => banks.get(s).copied().unwrap_or(Scalar),
                Token::Bank(_) | Token::Root(_, true) | Token::Integer(_) => Scalar,
                Token::Unary(op) => {
                    let v = stack.pop().unwrap_or(Mixed);
                    if *op == '!' { Scalar } else { v }
                }
                Token::Binary(op) => {
                    let b = stack.pop().unwrap_or(Mixed);
                    let a = stack.pop().unwrap_or(Mixed);
                    match op.as_str() {
                        "&&" | "||" | "==" | "=" | "!=" | "<>" | "<" | ">" | "<=" | ">=" => Scalar,
                        "-" if a == b && a != Mixed => Scalar,
                        _ if a == b || b == Scalar => a,
                        _ if a == Scalar => b,
                        _ => Mixed,
                    }
                }
            };
            if self.0.len() == 1 {
                return source;
            }
            stack.push(source);
        }
        stack.pop().unwrap_or(Mixed)
    }

    /// Validate postfix structure without evaluating forward references.
    /// Include duplicated source names in the relocation report budget.
    pub(crate) fn cost(&self, file_len: usize) -> Result<usize, &'static str> {
        if self.0.is_empty() || self.0.len() > 1024 {
            return Err("relocation expression has invalid token count");
        }
        let mut depth = 0;
        let mut cost = self.0.len() * 48 + 24;
        for token in &self.0 {
            match token {
                Token::Symbol(s) | Token::Bank(s) | Token::Root(s, _) => {
                    if !valid_scoped_name(s) {
                        return Err("invalid relocation symbol");
                    }
                    cost += s.len() + file_len + 96;
                    depth += 1;
                }
                Token::Pc | Token::Integer(_) => depth += 1,
                Token::Unary('+' | '-' | '!' | '~' | '<' | '>') if depth >= 1 => (),
                Token::Binary(s) if depth >= 2 && BINARY.iter().any(|(op, _)| op == s) => {
                    depth -= 1
                }
                _ => return Err("invalid relocation expression"),
            }
        }
        if depth != 1 {
            return Err("invalid relocation expression");
        }
        Ok(cost)
    }

    pub(crate) fn needs_pc(&self) -> bool {
        self.0.iter().any(|t| matches!(t, Token::Pc))
    }

    pub(crate) fn unresolved_local(&self) -> Option<&str> {
        self.0.iter().find_map(|token| match token {
            Token::Symbol(name) | Token::Bank(name)
                if !name.contains(['.', '@']) && !archive::macro_local(name) =>
            {
                Some(name.as_str())
            }
            _ => None,
        })
    }

    pub(crate) fn map_names(&mut self, map: impl Fn(&mut String), finish: bool) {
        for token in &mut self.0 {
            match token {
                Token::Symbol(name) | Token::Bank(name) => map(name),
                Token::Root(name, bank) if finish => {
                    let raw = std::mem::take(name);
                    *token = if *bank {
                        Token::Bank(raw)
                    } else {
                        Token::Symbol(raw)
                    };
                }
                _ => (),
            }
        }
    }

    pub(crate) fn eval(&self, pc: usize, symbols: &Values, banks: &Banks) -> Result<i64, String> {
        // Most instructions carry a single integer or symbol relocation.
        // Do not allocate a postfix evaluation stack for these expressions.
        let mut stack = Vec::new();
        let pop = |s: &mut Vec<i64>| {
            s.pop()
                .ok_or_else(|| "invalid relocation expression".to_string())
        };
        for t in &self.0 {
            let value = match t {
                Token::Integer(n) => *n,
                Token::Pc => pc as i64,
                Token::Symbol(s) | Token::Root(s, false) => *symbols
                    .get(s)
                    .ok_or_else(|| format!("undefined symbol '{s}'"))?,
                Token::Bank(s) | Token::Root(s, true) => banks
                    .get(s)
                    .and_then(|origin| origin.bank())
                    .ok_or_else(|| format!("unknown bank of '{s}'"))?
                    as i64,
                Token::Unary(op) => {
                    let n = pop(&mut stack)?;
                    match op {
                        '+' => n,
                        '-' => n.checked_neg().ok_or("integer overflow")?,
                        '!' => i64::from(n == 0),
                        '~' => !n,
                        '<' => n & 255,
                        '>' => (n >> 8) & 255,
                        _ => return Err("invalid unary operator in object".into()),
                    }
                }
                Token::Binary(op) => {
                    let b = pop(&mut stack)?;
                    let a = pop(&mut stack)?;
                    match op.as_str() {
                        "+" => a.checked_add(b),
                        "-" => a.checked_sub(b),
                        "*" => a.checked_mul(b),
                        "/" if b == 0 => return Err("division by zero".into()),
                        "%" if b == 0 => return Err("remainder by zero".into()),
                        "/" => a.checked_div(b),
                        "%" => a.checked_rem(b),
                        "<<" if (0..64).contains(&b) => i64::try_from(i128::from(a) << b).ok(),
                        ">>" if (0..64).contains(&b) => a.checked_shr(b as u32),
                        "<<" | ">>" => return Err("shift outside 0..63".into()),
                        "&" => Some(a & b),
                        "|" => Some(a | b),
                        "^" => Some(a ^ b),
                        "&&" => Some(i64::from(a != 0 && b != 0)),
                        "||" => Some(i64::from(a != 0 || b != 0)),
                        "==" | "=" => Some(i64::from(a == b)),
                        "!=" | "<>" => Some(i64::from(a != b)),
                        "<" => Some(i64::from(a < b)),
                        ">" => Some(i64::from(a > b)),
                        "<=" => Some(i64::from(a <= b)),
                        ">=" => Some(i64::from(a >= b)),
                        _ => return Err("invalid binary operator in object".into()),
                    }
                    .ok_or("integer overflow")?
                }
            };
            if self.0.len() == 1 {
                return Ok(value);
            }
            stack.push(value);
        }
        if stack.len() != 1 {
            return Err("invalid relocation expression".into());
        }
        Ok(stack[0])
    }
}

pub(crate) fn valid_name(s: &str) -> bool {
    s.len() <= 255 && valid_scoped_name(s)
}
pub(crate) fn valid_scoped_name(s: &str) -> bool {
    if s.len() > 510 {
        return false;
    }
    let mut c = s.chars();
    matches!(c.next(), Some('a'..='z' | 'A'..='Z' | '_' | '@' | '.')) && c.all(is_name_char)
}
pub(crate) fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '@' | '.')
}
pub(crate) fn scoped(name: &str, scope: &str) -> String {
    if name.starts_with('@') || name.starts_with('.') {
        format!("{scope}{name}")
    } else if name.contains("::") {
        name.replace("::", ".")
    } else {
        name.to_string()
    }
}

struct Parser<'a> {
    rest: &'a str,
    scope: &'a str,
    counters: &'a [(String, i64)],
    anonymous: usize,
    tokens: Vec<Token>,
}
impl<'a> Parser<'a> {
    fn skip(&mut self) {
        self.rest = self.rest.trim_start()
    }
    fn take(&mut self, prefix: &str) -> bool {
        if let Some(s) = self.rest.strip_prefix(prefix) {
            self.rest = s;
            true
        } else {
            false
        }
    }
    fn name(&mut self) -> Result<&'a str, String> {
        self.skip();
        let n = self
            .rest
            .find(|c| !is_name_char(c))
            .unwrap_or(self.rest.len());
        let mut name = &self.rest[..n];
        if !valid_name(name) {
            return Err(format!("expected a name near '{}'", self.rest));
        }
        if let Some(members) = self.rest[n..].strip_prefix("::") {
            let k = members.find(|c| !is_name_char(c)).unwrap_or(members.len());
            if !valid_name(&members[..k])
                || name.contains(['@', '.'])
                || members[..k].contains(['@', '.'])
                || n + k + 1 > 255
            {
                return Err("expected one namespace and a member name".into());
            }
            name = &self.rest[..n + 2 + k];
        }
        self.rest = &self.rest[name.len()..];
        Ok(name)
    }
    fn builtin(&mut self, name: &str, depth: u8) -> Result<(), String> {
        let close = |this: &mut Self| {
            this.skip();
            if this.take(")") {
                Ok(())
            } else {
                Err(format!("expected ')' after {name}"))
            }
        };
        if name.eq_ignore_ascii_case("bank") || name.eq_ignore_ascii_case(".bank") {
            self.skip();
            let root = self.take("::");
            let symbol = self.name()?;
            if !root && self.counters.iter().any(|(id, _)| id == symbol) {
                return Err("a repeat counter has no bank".into());
            }
            close(self)?;
            self.tokens.push(if root {
                root_name(symbol, true)?
            } else {
                Token::Bank(scoped(symbol, self.scope))
            });
            return Ok(());
        }
        let (shift, mask) = match name.to_ascii_lowercase().as_str() {
            ".not" | ".bitnot" => {
                self.expression(0, depth + 1)?;
                close(self)?;
                self.tokens
                    .push(Token::Unary(if name.eq_ignore_ascii_case(".not") {
                        '!'
                    } else {
                        '~'
                    }));
                return Ok(());
            }
            ".lobyte" => (0, 255),
            ".hibyte" => (8, 255),
            ".bankbyte" => (16, 255),
            ".loword" => (0, 65535),
            ".hiword" => (16, 65535),
            _ => return Err(format!("unsupported expression function '{name}'")),
        };
        self.expression(0, depth + 1)?;
        close(self)?;
        // Keep the serialized postfix language unchanged.
        if shift == 0 && mask == 255 {
            self.tokens.push(Token::Unary('<'));
        } else if shift == 8 {
            self.tokens.push(Token::Unary('>'));
        } else {
            if shift != 0 {
                self.tokens
                    .extend([Token::Integer(shift), Token::Binary(">>".into())]);
            }
            self.tokens
                .extend([Token::Integer(mask), Token::Binary("&".into())]);
        }
        Ok(())
    }
    fn expression(&mut self, min: u8, depth: u8) -> Result<(), String> {
        if depth >= 64 || self.tokens.len() >= 1024 {
            return Err("expression exceeds nesting or token limit".into());
        }
        self.skip();
        let c = self.rest.chars().next().ok_or("expected an expression")?;
        match c {
            '(' => {
                self.rest = &self.rest[1..];
                self.expression(0, depth + 1)?;
                self.skip();
                if !self.take(")") {
                    return Err("missing ')'".into());
                }
            }
            '+' | '-' | '~' | '!' | '<' | '>' => {
                self.rest = &self.rest[1..];
                self.expression(11, depth + 1)?;
                self.tokens.push(Token::Unary(c))
            }
            '*' => {
                self.rest = &self.rest[1..];
                self.tokens.push(Token::Pc)
            }
            ':' if self.take("::") => {
                let name = self.name()?;
                self.tokens.push(root_name(name, false)?);
            }
            ':' => {
                let chars = &self.rest[1..];
                let Some(&direction @ (b'+' | b'-' | b'<' | b'>')) = chars.as_bytes().first()
                else {
                    return Err("expected :+ or :- for an unnamed label".into());
                };
                let steps = chars.bytes().take_while(|b| *b == direction).count();
                let dest = if matches!(direction, b'+' | b'>') {
                    self.anonymous + steps
                } else {
                    self.anonymous
                        .checked_sub(steps - 1)
                        .filter(|n| *n != 0)
                        .ok_or("missing previous unnamed label")?
                };
                self.rest = &chars[steps..];
                self.tokens
                    .push(Token::Symbol(format!("__macro0_anon{dest}")));
            }
            '\'' => {
                self.rest = &self.rest[1..];
                let ch = self.rest.chars().next().ok_or("missing character")?;
                self.rest = &self.rest[ch.len_utf8()..];
                if !self.take("'") || !ch.is_ascii() {
                    return Err("expected single ASCII character".into());
                }
                self.tokens.push(Token::Integer(ch as i64));
            }
            '$' | '%' | '0'..='9' => {
                let radix = if self.take("$") || self.take("0x") || self.take("0X") {
                    16
                } else if self.take("%") || self.take("0b") || self.take("0B") {
                    2
                } else {
                    10
                };
                let len = self
                    .rest
                    .find(|c: char| !c.is_digit(radix) && c != '_')
                    .unwrap_or(self.rest.len());
                let raw = &self.rest[..len];
                let plain;
                let digits = if raw.contains('_') {
                    plain = raw.replace('_', "");
                    &plain
                } else {
                    raw
                };
                let value =
                    i64::from_str_radix(digits, radix).map_err(|_| "invalid integer literal")?;
                self.rest = &self.rest[len..];
                self.tokens.push(Token::Integer(value));
            }
            _ => {
                let name = self.name()?;
                self.skip();
                if self.take("(") {
                    self.builtin(name, depth)?;
                } else if let Some((_, counter)) =
                    self.counters.iter().rev().find(|(id, _)| id == name)
                {
                    self.tokens.push(Token::Integer(*counter));
                } else {
                    self.tokens.push(Token::Symbol(scoped(name, self.scope)))
                }
            }
        }
        loop {
            self.skip();
            if self.rest.is_empty() {
                break;
            }
            let (op, right, length) = if self.rest.starts_with('.') {
                let n = self
                    .rest
                    .find(|c: char| !is_name_char(c))
                    .unwrap_or(self.rest.len());
                let (op, prec) = match self.rest[..n].to_ascii_lowercase().as_str() {
                    ".bitand" => ("&", 5),
                    ".bitor" => ("|", 3),
                    ".bitxor" => ("^", 4),
                    ".shl" => ("<<", 8),
                    ".shr" => (">>", 8),
                    ".mod" => ("%", 10),
                    ".and" => ("&&", 2),
                    ".or" => ("||", 1),
                    _ => break,
                };
                (op, prec, n)
            } else if let Some((op, prec)) =
                BINARY.into_iter().find(|(s, _)| self.rest.starts_with(s))
            {
                (op, prec, op.len())
            } else {
                break;
            };
            if right < min {
                break;
            }
            self.rest = &self.rest[length..];
            self.expression(right + 1, depth + 1)?;
            self.tokens.push(Token::Binary(op.to_string()));
        }
        Ok(())
    }
}

fn root_name(raw: &str, bank: bool) -> Result<Token, String> {
    if raw.starts_with(['.', '@']) || archive::macro_local(raw) {
        return Err("expected a global symbol after ::".into());
    }
    Ok(Token::Root(scoped(raw, ""), bank))
}
