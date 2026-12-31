//! AXIOM allocation records show physical storage. A slot can be shared
//! between non-overlapping bindings and can outlive its source value.
use super::*;

const ROWS: usize = 13;
const START: usize = 204;
const ROW_HEIGHT: usize = 22;

pub(super) struct Binding {
    owner: String,
    declaration: Option<Position>,
    qualified: String,
    inlined: Option<String>,
    address: Option<u16>,
    size: u16,
    ty: String,
    slot: Option<u64>,
    shared: bool,
}

impl Binding {
    fn from_map(row: &Value) -> Option<Self> {
        let owner = row["function"].as_str()?.to_owned();
        let name = row["name"].as_str()?;
        let size = row["bytes"].as_u64().unwrap_or(1);
        let size = u16::try_from(size).unwrap_or(0);
        let address = row["address"]
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .filter(|&addr| {
                size > 0
                    && addr
                        .checked_add(size - 1)
                        .is_some_and(|end| end < 0x800 || (addr >= 0x6000 && end < 0x8000))
            });
        let ty = match &row["type"] {
            Value::Null => "?".into(),
            Value::String(s) => s.to_lowercase(),
            v => v.to_string(),
        };
        Some(Self {
            qualified: format!("{owner}.{name}"),
            owner,
            declaration: None,
            size,
            address,
            inlined: row["inlined_into"].as_str().map(str::to_owned),
            shared: row["shared"].as_bool().unwrap_or(false),
            ty,
            slot: row["slot"].as_u64(),
        })
    }

    fn bytes(&self, m: &Machine) -> String {
        let Some(address) = self.address else {
            return "Unavailable".into();
        };
        let mut bytes = (0..self.size.min(4))
            .map(|offset| format!("{:02X}", m.peek(address + offset)))
            .collect::<Vec<_>>()
            .join(" ");
        if self.size > 4 {
            bytes.push_str("...");
        }
        bytes
    }
}

impl Listing {
    pub(super) fn read_locals(&mut self, map: &Value) {
        let Some(rows) = map["locals"].as_array() else {
            return;
        };
        let file_ids: HashMap<&str, usize> = self
            .files
            .iter()
            .enumerate()
            .map(|(i, s)| (s.as_str(), i))
            .collect();
        for row in rows {
            let Some(mut binding) = Binding::from_map(row) else {
                continue;
            };
            let location = &row["source_location"];
            binding.declaration = location["file"]
                .as_str()
                .and_then(|name| file_ids.get(name).copied())
                .zip(
                    location["span"]["line"]
                        .as_u64()
                        .and_then(|n| n.try_into().ok()),
                )
                .filter(|pos| self.by_line.contains_key(pos));
            self.locals
                .entry(binding.qualified.clone())
                .and_modify(|s| *s = None)
                .or_insert(binding.address);
            self.bindings.push(binding);
        }
    }
}

pub(super) struct Locals {
    indices: Vec<usize>,
    filter: Option<String>,
    pub(super) offset: usize,
}

impl Locals {
    pub(super) fn navigate(&mut self, delta: i16) {
        let last = self.indices.len().saturating_sub(1) / ROWS * ROWS;
        self.offset = self
            .offset
            .saturating_add_signed(delta as isize * ROWS as isize)
            .min(last);
    }
}

impl Probe {
    pub(super) fn open_locals(&mut self, filter: Option<&str>) -> Result<(), String> {
        let indices: Vec<_> = self
            .listing
            .bindings
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                filter
                    .is_none_or(|f| b.owner == f || b.inlined.as_deref() == Some(f))
                    .then_some(i)
            })
            .collect();
        if indices.is_empty()
            && let Some(name) = filter
        {
            return Err(format!("No local storage recorded for {name}"));
        }
        self.page = 0;
        self.locals = Some(Locals {
            filter: filter.map(str::to_owned),
            indices,
            offset: 0,
        });
        self.notice = "Local storage. Click W to watch, > for source or a name for RAM.".into();
        Ok(())
    }

    pub(super) fn click_local(
        &mut self,
        m: &mut Machine,
        x: usize,
        y: usize,
    ) -> Result<(), String> {
        if !(START..START + ROW_HEIGHT * ROWS).contains(&y) {
            return Ok(());
        }
        let panel = self.locals.as_ref().unwrap();
        let Some(&index) = panel.indices.get(panel.offset + (y - START) / ROW_HEIGHT) else {
            return Ok(());
        };
        let binding = &self.listing.bindings[index];
        if (X + 16..X + 32).contains(&x) {
            let pos = binding
                .declaration
                .ok_or("No instruction is linked to that declaration")?;
            self.listing.check_revision(pos)?;
            let site = self.listing.first_site(m, pos)?;
            self.select_pane(0);
            self.cursor = Some(site);
            self.notice = format!(
                "Selected declaration at {}. G runs to this instruction.",
                self.listing.line_name(pos)
            );
            return Ok(());
        }
        let address = binding
            .address
            .ok_or("This binding has no available RAM location")?;
        let end = address + (binding.size - 1);
        if x < X + 16 {
            m.watch(address, end, "w", None)?;
            self.selected_stop = self.breaks.len() + m.watchpoints().len() - 1;
            self.pause(format!("Watching {} writes at {address:04X}-{end:04X}. Shared slots can have other writers.",binding.qualified));
        } else {
            self.memory = address;
            self.page = 1;
            self.notice = format!(
                "{}  {address:04X}-{end:04X}   L returns to local storage",
                binding.qualified
            );
        }
        Ok(())
    }
}

impl Display {
    pub(super) fn local_storage(&mut self, p: &Probe, m: &Machine, panel: &Locals) {
        let filter = panel.filter.as_deref().unwrap_or("all functions");
        self.text(
            X,
            131,
            MINT,
            format!(
                "AXIOM LOCAL STORAGE    {}    Page {} of {}",
                clip(filter, 29),
                panel.offset / ROWS + 1,
                panel.indices.len().div_ceil(ROWS).max(1)
            ),
        );
        self.text(
            X,
            153,
            GOLD,
            "Raw bytes in address order. Sharing can hide a binding's earlier value.",
        );
        self.rect(X - 5, 174, 615, 20, INSET);
        self.text(
            X,
            180,
            FAINT,
            "W > FUNCTION.LOCAL             TYPE     ADDR   BYTES           SLOT / USE",
        );
        if panel.indices.is_empty() {
            self.big(X + 12, 235, INK, "No local storage map");
            self.text(
                X + 12,
                269,
                MUTED,
                "This cartridge has no recorded AXIOM local bindings.",
            );
            self.text(
                X + 12,
                291,
                MUTED,
                "Rebuild with the associated debug map or use /mem symbol.",
            );
        }
        for (row, &index) in panel
            .indices
            .iter()
            .skip(panel.offset)
            .take(ROWS)
            .enumerate()
        {
            let binding = &p.listing.bindings[index];
            let y = START + ROW_HEIGHT * row + 6;
            if row % 2 == 1 {
                self.rect(X - 5, y - 6, 615, ROW_HEIGHT - 1, INSET);
            }
            if binding.declaration.is_some() {
                self.text(X + 16, y, CYAN, ">");
            }
            if let Some(addr) = binding.address {
                self.text(X, y, MINT, "W");
                self.text(X + 320, y, CYAN, format!("{addr:04X}"));
            } else {
                self.text(X + 320, y, FAINT, "----");
            }
            self.text(X + 32, y, INK, clip(&binding.qualified, 25));
            self.text(X + 248, y, MUTED, clip(&binding.ty, 8));
            self.text(
                X + 376,
                y,
                if binding.address.is_some() {
                    INK
                } else {
                    FAINT
                },
                binding.bytes(m),
            );
            let slot = binding.slot.map_or_else(|| "-".into(), |v| v.to_string());
            let suffix = match (binding.shared, binding.inlined.is_some()) {
                (true, true) => "share+inl",
                (true, false) => "shared",
                (false, true) => "inlined",
                _ => "own",
            };
            self.text(
                X + 504,
                y,
                if binding.shared { GOLD } else { MUTED },
                clip(&format!("{slot} {suffix}"), 13),
            );
        }
        self.text(
            X,
            505,
            MUTED,
            "Click row for RAM, W to watch, > for source. First four bytes shown.",
        );
        self.text(
            X,
            524,
            CYAN,
            "[ ] Page   /locals function   /eval @function.local   L Code",
        );
        self.text(
            X,
            543,
            FAINT,
            "Storage may be out of scope. A watch covers every use of the slot.",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn real_local_slots_support_inspection_navigation_and_write_watches() {
        let code = include_str!("../../../../examples/constraints/locals.ax");
        let build =
            crate::project::build(Path::new("locals.ax"), &crate::Args::default(), code).unwrap();
        let map = build.debug_info();
        let mut m = Machine::new(&build.image.rom).unwrap();
        let mut p = Probe::new(true, &map);
        p.execute(&mut m, "locals main").unwrap();
        let panel = p.locals.as_ref().unwrap();
        assert!(!panel.indices.is_empty());
        let row = panel
            .indices
            .iter()
            .position(|&i| p.listing.bindings[i].qualified == "main.current")
            .unwrap();
        let y = START + row * ROW_HEIGHT + 3;
        let address = p.listing.address("main.current").unwrap();
        let mut display = Display::new();
        display.paint(&mut p, &mut m);
        p.handle_click(&mut m, X + 10, y).unwrap();
        assert_eq!(m.watchpoints()[0].start, address);
        p.action(&mut m, Key::Space).unwrap();
        p.advance(&mut m, [0; 2]).unwrap();
        assert!(p.notice.starts_with("Watch"));
        assert_eq!(m.peek(address), 30);
        p.execute(&mut m, "eval @main.current").unwrap();
        assert!(p.notice.contains("= 30 "));
        p.handle_click(&mut m, X + 140, y).unwrap();
        assert_eq!((p.page, p.memory), (1, address));
        p.action(&mut m, Key::L).unwrap();
        assert_eq!(p.page, 0);
        assert!(p.locals.is_some());
        p.handle_click(&mut m, X + 19, y).unwrap();
        assert!(p.locals.is_none());
        let pos = p.listing.location(p.cursor(&m)).unwrap();
        assert_eq!(p.listing.line_name(pos), "locals.ax:30");
        p.action(&mut m, Key::L).unwrap();
        assert!(p.locals.is_some());
        p.action(&mut m, Key::L).unwrap();
        assert!(p.locals.is_none());
    }

    #[test]
    fn shared_unavailable_and_duplicated_slots_are_explicit() {
        let (mut m, mut map) = super::super::axiom_test::cartridge();
        let mut locals = vec![
            json!({"function":"a","name":"v","address":8,"bytes":2,"type":"U16","shared":true,"slot":1,"inlined_into":"root"}),
            json!({"function":"a","name":"gone","address":null,"bytes":1}),
            json!({"function":"b","name":"v","address":8,"bytes":1,"type":"U8","shared":true,"slot":1}),
            json!({"function":"b","name":"v","address":17,"bytes":1,"type":"U8","shared":false,"slot":3}),
            json!({"function":"b","name":"invalid","address":65535,"bytes":2}),
        ];
        for i in 0..30 {
            locals.push(json!({"function":"tail","name":format!("v{i}"),"address":i,"bytes":1}));
        }
        map["locals"] = json!(locals);
        let mut p = Probe::new(true, &map);
        m.poke_ram(8, 0x50).unwrap();
        m.poke_ram(9, 0xad).unwrap();
        assert_eq!(p.listing.bindings[0].bytes(&m), "50 AD");
        assert_eq!(p.listing.bindings[1].bytes(&m), "Unavailable");
        assert!(p.listing.bindings[0].shared);
        p.execute(&mut m, "locals root").unwrap();
        assert_eq!(p.locals.as_ref().unwrap().indices, [0]);
        assert!(p.execute(&mut m, "locals missing").is_err());
        for bad in [
            "eval @b.v",
            "mem b.invalid",
            "watch w a.gone",
            "eval @a.gone",
        ] {
            assert!(p.execute(&mut m, bad).is_err(), "{bad}");
        }
        p.execute(&mut m, "locals").unwrap();
        let before = m.state().unwrap();
        p.handle_click(&mut m, X + 12, START + 4).unwrap();
        assert_eq!(m.watchpoints()[0].end, 9);
        assert!(
            p.handle_click(&mut m, X + 7, START + ROW_HEIGHT + 4)
                .is_err()
        );
        p.navigate(&m, 2);
        assert_eq!(p.locals.as_ref().unwrap().offset, 2 * ROWS);
        Display::new().paint(&mut p, &mut m);
        assert!(m.state().unwrap() == before);
        p.action(&mut m, Key::Home).unwrap();
        assert_eq!(p.locals.as_ref().unwrap().offset, 0);
    }
}
