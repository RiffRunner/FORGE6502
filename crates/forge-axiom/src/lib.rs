//! AXIOM front end, typed AXIR and NES code generator.
use forge_asm::{Config, Policy};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
mod parse;
pub use parse::*;
mod emit;
pub mod flow;
mod lower;
pub use emit::*;
pub use lower::*;
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub column: usize,
}
#[derive(Debug, Serialize, Clone)]
pub struct Diagnostic {
    pub span: Span,
    pub code: String,
    pub message: String,
    pub certainty: String,
}
impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{} {} {}",
            self.span.line, self.span.column, self.code, self.message
        )
    }
}
impl std::error::Error for Diagnostic {}
pub type Result<T> = std::result::Result<T, Diagnostic>;
/// Surface the boundary of the proof to source, object and link clients.
pub fn private_locals_warning(name: &str, span: Span) -> Diagnostic {
    Diagnostic {
        span,
        code: "W1024".into(),
        message: format!(
            "{name} assumes native and indirect accesses cannot alias its local storage and that hidden calls cannot overlap its lifetime"
        ),
        certainty: "unverified".into(),
    }
}
/// The native runtime owns SP. A view is volatile and reserves no general RAM.
pub fn stack_reserved_warning(name: &str, addr: u16, bytes: u16, span: Span) -> Diagnostic {
    let last = u32::from(addr) + u32::from(bytes.saturating_sub(1));
    Diagnostic {
        span,
        code: "W1025".into(),
        message: format!(
            "{name} assumes the native runtime keeps stack pushes, nested calls and interrupts outside ${addr:04X}–${last:04X}"
        ),
        certainty: "unverified".into(),
    }
}
fn diag(s: Span, c: &str, m: impl Into<String>) -> Diagnostic {
    Diagnostic {
        span: s,
        code: c.into(),
        message: m.into(),
        certainty: "error".into(),
    }
}
fn err<T>(s: Span, c: &str, m: impl Into<String>) -> Result<T> {
    Err(diag(s, c, m))
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ty {
    Bool,
    U8,
    I8,
    U16,
    I16,
    Q4,
    Q8,
    Ptr8,
    Enum(u16),
}
impl Ty {
    pub fn bytes(self) -> u16 {
        if matches!(self, Self::U16 | Self::I16 | Self::Ptr8 | Self::Q8) {
            2
        } else {
            1
        }
    }
    fn fraction(self) -> u8 {
        match self {
            Self::Q4 => 4,
            Self::Q8 => 8,
            _ => 0,
        }
    }
    fn signed(self) -> bool {
        matches!(self, Self::I8 | Self::I16)
    }
    fn mask(self) -> i32 {
        if self.bytes() == 1 { 255 } else { 65535 }
    }
    fn min(self) -> i32 {
        if self.signed() {
            -1 - (self.mask() >> 1)
        } else {
            0
        }
    }
    fn max(self) -> i32 {
        if self == Self::Bool {
            1
        } else {
            self.mask() >> self.signed() as u32
        }
    }
    fn fits(self, v: i32) -> bool {
        (self.min()..=self.max()).contains(&v)
    }
    fn wrap(self, v: i32) -> i32 {
        let v = v & self.mask();
        if self.signed() && v > self.max() {
            v - self.mask() - 1
        } else {
            v
        }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Opt {
    O0,
    O1,
    #[default]
    O2,
    O3,
    Os,
    Oz,
    Omax,
}
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub policy: Option<Policy>,
    pub opt: Opt,
    pub checks: bool,
    pub search: Option<usize>,
    pub limits: crucible::Limits,
}
pub fn compile(src: &str, options: &Options) -> Result<Output> {
    let ast = parse(src)?;
    let mut ir = lower(&ast, options)?;
    flow::optimize(&mut ir, &ast)?;
    emit(&ast, ir, options)
}

pub mod crucible;

/// Normalize indentation outside native blocks while retaining comments.
pub fn format_source(src: &str) -> Result<String> {
    let toks = lex(src)?;
    let mut depth = 0usize;
    let mut out = String::new();
    let mut it = toks.iter().peekable();
    let mut raw = 0usize;
    for (i, l) in src.lines().enumerate() {
        let n = i + 1;
        let mut level = depth;
        let mut first = true;
        while let Some(t) = it.next_if(|t| t.span.line == n) {
            if t.text.starts_with('{') && t.text.len() > 1 {
                raw = n + t.text.matches('\n').count()
            }
            match t.text.as_str() {
                "{" | "[" => depth += 1,
                "}" | "]" => {
                    depth = depth.saturating_sub(1);
                    if first {
                        level = depth
                    }
                }
                _ => {}
            }
            first = false
        }
        if n <= raw {
            out.push_str(l.trim_end())
        } else if !l.trim().is_empty() {
            out.push_str(&"    ".repeat(level.min(64)));
            out.push_str(l.trim())
        }
        out.push('\n')
    }
    Ok(out)
}
