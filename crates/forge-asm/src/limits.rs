//! Bound work after expansion and again when linking serialized objects.
//! Input bytes alone do not bound repeated scope and source names.
use super::*;
use expr::valid_scoped_name;

pub(crate) const MAX_PATH: usize = 4096;
pub(crate) const MAX_LINES: usize = 300_000;
pub(crate) const MAX_NODES: usize = 300_000;
pub(crate) const MAX_SEGMENT_DEPTH: usize = 32;
const MAX_OBJECTS: usize = 4096;
pub(crate) const MAX_DEPENDENCIES: usize = 16_384;
const MAX_IR: usize = 128 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Limits {
    nodes: usize,
    cost: usize,
}

impl Limits {
    pub(crate) fn charge(&mut self, source: &Source, kind: &Kind) -> Result<(), &'static str> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err("expanded node count limit exceeded");
        }
        if source.file.len() > MAX_PATH
            || source.file.contains('\0')
            // A generated instruction can map to a source file with a
            // different line length or count than the assembler input.
            || !(1..=4_194_305).contains(&source.line)
            || !(1..=4_194_305).contains(&source.column)
        {
            return Err("invalid assembly source location");
        }
        let file = source.file.len();
        self.cost += 192 + file;
        let mut add = |e: &Expr| -> Result<(), &'static str> {
            self.cost += e.cost(file)?;
            if self.cost > MAX_IR {
                return Err("expanded object size limit exceeded");
            }
            Ok(())
        };
        match kind {
            Kind::Equ(name, _) | Kind::Label(name) if !valid_scoped_name(name) => {
                return Err("invalid symbol definition");
            }
            Kind::Label(name) => self.cost += name.len(),
            Kind::Retain(name) => {
                if !valid_scoped_name(name) {
                    return Err("invalid retained symbol");
                }
                self.cost += name.len() + file + 96;
            }
            Kind::Equ(name, e) => {
                add(e)?;
                self.cost += name.len();
            }
            Kind::Instruction {
                byte,
                operand,
                short,
                longbranch,
                exact,
                ..
            } => {
                let op = opcode(*byte);
                if (op.len > 1) != operand.is_some()
                    || longbranch.is_some() && (op.mode != Mode::Rel || *exact || short.is_some())
                    || short.is_some_and(|b| {
                        opcode(b).mnemonic != op.mnemonic
                            || op.mode.zero_page() != Some(opcode(b).mode)
                    })
                {
                    return Err("invalid instruction relocation in object");
                }
                if let Some(e) = operand {
                    add(e)?;
                }
            }
            Kind::Data { width, exprs } => {
                if !matches!(width, 1 | 2) || exprs.is_empty() {
                    return Err("invalid data relocation width or count");
                }
                for e in exprs {
                    add(e)?;
                }
            }
            Kind::Bytes(bytes) => self.cost += bytes.len(),
            Kind::Reserve {
                size,
                fill,
                view,
                align,
            } => {
                add(size)?;
                add(fill)?;
                if let Some(name) = view {
                    if *align || !memory::valid_owner(name) {
                        return Err("invalid RAM view owner or alignment");
                    }
                    self.cost += file + name.len() + 96;
                }
            }
            Kind::Org(e) | Kind::Budget(e) => add(e)?,
            Kind::Slide { first, last } => {
                if *first < 0x8000 || first >= last || last - first >= 256 {
                    return Err(
                        ".slide expects 2 to 256 consecutive PRG origins, first through last",
                    );
                }
            }
            Kind::Bank(bank, addr) | Kind::Chr(bank, addr) => {
                add(bank)?;
                if let Some(e) = addr {
                    add(e)?;
                }
            }
            Kind::Vectors(values) => {
                for e in values {
                    add(e)?;
                }
            }
            Kind::BankSelect { bank, shadow, .. } => {
                add(bank)?;
                if let Some(e) = shadow {
                    add(e)?;
                }
                self.cost += (file + 96) * if shadow.is_some() { 2 } else { 1 };
            }
            Kind::FarCall {
                target,
                shadow,
                mapper,
                mode,
            } => {
                if !valid_scoped_name(target)
                    || !matches!((mapper, mode), (1 | 2 | 21, 0) | (4 | 12, 0 | 128))
                {
                    return Err("invalid far-call relocation");
                }
                add(shadow)?;
                self.cost += file + target.len() + 96;
            }
            Kind::Assert(e, msg) => {
                add(e)?;
                self.cost += msg.len();
            }
            Kind::Segment(segment) => self.cost += segment.len(),
            Kind::Mapped(segment) => {
                segment
                    .validate()
                    .map_err(|_| "invalid mapped segment in object")?;
                self.cost += segment.name.len() + 32;
            }
            Kind::Pack(spec) => {
                if let Some(bank) = spec.bank {
                    match spec.region {
                        PackRegion::Ram | PackRegion::Zp | PackRegion::Xram => {
                            return Err(".pack bank constraints require a ROM region");
                        }
                        PackRegion::Chr if bank < 512 => (),
                        _ if bank < 64 => (),
                        _ => return Err(".pack bank number exceeds supported cartridge geometry"),
                    }
                }
                if !spec.alignment.is_power_of_two() || spec.alignment > 32768 {
                    return Err(".pack alignment must be a power of two in 1..32768");
                }
                if spec.region == PackRegion::Dmc && spec.alignment < 64 {
                    return Err("a DMC sample requires at least 64-byte alignment");
                }
            }
            Kind::EndBudget
            | Kind::EndPack
            | Kind::PushSegment
            | Kind::PopSegment
            | Kind::PrgFill(_) => (),
        }
        if self.cost > MAX_IR {
            return Err("expanded object size limit exceeded");
        }
        Ok(())
    }
}

pub(crate) fn validate_objects<'a>(
    objects: impl Iterator<Item = &'a Object>,
    source: &Source,
) -> Result<(), Error> {
    let mut limits = Limits::default();
    for (i, object) in objects.enumerate() {
        if i >= MAX_OBJECTS {
            return Err(source.err("E3100", "object count limit exceeded"));
        }
        if object.version != 1 {
            return Err(source.err(
                "E3100",
                format!("unsupported object format {}", object.version),
            ));
        }
        if object.name.len() > MAX_PATH || object.name.contains('\0') {
            return Err(source.err("E3100", "invalid object name"));
        }
        if object.dependencies.len() > MAX_DEPENDENCIES {
            return Err(source.err("E3100", "object dependency count limit exceeded"));
        }
        if object.source_crc32.len() > MAX_DEPENDENCIES + 1 {
            return Err(source.err("E3100", "object source revision count limit exceeded"));
        }
        for (path, crc) in &object.source_crc32 {
            if !valid_revision(path, crc) {
                return Err(source.err("E3100", "invalid source revision"));
            }
            limits.cost += path.len() + 104;
        }
        limits.cost += object.name.len() + 96;
        if object.allocations.len() > memory::MAX_RAM_RANGES {
            return Err(source.err("E3112", "too many RAM allocations"));
        }
        for allocation in &object.allocations {
            allocation
                .validate(true)
                .map_err(|e| source.err("E3112", e))?;
            limits.cost += allocation.name.len() + 96;
        }
        for file in &object.dependencies {
            if file.is_empty() || file.len() > MAX_PATH || file.contains('\0') {
                return Err(source.err("E3100", "invalid dependency path"));
            }
            limits.cost += file.len() + 24;
        }
        if limits.cost > MAX_IR {
            return Err(source.err("E3100", "expanded object size limit exceeded"));
        }
        let mut budget = None;
        let mut pack = None;
        let mut segments = 0usize;
        for (index, node) in object.nodes.iter().enumerate() {
            limits.charge(&node.source, &node.kind).map_err(|msg| {
                if node.source.file.len() > MAX_PATH {
                    source.err("E3100", msg)
                } else {
                    node.source.err("E3100", msg)
                }
            })?;
            match node.kind {
                Kind::Slide { .. } if pack.is_some() || budget.is_some() => {
                    return Err(node
                        .source
                        .err("E3100", ".slide must be outside .pack and .budget"));
                }
                Kind::PrgFill(_) if pack.is_some() || budget.is_some() || segments != 0 => {
                    return Err(node.source.err(
                        "E3100",
                        ".prgfill must be outside .pack, .budget and segment stacks",
                    ));
                }
                Kind::PushSegment | Kind::PopSegment if pack.is_some() || budget.is_some() => {
                    return Err(node
                        .source
                        .err("E3100", "cannot switch segments inside .pack or .budget"));
                }
                Kind::PushSegment => {
                    segments += 1;
                    if segments > MAX_SEGMENT_DEPTH {
                        return Err(node
                            .source
                            .err("E3100", "segment stack depth limit exceeded"));
                    }
                }
                Kind::PopSegment => {
                    segments = segments
                        .checked_sub(1)
                        .ok_or_else(|| node.source.err("E3100", "unmatched .popseg"))?;
                }
                Kind::Pack(spec) => {
                    if pack.is_some() || budget.is_some() {
                        return Err(node
                            .source
                            .err("E3100", ".pack cannot start inside .pack or .budget"));
                    }
                    if !object
                        .nodes
                        .get(index + 1)
                        .is_some_and(|node| matches!(node.kind, Kind::Label(_)))
                    {
                        return Err(node.source.err("E3100", ".pack must start with a label"));
                    }
                    pack = Some((&node.source, spec.region));
                }
                Kind::Instruction { .. } | Kind::FarCall { .. } | Kind::BankSelect { .. }
                    if matches!(pack, Some((_, PackRegion::Dmc))) =>
                {
                    return Err(node.source.err(
                        "E3113",
                        "a .pack dmc block can contain only sample data and annotations",
                    ));
                }
                Kind::EndPack => {
                    if budget.is_some() || pack.take().is_none() {
                        return Err(node
                            .source
                            .err("E3100", "unmatched .endpack or unclosed .budget in object"));
                    }
                }
                Kind::Segment(_)
                | Kind::Mapped(_)
                | Kind::Bank(..)
                | Kind::Chr(..)
                | Kind::Org(_)
                | Kind::Vectors(_)
                | Kind::Reserve { view: Some(_), .. }
                | Kind::Reserve { align: true, .. }
                    if pack.is_some() =>
                {
                    return Err(node.source.err(
                        "E3100",
                        "cannot move the cursor inside .pack. Specify alignment on .pack itself",
                    ));
                }
                Kind::Budget(_) if budget.is_some() => {
                    return Err(node.source.err("E3100", "nested .budget"));
                }
                Kind::Budget(_) => budget = Some(&node.source),
                Kind::EndBudget => {
                    if budget.take().is_none() {
                        return Err(node.source.err("E3100", "unmatched .endbudget in object"));
                    }
                }
                _ => {}
            }
        }
        if let Some(start) = budget {
            return Err(start.err("E3100", "missing .endbudget in object"));
        }
        if let Some((start, _)) = pack {
            return Err(start.err("E3100", "missing .endpack in object"));
        }
        if segments != 0 {
            return Err(source.err("E3100", "unclosed segment stack in object"));
        }
    }
    Ok(())
}

fn valid_revision(path: &str, crc: &str) -> bool {
    path.len() <= MAX_PATH
        && !path.contains('\0')
        && crc.len() == 8
        && crc.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
}

pub(crate) fn source_revisions<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::{Error as _, MapAccess, Visitor};
    struct Revisions;
    impl<'de> Visitor<'de> for Revisions {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a map from source paths to lowercase CRC32 values")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some((path, crc)) = entries.next_entry::<String, String>()? {
                if out.len() > MAX_DEPENDENCIES
                    || !valid_revision(&path, &crc)
                    || out.insert(path, crc).is_some()
                {
                    return Err(A::Error::custom(
                        "invalid, duplicate or excessive source revision metadata",
                    ));
                }
            }
            Ok(out)
        }
    }
    deserializer.deserialize_map(Revisions)
}

/// Stop before allocating the untrusted sequence length. The aggregate
/// post-load budget additionally accounts for strings and repeated paths.
/// Callers must also cap the byte stream before JSON deserialization.
pub(crate) fn bounded_vec<'de, D, T, const N: usize>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    use serde::de::{Error as _, SeqAccess, Visitor};
    use std::marker::PhantomData;
    struct Bounded<T, const N: usize>(PhantomData<T>);
    impl<'de, T: serde::Deserialize<'de>, const N: usize> Visitor<'de> for Bounded<T, N> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "at most {N} elements")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            if seq.size_hint().is_some_and(|size| size > N) {
                return Err(A::Error::custom("object sequence exceeds resource limit"));
            }
            let mut out = Vec::new();
            while let Some(elem) = seq.next_element()? {
                if out.len() >= N {
                    return Err(A::Error::custom("object sequence exceeds resource limit"));
                }
                out.push(elem);
            }
            Ok(out)
        }
    }
    deserializer.deserialize_seq(Bounded::<T, N>(PhantomData))
}
