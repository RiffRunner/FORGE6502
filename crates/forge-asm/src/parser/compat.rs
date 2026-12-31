//! Bounded ca65 interoperability. A generated identifier can only declare a
//! label. It is never re-lexed as assembly or a macro argument.
use super::*;

pub(super) fn jump(name: &str) -> Option<u8> {
    if name.len() != 3 || !name.starts_with(['j', 'J']) {
        return None;
    }
    [
        ("jeq", 0xf0),
        ("jne", 0xd0),
        ("jmi", 0x30),
        ("jpl", 0x10),
        ("jcs", 0xb0),
        ("jcc", 0x90),
        ("jvs", 0x70),
        ("jvc", 0x50),
    ]
    .into_iter()
    .find_map(|(id, byte)| id.eq_ignore_ascii_case(name).then_some(byte))
}

fn call<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    if !text.get(..name.len())?.eq_ignore_ascii_case(name) {
        return None;
    }
    text[name.len()..]
        .trim()
        .strip_prefix('(')?
        .strip_suffix(')')
        .map(str::trim)
}

impl Parser<'_> {
    pub(super) fn emit_jump(&mut self, byte: u8, raw: &str) -> Result<(), String> {
        let expr = self.expr(raw)?;
        if expr.needs_pc() {
            return Err("use a label instead of * in a longbranch target".into());
        }
        let form = if valid_name(raw) && self.defined(raw) {
            LongBranch::Backward
        } else {
            LongBranch::Always
        };
        let policy = self.options.local_policy(self.explicit);
        check_policy(self.config, policy, byte, self.explicit)?;
        self.push(Kind::Instruction {
            byte,
            operand: Some(expr),
            short: None,
            explicit: self.explicit,
            policy,
            exact: false,
            longbranch: Some(form),
        })
    }

    pub(super) fn generated_label(&self, text: &str) -> Result<String, String> {
        let usage = "expected a standalone label .ident(.sprintf(\"name_%d\", number)):";
        let body = call(text.strip_suffix(':').ok_or(usage)?.trim_end(), ".ident").ok_or(usage)?;
        let fields = args(call(body, ".sprintf").ok_or(usage)?)?;
        let [format, value] = fields.as_slice() else {
            return Err(usage.into());
        };
        let format = format
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .ok_or(usage)?;
        let (prefix, format) = format.split_once('%').ok_or(usage)?;
        let (width, format) = match format.as_bytes() {
            [b'0', digit @ b'1'..=b'8', ..] => ((digit - b'0') as usize, &format[2..]),
            _ => (0, format),
        };
        let value = u32::try_from(self.number(value)?)
            .map_err(|_| "generated label needs a nonnegative 32-bit number")?;
        let suffix = format.get(1..).ok_or(usage)?;
        let result = match format.as_bytes()[0] {
            b'd' | b'u' => format!("{prefix}{value:0width$}{suffix}"),
            b'x' => format!("{prefix}{value:0width$x}{suffix}"),
            b'X' => format!("{prefix}{value:0width$X}{suffix}"),
            _ => return Err(usage.into()),
        };
        if !valid_name(&result) || result.starts_with(['.', '@']) {
            return Err("generated name must be one ordinary identifier".into());
        }
        Ok(result)
    }

    pub(super) fn map_segment(&mut self, fields: &[&str]) -> Result<(), String> {
        let usage = "expected .mapsegment \"NAME\", prg, bank, start, end or .mapsegment \"NAME\", zp|ram|xram, start, end";
        let [name, region, rest @ ..] = fields else {
            return Err(usage.into());
        };
        let name = name
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .ok_or(usage)?
            .to_ascii_uppercase();
        let number = |v: &str| {
            usize::try_from(self.number(v)?)
                .map_err(|_| "expected a nonnegative segment constant".to_string())
        };
        let (area, bank, lo, hi) = match (region.to_ascii_lowercase().as_str(), rest) {
            ("prg", [bank, lo, hi]) => (MappedArea::Prg, number(bank)?, lo, hi),
            ("zp", [lo, hi]) => (MappedArea::Zp, 0, lo, hi),
            ("ram", [lo, hi]) => (MappedArea::Ram, 0, lo, hi),
            ("xram", [lo, hi]) => (MappedArea::Xram, 0, lo, hi),
            _ => return Err(usage.into()),
        };
        let spec = MappedSegment {
            name: name.clone(),
            area,
            bank,
            start: number(lo)?,
            end: number(hi)?,
        };
        spec.validate()?;
        if self.mappings.len() >= MAX_MAPPINGS {
            return Err("named segment limit exceeded".into());
        }
        if self.mappings.insert(name.clone(), spec).is_some() {
            return Err(format!("duplicate .mapsegment '{name}'"));
        }
        Ok(())
    }

    pub(super) fn select_segment(&mut self, raw: &str) -> Result<(), String> {
        let (name, qualifier) = match raw.split_once(':') {
            Some((name, class)) => (name.trim_end(), Some(class.trim().to_ascii_lowercase())),
            None => (raw, None),
        };
        let name = if name.starts_with('"') {
            name.strip_prefix('"')
                .and_then(|n| n.strip_suffix('"'))
                .ok_or("unclosed segment name")?
        } else {
            name
        };
        if !valid_name(name) {
            return Err("invalid .segment name".into());
        }
        let name = name.to_ascii_uppercase();
        let mapped = self.mappings.get(&name);
        if let Some(class) = qualifier {
            let requires_zp = match class.as_str() {
                "zp" | "zeropage" => true,
                "abs" | "absolute" => false,
                _ => return Err("segment address class must be zeropage or absolute".into()),
            };
            let zp = matches!(name.as_str(), "ZEROPAGE" | "ZP")
                || mapped.is_some_and(|s| s.area == MappedArea::Zp);
            if requires_zp != zp {
                return Err(format!("segment '{name}' has a different address class"));
            }
        }
        self.push(mapped.cloned().map_or(Kind::Segment(name), Kind::Mapped))
    }
}
