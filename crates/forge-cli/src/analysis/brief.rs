//! Bounded project summaries. Measure UTF-8 after JSON escaping, account
//! for array commas, and never split a symbol or diagnostic across pages.
use super::*;
type Rows = Vec<Value>;

pub fn histogram(warnings: &[Value]) -> Value {
    let mut counts = BTreeMap::new();
    for item in warnings {
        if let Some(code) = item["code"].as_str() {
            *counts.entry(code).or_insert(0usize) += 1;
        }
    }
    json!(counts)
}

pub fn context(b: &Build, response: &mut Value, offset: usize, limit: usize, paged: bool) {
    let all = b.image.symbols.iter().filter(|(n, _)| !n.starts_with("__"));
    let total = all.clone().count();
    let items = all
        .skip(offset)
        .take(limit)
        .map(|(n, x)| json!([n, x]))
        .collect::<Vec<_>>();
    if paged {
        response["symbols"] = json!({"total":total,"offset":offset,"items":items});
    } else {
        response["symbols"] = Value::Array(items);
        response["symbol_offset"] = json!(offset);
        response["symbol_count"] = json!(total);
    }
    let diagnostics = inspect(b);
    response["diagnostic_count"] = json!(diagnostics.len());
    response["diagnostic_counts"] = histogram(&diagnostics);
    response["dependencies"] = json!(b.unit.object.dependencies);
    if let Some(o) = &b.ax {
        let routines =
            o.ir.routines
                .iter()
                .map(|r| {
                    json!([
                        &r.name,
                        r.args
                            .iter()
                            .map(|n| o.ir.symbols[n].ty)
                            .collect::<Vec<_>>(),
                        r.ret,
                        r.context
                    ])
                })
                .collect::<Vec<_>>();
        response["routine_count"] = json!(routines.len());
        response["routines"] = Value::Array(routines);
        response["optimization"] = json!({
            "replacements":o.ir.flow.replacements, "specializations":o.ir.flow.specializations,
            "dead_stores":o.ir.flow.dead_stores, "dead_actions":o.ir.flow.dead_actions,
            "inlined":o.ir.flow.inlined_into.len(),
            "interrupt_symbols":o.ir.flow.interrupt_observed.len(),
            "interrupt_dma":o.ir.flow.interrupt_dma,
            "dma_ram_pages":o.ir.flow.dma_ram_pages,
            "tracked_ram":o.ir.flow.tracked_ram,
            "retained_across_calls":o.ir.flow.retained_across_calls,
            "path_constants":o.ir.flow.path_constants,
            "common_values":o.ir.flow.common_values,
            "zero_page_copies":o.ir.flow.zero_page_copies
        });
    }
}

// Each field can yield a prefix. Process in rounds so a large symbol
// table cannot crowd all signatures, inputs or timing observations out.
struct Field {
    key: &'static str,
    rows: std::vec::IntoIter<Value>,
}
fn rows<'a>(root: &'a mut Value, key: &str) -> Option<&'a mut Rows> {
    let slot = root.get_mut(key)?;
    if slot.is_object() {
        slot.get_mut("items")?.as_array_mut()
    } else {
        slot.as_array_mut()
    }
}
fn bytes(value: &Value) -> R<usize> {
    Ok(serde_json::to_vec(value)?.len())
}
pub fn fit(v: &mut Value, budget: usize, compact: bool) -> R<()> {
    let mut fields = Vec::new();
    for key in [
        "symbols",
        "functions",
        "hotspots",
        "diagnostics",
        "routines",
        "dependencies",
        "constraints",
        "warnings",
    ] {
        if let Some(items) = rows(v, key) {
            fields.push(Field {
                key,
                rows: std::mem::take(items).into_iter(),
            });
        }
    }
    let map = v.as_object_mut().expect("project report is an object");
    map.retain(|_, value| !value.is_null());
    // Counters replace potentially unbounded feedback logs in compact
    // reports. Full details are available through build and optimize.
    if let Some(feedback) = map.get_mut("feedback").and_then(Value::as_object_mut)
        && let Some(Value::Array(changes)) = feedback.remove("changes")
    {
        feedback.insert("changed_sites".into(), json!(changes.len()));
    }
    if compact {
        map.remove("memory");
    }
    map.insert("truncated".into(), Value::Bool(false));
    let mut used = bytes(v)?;
    // Reserve enough room to make forward progress on a symbol page.
    let minimum = if let Some(Field {
        key: "symbols",
        rows,
    }) = fields.first()
    {
        rows.as_slice().first().map(bytes).transpose()?.unwrap_or(0)
    } else {
        0
    };
    // A full NTSC report includes the worst samples and the first failing
    // service. Keep the timing verdict on small pages without letting those
    // records prevent even one symbol from being returned.
    if used + minimum > budget
        && let Some(summary) = v.get_mut("ntsc_vblank").and_then(Value::as_object_mut)
    {
        summary.retain(|k, _| {
            matches!(
                k.as_str(),
                "passed"
                    | "completed"
                    | "incomplete"
                    | "rti_misses"
                    | "video_misses"
                    | "min_rti_slack_dots"
                    | "min_video_slack_dots"
                    | "reserve_misses"
                    | "first_failure"
            )
        });
        if let Some(failure) = summary
            .get_mut("first_failure")
            .and_then(Value::as_object_mut)
        {
            failure.retain(|k, _| matches!(k.as_str(), "reason" | "phase" | "frame"));
        }
        v["truncated"] = Value::Bool(true);
        used = bytes(v)?;
    }
    for key in [
        "memory",
        "undocumented",
        "locals",
        "optimization",
        "diagnostic_counts",
        "cache_hits",
        "changes",
        "limits",
        "instructions",
        "feedback",
        "rom_bytes",
        "chr_used",
        "sram_free",
        "source",
    ] {
        if used + minimum <= budget {
            break;
        }
        if v.as_object_mut().unwrap().remove(key).is_some() {
            v["truncated"] = Value::Bool(true);
            used = bytes(v)?;
        }
    }
    if used + minimum > budget {
        return Err(format!("E9001 context needs at least {} UTF-8 bytes. Raise max-tokens or reduce the selected detail.",used+minimum).into());
    }
    while !fields.is_empty() {
        let mut next = Vec::new();
        for mut field in fields {
            let Some(item) = field.rows.next() else {
                continue;
            };
            let dest = rows(v, field.key).unwrap();
            let cost = bytes(&item)? + usize::from(!dest.is_empty());
            if used + cost <= budget {
                used += cost;
                dest.push(item);
                next.push(field);
            } else {
                v["truncated"] = Value::Bool(true);
            }
        }
        fields = next;
    }
    debug_assert!(bytes(v)? <= budget);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_json_limits_escaped_and_multibyte_rows() {
        let report = json!({"symbols":{"offset":2,"items":[["đá",1],["line\n\"",2],["x".repeat(4096),5]],"total":5},
            "functions":[1,2,3,4,5], "memory":{"raw":"x".repeat(2048)}, "crc32":"fedcba98"});
        for n in (1..4600).step_by(17) {
            let mut v = report.clone();
            if fit(&mut v, n, false).is_ok() {
                assert!(bytes(&v).unwrap() <= n);
                assert_eq!(v["symbols"]["items"][0][0], "đá");
                assert!(!v["symbols"]["items"].as_array().unwrap().is_empty());
                assert_eq!(v["symbols"]["total"], 5);
            }
        }
    }
}
