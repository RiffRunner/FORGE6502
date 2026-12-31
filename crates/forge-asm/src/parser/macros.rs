//! One-pass, bounded macro interpolation. Expanded fields are never scanned
//! again for other parameters. Only complete identifier tokens are eligible
//! for bare substitution, which avoids changing strings or a larger name.
use super::*;

pub(super) struct Macro {
    parameters: Vec<String>,
    locals: BTreeSet<String>,
    body: Vec<String>,
    escaped: bool,
}

fn parameter_len(tail: &str) -> usize {
    tail.find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(tail.len())
}

impl Macro {
    pub(super) fn new(parameters: Vec<String>, mut body: Vec<String>) -> Result<Self, String> {
        let mut locals = BTreeSet::new();
        let mut escaped = false;
        let mut nesting = 0_usize;
        for line in &mut body {
            let (op, rest) = split_word(line);
            match op.to_ascii_lowercase().as_str() {
                ".macro" => return Err("a macro cannot define a nested macro".into()),
                ".if" | ".ifdef" | ".ifndef" | ".repeat" => nesting += 1,
                ".endif" | ".endrepeat" | ".endrep" => nesting = nesting.saturating_sub(1),
                ".local" => {
                    if nesting != 0 || rest.is_empty() {
                        return Err(".local needs names at macro top level".into());
                    }
                    for id in args(rest)? {
                        if !valid_name(id)
                            || id.starts_with(['@', '.'])
                            || archive::macro_local(id)
                            || parameters.iter().any(|p| p == id)
                            || !locals.insert(id.into())
                        {
                            return Err(format!("invalid or duplicate macro local '{id}'"));
                        }
                        if locals.len() > 64 {
                            return Err("macro local count limit exceeded".into());
                        }
                    }
                    line.clear();
                }
                _ => (),
            }
            if !escaped {
                escaped = line.split('\\').skip(1).any(|tail| {
                    let id = &tail[..parameter_len(tail)];
                    parameters.iter().any(|p| p == id)
                });
            }
        }
        Ok(Self {
            parameters,
            locals,
            body,
            escaped,
        })
    }

    pub(super) fn expand(&self, rest: &str, id: usize, budget: usize) -> Result<String, String> {
        let fields = split_args(rest, true)?;
        if fields.len() != self.parameters.len() {
            return Err("wrong macro argument count".into());
        }
        let prefix = format!("__macro{id}_");
        let mut expanded = String::new();
        for line in &self.body {
            let mut tail = line.as_str();
            let mut quote = None;
            while !tail.is_empty() {
                let c = tail.chars().next().unwrap();
                if let Some(s) = tail.strip_prefix("%%")
                    && quote.is_none()
                {
                    expanded.push_str(&prefix);
                    tail = s;
                } else if let Some(s) = tail.strip_prefix('\\') {
                    let len = parameter_len(s);
                    if let Some(index) = self.parameters.iter().position(|p| p == &s[..len]) {
                        expanded.push_str(fields[index]);
                        tail = &s[len..];
                    } else if quote.is_some() && !s.is_empty() {
                        let width = 1 + s.chars().next().unwrap().len_utf8();
                        expanded.push_str(&tail[..width]);
                        tail = &tail[width..];
                    } else {
                        expanded.push(c);
                        tail = s;
                    }
                } else if quote.is_none() && (expr::is_name_char(c) || c == '$') {
                    let end = tail[1..]
                        .find(|x| !expr::is_name_char(x))
                        .map_or(tail.len(), |n| n + 1);
                    let word = &tail[..end];
                    if self.locals.contains(word) {
                        expanded.push_str(&prefix);
                        expanded.push_str(word);
                    } else if !self.escaped
                        && let Some(index) = self.parameters.iter().position(|p| p == word)
                    {
                        expanded.push_str(fields[index]);
                    } else {
                        expanded.push_str(word);
                    }
                    tail = &tail[end..];
                } else {
                    if quote == Some(c) {
                        quote = None;
                    } else if quote.is_none() && matches!(c, '"' | '\'') {
                        quote = Some(c);
                    }
                    expanded.push(c);
                    tail = &tail[c.len_utf8()..];
                }
                if expanded.len() >= budget {
                    return Err("macro size limit exceeded".into());
                }
            }
            if expanded.len() >= budget {
                return Err("macro size limit exceeded".into());
            }
            expanded.push('\n');
        }
        Ok(expanded)
    }
}
