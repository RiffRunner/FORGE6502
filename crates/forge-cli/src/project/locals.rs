//! Keep lexical storage in relocatable objects and selected library members.
//! Slots are per unit until link. Register bindings never consume RAM.
use super::*;
use forge_axiom::{Ir, Placement, Span, Ty};

#[derive(Clone, Serialize, Deserialize)]
struct Origin {
    file: String,
    revision: String,
    span: Span,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Binding {
    name: String,
    function: String,
    symbol: String,
    #[serde(rename = "type")]
    ty: Ty,
    span: Span,
    source_location: Option<Origin>,
    address: Option<u16>,
    bytes: u16,
    slot: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    register: Option<char>,
    placement: Placement,
    shared: bool,
    inlined_into: Option<String>,
}

pub(super) fn bindings(ir: &Ir, sources: &SourceMap) -> Vec<Binding> {
    let mut values = Vec::with_capacity(ir.locals.len());
    let make = |index: usize, slot: Option<usize>, register| {
        let local = &ir.locals[index];
        let sym = &ir.symbols[&local.symbol];
        let ram = slot.map(|i| &ir.slots[i]);
        Binding {
            name: local.name.clone(),
            function: local.owner.clone(),
            symbol: local.symbol.clone(),
            ty: sym.ty,
            span: sym.span,
            source_location: sources.location(sym.span).map(|l| Origin {
                file: l.file.into(),
                revision: l.revision.into(),
                span: l.span,
            }),
            address: ram.map(|s| s.addr),
            bytes: sym.ty.bytes(),
            slot,
            register,
            placement: local.placement,
            shared: ram.is_some_and(|s| s.bindings.len() > 1),
            inlined_into: ir.flow.inlined_into.get(&local.owner).cloned(),
        }
    };
    for (i, slot) in ir.slots.iter().enumerate() {
        for &index in &slot.bindings {
            values.push(make(index, Some(i), None));
        }
    }
    for (i, local) in ir.locals.iter().enumerate() {
        if let Some(&reg) = ir
            .register_locals
            .get(&local.owner)
            .and_then(|r| r.get(&local.symbol))
        {
            values.push(make(i, None, Some(reg)));
        }
    }
    values
}

pub fn linked_locals(units: &[Metadata]) -> R<(Value, Value)> {
    let mut rows = Vec::new();
    let mut logical = 0usize;
    let mut occupied = 0usize;
    let mut registers = 0usize;
    let mut base = 0usize;
    for unit in units {
        let mut slots = BTreeMap::new();
        let reserved = unit
            .storage
            .values()
            .copied()
            .collect::<std::collections::BTreeSet<_>>();
        for row in &unit.local_debug {
            if row.bytes != row.ty.bytes() {
                return Err("local width differs from type in object".into());
            }
            logical += usize::from(row.bytes);
            let mut item = row.clone();
            match (row.slot, row.address, row.register, row.placement) {
                (None, None, Some('a'), Placement::A)
                | (None, None, Some('x'), Placement::X)
                | (None, None, Some('y'), Placement::Y)
                    if row.ty == Ty::U8 && !row.shared =>
                {
                    registers += 1;
                }
                (
                    Some(slot),
                    Some(addr),
                    None,
                    Placement::Auto | Placement::Ram | Placement::Zp,
                ) if reserved.contains(&(addr, row.bytes)) && slot < unit.local_debug.len() => {
                    let key = (addr, row.bytes);
                    if let Some(prev) = slots.insert(slot, key) {
                        if prev != key {
                            return Err("inconsistent local slot address in object".into());
                        }
                    } else {
                        occupied += usize::from(row.bytes);
                    }
                    item.slot = Some(base + slot);
                }
                _ => return Err("invalid local placement in object".into()),
            }
            rows.push(item);
        }
        if slots.keys().copied().ne(0..slots.len()) {
            return Err("non-contiguous local slots in object".into());
        }
        base += slots.len();
    }
    let summary = if rows.is_empty() {
        Value::Null
    } else {
        json!({"bindings":rows.len(),"slots":base,"logical_bytes":logical,
            "used_bytes":occupied,"register_bindings":registers,"bytes_shared":logical-occupied-registers})
    };
    Ok((serde_json::to_value(rows)?, summary))
}
