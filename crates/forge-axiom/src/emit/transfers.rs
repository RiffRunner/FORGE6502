//! Fixed-address transfers checked by lower::locals::assign_registers.
//! A captured port is read once. Register stores and immediate compares
//! never reload the source. Conditional transfers keep their source spans.
use super::*;

fn mnemonic(reg: char, op: [&'static str; 3]) -> &'static str {
    match reg {
        'a' => op[0],
        'x' => op[1],
        'y' => op[2],
        _ => unreachable!("checked register"),
    }
}

impl Gen<'_> {
    pub(super) fn transfers(&mut self, actions: &[Action], held: &BTreeMap<String, char>) {
        for action in actions {
            self.span = action.span;
            let value = match &action.effect {
                Effect::Write(n, _, v) if held.contains_key(n) => {
                    if let Some(step) = v.index_step(n, held[n]) {
                        self.ins(step);
                        continue;
                    }
                    let src = self.operand(v, 0).expect("checked direct byte");
                    self.op(mnemonic(held[n], ["lda", "ldx", "ldy"]), src);
                    continue;
                }
                Effect::Write(_, _, v) | Effect::Broadcast(v, _) => v,
                Effect::Return(None) => {
                    self.op("jmp", self.end.clone());
                    continue;
                }
                Effect::If(condition, yes, no) => {
                    self.guard_transfer(held, condition, yes, no, action.rare);
                    continue;
                }
                _ => unreachable!("checked transfer body"),
            };
            let store = match &value.node {
                Node::Read(n, None) if held.contains_key(n) => {
                    mnemonic(held[n], ["sta", "stx", "sty"])
                }
                _ => {
                    self.op(
                        "lda",
                        self.operand(value, 0).expect("checked transfer source"),
                    );
                    "sta"
                }
            };
            match &action.effect {
                Effect::Write(n, i, _) => {
                    let index = i.as_ref().and_then(Value::imm).unwrap_or(0) as u16;
                    self.op(store, self.addr(n, index * self.ir.symbols[n].stride));
                }
                Effect::Broadcast(_, targets) => {
                    for (n, i) in targets {
                        self.op(
                            store,
                            self.addr(n, i.unwrap_or(0) * self.ir.symbols[n].stride),
                        );
                    }
                }
                _ => unreachable!("checked transfer destination"),
            }
        }
    }

    fn guard_transfer(
        &mut self,
        held: &BTreeMap<String, char>,
        condition: &Value,
        yes: &[Action],
        no: &[Action],
        rare: bool,
    ) {
        let Node::Binary(op, value, imm) = &condition.node else {
            unreachable!("checked predicate")
        };
        let Node::Read(name, None) = &value.node else {
            unreachable!("checked register")
        };
        let k = imm.imm().expect("checked byte");
        let cmp = mnemonic(held[name], ["cmp", "cpx", "cpy"]);
        // Normalize greater-than and less-or-equal without changing
        // the byte being tested. #256 is not representable.
        if k == 255 && matches!(op.as_str(), ">" | "<=") {
            self.transfers(if op == "<=" { yes } else { no }, held);
            return;
        }
        let (branch, threshold) = match op.as_str() {
            "==" => ("bne", k),
            "!=" => ("beq", k),
            "<" => ("bcs", k),
            ">=" => ("bcc", k),
            "<=" => ("bcs", k + 1),
            ">" => ("bcc", k + 1),
            _ => unreachable!("checked comparison"),
        };
        let other = self.lab();
        self.op(cmp, format!("#{}", hex(threshold)));
        self.op(branch, &other);
        let moving = rare && self.allow_cold && !yes.is_empty() && self.cold.len() < 128;
        if moving {
            let entry = self.lab();
            self.cold.push(cold::Hint {
                entry: entry.clone(),
                hot: other.clone(),
                needs_jump: no.is_empty(),
            });
            self.label(&entry);
            self.allow_cold = false;
        }
        self.transfers(yes, held);
        if moving {
            self.allow_cold = true;
        }
        if no.is_empty() {
            self.label(&other);
        } else {
            let end = self.lab();
            // An explicit return already closes this arm.
            if !matches!(yes.last().map(|a| &a.effect), Some(Effect::Return(None))) {
                self.op("jmp", &end);
            }
            self.label(&other);
            self.transfers(no, held);
            self.label(&end);
        }
    }
}
