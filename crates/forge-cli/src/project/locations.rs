//! Translate normalized, expanded AXIOM coordinates back to the input bytes.
//! Intern file data once per inclusion and keep one compact row per emitted
//! line. The 4 MiB / 262144-line expansion checks bound all u32 conversions.
use super::*;
use forge_axiom::Span;

#[derive(Default)]
pub(super) struct SourceMap {
    files: Vec<File>,
    rows: Vec<Row>,
}
struct File {
    name: String,
    revision: String,
    bytes: usize,
    final_column: usize,
}
struct Row {
    file: u32,
    line: u32,
    source: u32,
    expanded: u32,
    bytes: u32,
}
#[derive(Serialize, Debug)]
pub struct Location<'a> {
    pub file: &'a str,
    pub revision: &'a str,
    pub span: Span,
}
impl SourceMap {
    pub fn revisions(&self) -> BTreeMap<String, String> {
        self.files
            .iter()
            .map(|f| (f.name.clone(), f.revision.clone()))
            .collect()
    }
    pub fn file(&mut self, name: &str, src: &str) -> u32 {
        let id = self.files.len() as u32;
        self.files.push(File {
            name: name.to_owned(),
            revision: format!("{:08x}", crc32fast::hash(src.as_bytes())),
            bytes: src.len(),
            final_column: src.rsplit('\n').next().unwrap_or("").len() + 1,
        });
        id
    }
    pub fn line(&mut self, id: u32, line: usize, source: usize, expanded: usize, bytes: usize) {
        self.rows.push(Row {
            file: id,
            line: line as u32,
            source: source as u32,
            expanded: expanded as u32,
            bytes: bytes as u32,
        });
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn original(&self, line: usize) -> Option<(&str, usize)> {
        let pos = self.rows.get(line.checked_sub(1)?)?;
        Some((&self.files[pos.file as usize].name, pos.line as usize))
    }
    fn origin(&self, file: u32, span: Span) -> Location<'_> {
        let f = &self.files[file as usize];
        Location {
            file: &f.name,
            revision: &f.revision,
            span,
        }
    }
    pub fn location(&self, span: Span) -> Option<Location<'_>> {
        let index = span.line.checked_sub(1)?;
        if index == self.rows.len() {
            // AXIOM adds a terminating line feed during expansion. In a file
            // without one the editable end is on the previous line.
            let last = self.rows.last();
            let file = last.map_or(0, |r| r.file);
            let f = self.files.get(file as usize)?;
            let line = last.map_or(1, |r| r.line as usize + usize::from(f.final_column == 1));
            return Some(self.origin(
                file,
                Span {
                    line,
                    column: f.final_column,
                    start: f.bytes,
                    end: f.bytes,
                },
            ));
        }
        let row = self.rows.get(index)?;
        let col = span.column.saturating_sub(1).min(row.bytes as usize);
        let start = row.source as usize + col;
        let mut end = start;
        if span.end > span.start {
            let last = self
                .rows
                .partition_point(|r| (r.expanded as usize) < span.end)
                .saturating_sub(1);
            let final_row = self
                .rows
                .get(last)
                .filter(|r| r.file == row.file)
                .unwrap_or(row);
            let length = span
                .end
                .saturating_sub(final_row.expanded as usize)
                .min(final_row.bytes as usize);
            end = (final_row.source as usize + length).max(start);
        }
        Some(self.origin(
            row.file,
            Span {
                start,
                end,
                line: row.line as usize,
                column: col + 1,
            },
        ))
    }
    pub fn page(&self, offset: usize, limit: usize) -> Value {
        let rows = self
            .rows
            .iter()
            .enumerate()
            .skip(offset)
            .take(limit)
            .map(|(n, r)| {
                let f = &self.files[r.file as usize];
                json!({"expanded_line":n+1,"expanded_start":r.expanded,
                "file":f.name,"revision":f.revision,"line":r.line,"start":r.source,"bytes":r.bytes})
            })
            .collect::<Vec<_>>();
        json!({"total":self.rows.len(),"offset":offset,"items":rows})
    }
}
impl Build {
    pub fn symbol_location(&self, name: &str) -> Option<Location<'_>> {
        let ir = &self.ax.as_ref()?.ir;
        let span = ir
            .symbols
            .get(name)
            .map(|s| s.span)
            .or_else(|| ir.routines.iter().find(|f| f.name == name).map(|f| f.span))
            .or_else(|| ir.imports.get(name).map(|s| s.span))?;
        self.unit.sources.location(span)
    }
    pub fn locations(&self, offset: usize, limit: usize) -> Value {
        self.unit.sources.page(offset, limit)
    }
}
