//! Source locations stay keyed to linked PRG offsets. A CPU address
//! alone can denote different instructions in different switchable banks.
use super::*;

pub(super) type Position = (usize, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Virtual(u16),
    Linked(Site),
    Line(Position),
}

impl Target {
    pub(super) fn matches(self, site: Site, entry: Option<Position>) -> bool {
        match self {
            Self::Virtual(pc) => pc == site.pc,
            Self::Linked(expected) => expected == site,
            Self::Line(position) => Some(position) == entry,
        }
    }

    pub(super) fn cursor(self, listing: &Listing, m: &Machine) -> Result<Site, String> {
        match self {
            Self::Virtual(pc) => Ok(Site::at(m, pc)),
            Self::Linked(site) => Ok(site),
            Self::Line(pos) => listing.first_site(m, pos),
        }
    }

    pub(super) fn offset_text(self) -> String {
        match self {
            Self::Virtual(_) => "Any bank".into(),
            Self::Linked(s) => s.offset.map_or("CPU RAM".into(), |o| format!("+{o:06X}")),
            Self::Line(_) => "Source".into(),
        }
    }
}

fn key(name: &str) -> String {
    name.replace('\\', "/")
        .trim_start_matches("./")
        .to_ascii_lowercase()
}

impl Listing {
    pub(super) fn first_site(&self, m: &Machine, pos: Position) -> Result<Site, String> {
        let candidates = self.by_line.get(&pos).ok_or_else(|| self.no_code(pos))?;
        // When a line was inlined in more than one bank, prefer an
        // executable copy. The source stop itself still covers every copy.
        candidates
            .iter()
            .copied()
            .find(|s| m.prg_offset(s.pc) == s.offset)
            .or_else(|| candidates.first().copied())
            .ok_or_else(|| "No instruction at that source location".to_owned())
    }

    pub(super) fn file_caption(&self, file: usize) -> String {
        let mut parts = self.files[file].rsplit(['/', '\\']);
        let name = parts.next().unwrap_or_default();
        let parent = parts.next().filter(|s| !s.is_empty() && !s.ends_with(':'));
        if let Some(parent) = parent
            && parent.chars().count() + 1 + name.chars().count() <= 38
        {
            return format!("{parent}/{name}");
        }
        if let Some((i, _)) = name.char_indices().rev().nth(34)
            && name.chars().count() > 38
        {
            return format!("...{}", &name[i..]);
        }
        name.to_owned()
    }

    pub(super) fn line_name(&self, (file, n): Position) -> String {
        let name = self.files.get(file).map_or("?", String::as_str);
        let tail = name.rsplit(['/', '\\']).next().unwrap_or(name);
        let short = if self
            .files
            .iter()
            .filter(|s| {
                s.rsplit(['/', '\\'])
                    .next()
                    .is_some_and(|t| t.eq_ignore_ascii_case(tail))
            })
            .count()
            == 1
        {
            tail
        } else {
            name
        };
        if short.len() > 120
            || short.starts_with('#')
            || !short.bytes().all(|c| c.is_ascii_graphic())
        {
            format!("#{}:{n}", file + 1)
        } else {
            format!("{short}:{n}")
        }
    }

    pub(super) fn file_id(&self, name: &str) -> Result<usize, String> {
        if let Some(token) = name.strip_prefix('#') {
            return token
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .filter(|&i| i < self.files.len())
                .ok_or_else(|| "No such file number in this map".into());
        }
        let search = key(name);
        if let Some(id) = self.files.iter().position(|s| s == name) {
            return Ok(id);
        }
        let suffix = format!("/{search}");
        let mut matching = self.files.iter().enumerate().filter(|(_, s)| {
            let candidate = key(s);
            candidate == search || candidate.ends_with(&suffix)
        });
        let (id, _) = matching
            .next()
            .ok_or_else(|| format!("No linked source file named {name}"))?;
        if matching.next().is_some() {
            return Err(format!("Ambiguous source file {name}. Add its directory."));
        }
        Ok(id)
    }

    pub(super) fn check_revision(&mut self, pos: Position) -> Result<(), String> {
        let file = pos.0;
        if self.checksums.contains_key(&file) {
            self.read_file(file);
            if self.drift.contains_key(&file) {
                return Err(format!(
                    "Source changed for {}. Rebuild the ROM and map or use an address.",
                    self.line_name(pos)
                ));
            }
        }
        Ok(())
    }

    pub(super) fn target(&mut self, arg: &str, current: Site) -> Result<Target, String> {
        if let Some((name, n)) = arg.rsplit_once(':') {
            let number = n
                .parse::<usize>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or("Use file.ax:line with a positive decimal line")?;
            let file = if name.is_empty() {
                self.location(current)
                    .ok_or("No active source file. Specify file.ax:line.")?
                    .0
            } else {
                self.file_id(name)?
            };
            let pos = (file, number);
            self.check_revision(pos)?;
            if !self.by_line.contains_key(&pos) {
                return Err(self.no_code(pos));
            }
            return Ok(Target::Line(pos));
        }
        let pc = self.address(arg)?;
        if let Some(bank) = self.symbol_banks.get(arg) {
            let first = Site { pc, offset: None };
            let last = Site {
                pc,
                offset: Some(usize::MAX),
            };
            if let Some((site, _)) = self.code.range(first..=last).find(|(_, l)| l.bank == *bank) {
                return Ok(Target::Linked(*site));
            }
            return Err(format!("No linked instruction for {arg} in bank {bank}"));
        }
        Ok(Target::Virtual(pc))
    }

    pub(super) fn statement_entry(&self, prev: Option<Site>, site: Site) -> Option<Position> {
        navigation::statement_entry(prev, site, |point| self.location(point))
    }

    /// Expand a symbolic byte read to the debugger's pure peek expression.
    /// A qualified private binding names its physical slot, not a promise
    /// of liveness or a reconstructed source value.
    pub(super) fn expression(&self, expr: &str) -> Result<String, String> {
        let mut text = String::with_capacity(expr.len().min(1024));
        let mut rest = expr;
        while let Some((left, right)) = rest.split_once('@') {
            let len = right
                .bytes()
                .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'.'))
                .count();
            let (name, tail) = right.split_at(len);
            let addr = self
                .symbols
                .get(name)
                .copied()
                .or_else(|| self.locals.get(name).copied().flatten())
                .ok_or_else(|| format!("Unknown or ambiguous @ symbol {name}"))?;
            text.push_str(left);
            text.push_str(&format!("mem[0x{addr:04x}]"));
            if text.len() > 1024 {
                return Err("Expanded expression is too long".into());
            }
            rest = tail;
        }
        text.push_str(rest);
        Ok(text)
    }
}

impl Probe {
    pub(super) fn add_break(
        &mut self,
        target: Target,
        description: String,
        raw: Option<String>,
        edit: Option<usize>,
    ) -> Result<(), String> {
        let condition = raw
            .as_deref()
            .map(|s| {
                self.listing
                    .expression(s)
                    .and_then(|x| Condition::parse(&x))
            })
            .transpose()?;
        let existing = self.breaks.iter().position(|b| b.target == target);
        let enabled = edit.is_none_or(|i| self.breaks[i].enabled);
        let record = Break {
            target,
            description: description.clone(),
            condition,
            raw,
            enabled,
        };
        if let Some(index) = edit {
            self.breaks[index] = record;
            self.notice = format!("Updated breakpoint B{}", index + 1);
        } else if let Some(index) = existing {
            if record.condition.is_none() {
                self.breaks.remove(index);
                self.selected_stop = index.min(self.breaks.len().saturating_sub(1));
                self.notice = format!("Removed breakpoint at {description}");
            } else {
                self.breaks[index] = record;
                self.selected_stop = index;
                self.notice = format!("Updated breakpoint B{}", index + 1);
            }
        } else {
            if self.breaks.len() >= 64 {
                return Err("64 breakpoints are already configured".into());
            }
            self.selected_stop = self.breaks.len();
            self.breaks.push(record);
            self.notice = format!(
                "Breakpoint B{} set at {description}",
                self.selected_stop + 1
            );
        }
        Ok(())
    }

    pub(super) fn source_step(
        &mut self,
        m: &Machine,
        over: bool,
        axiom_only: bool,
    ) -> Result<(), String> {
        if axiom_only && !self.listing.linked_axiom.contains(&true) {
            return Err(
                "No linked AXIOM instructions. Use I to step an opcode or S for mapped assembly."
                    .into(),
            );
        }
        let pos = self.listing.location(Site::here(m));
        if pos.is_some() || axiom_only {
            if axiom_only {
                self.select_pane(0);
            }
            self.begin(
                m,
                Goal::Source {
                    pos,
                    axiom_only,
                    depth: over.then(|| m.call_depth()),
                },
            );
        } else {
            self.begin(m, Goal::Instruction);
            self.notice = "Unmapped instruction. Stepping by opcode.".into();
        }
        Ok(())
    }

    pub(super) fn click_source(
        &mut self,
        m: &Machine,
        site: Site,
        row: usize,
        gutter: bool,
    ) -> Result<(), String> {
        let (file, line) = self.listing.location(site).ok_or("No source location")?;
        let pos = (file, line.saturating_sub(3) + row + 1);
        if !gutter && !self.listing.by_line.contains_key(&pos) {
            return self.browse_line(m, pos);
        }
        let next = self.listing.first_site(m, pos)?;
        let name = self.listing.line_name(pos);
        if gutter {
            self.add_break(Target::Line(pos), name, None, None)?;
        } else {
            self.cursor = Some(next);
            self.notice = format!("Selected {name}. G runs to this instruction.");
        }
        Ok(())
    }
}

impl Listing {
    pub(super) fn active(m: &Machine, site: Site) -> bool {
        m.prg_offset(site.pc) == site.offset
    }

    pub(super) fn bytes(m: &Machine, site: Site) -> [u8; 3] {
        if !Self::active(m, site)
            && let Some(offset) = site.offset
        {
            // A source lookup can point into a switched-out PRG bank.
            // Never display bytes from the unrelated active mapping.
            let mut bytes = [0; 3];
            if let Some(rom) = m.prg_rom().get(offset..) {
                let n = rom.len().min(bytes.len());
                bytes[..n].copy_from_slice(&rom[..n]);
            }
            bytes
        } else {
            std::array::from_fn(|i| m.peek(site.pc.wrapping_add(i as u16)))
        }
    }

    pub(super) fn following(&self, m: &Machine, site: Site) -> Option<Site> {
        let len = forge_asm::opcode(Self::bytes(m, site)[0]).len;
        let pc = site.pc.wrapping_add(u16::from(len));
        if Self::active(m, site) {
            return Some(Site::at(m, pc));
        }
        let candidate = Site {
            pc,
            offset: site.offset?.checked_add(usize::from(len)),
        };
        (self.code.get(&site)?.bank == self.code.get(&candidate)?.bank).then_some(candidate)
    }

    pub(super) fn previous(&self, m: &Machine, site: Site) -> Option<Site> {
        let active = Self::active(m, site);
        self.code.range(..site).rev().find_map(|(&p, line)| {
            if p.pc >= site.pc {
                return None;
            }
            if active {
                Self::active(m, p).then_some(p)
            } else {
                (line.bank == self.code.get(&site)?.bank).then_some(p)
            }
        })
    }
}
