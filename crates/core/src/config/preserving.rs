//! Conservative TOML edits for the settings window. Use the same parser as
//! Config, including for quoted keys and values spanning multiple lines.

use super::{AccountConfig, Config, ConfigError};
use toml::de::{DeTable, DeValue};
use toml::Table;

pub(super) fn error() -> ConfigError {
    ConfigError::Parse("기존 설정과 주석을 유지하며 저장할 수 없습니다".into())
}

struct Section {
    name: &'static str,
    values: Table,
    at: Option<usize>,
    dotted: bool,
}

impl Section {
    fn managed(&self, key: &str) -> bool {
        match self.name {
            "general" => key == "poll_minutes",
            _ => matches!(
                key,
                "dock"
                    | "position"
                    | "autostart"
                    | "ghost"
                    | "density"
                    | "caption"
                    | "metric"
                    | "theme"
                    | "idle_opacity"
                    | "show_capsule"
                    | "show_rank_badges"
                    | "hide_in_fullscreen"
                    | "vertical_on_side"
            ),
        }
    }
}

// Scalar, array and inline-table spans let the scanner jump over any
// embedded newlines, even if a string contains an apparent table header.
fn multiline(table: &DeTable<'_>, text: &str, ends: &mut Vec<std::ops::Range<usize>>) {
    for value in table.values() {
        let span = value.span();
        match value.get_ref() {
            DeValue::Table(t) if !text[span.clone()].starts_with('{') => multiline(t, text, ends),
            DeValue::Array(items)
                if text[span.clone()].starts_with("[[")
                    && items
                        .first()
                        .is_some_and(|item| matches!(item.get_ref(), DeValue::Table(_))) =>
            {
                for item in items.iter() {
                    if let DeValue::Table(t) = item.get_ref() {
                        multiline(t, text, ends);
                    }
                }
            }
            _ if text[span.clone()].contains('\n') => ends.push(span),
            _ => {}
        }
    }
}

fn encode(value: &toml::Value) -> Result<String, ConfigError> {
    // CRLF conversion must not change embedded newlines.
    match value.as_str() {
        Some(s) if s.contains(['\n', '\r']) => Ok(serde_json::to_string(s)
            .map_err(|_| error())?
            .replace('\u{7f}', "\\u007f")),
        _ => Ok(value.to_string()),
    }
}

#[derive(Default)]
struct AccountBlock {
    text: String,
    // Insert missing fields immediately below the header, before any subtable.
    fields_at: usize,
    changes: std::collections::BTreeMap<String, Option<toml::Value>>,
}

impl AccountBlock {
    fn start(
        &mut self,
        header: &str,
        old: &AccountConfig,
        new: &AccountConfig,
    ) -> Result<(), ConfigError> {
        self.text.push_str(header);
        self.fields_at = self.text.len();
        let before = Table::try_from(old).map_err(|_| error())?;
        let after = Table::try_from(new).map_err(|_| error())?;
        for key in before.keys().chain(after.keys()) {
            if before.get(key) != after.get(key) {
                self.changes.insert(key.clone(), after.get(key).cloned());
            }
        }
        Ok(())
    }

    fn field(
        &mut self,
        line: &str,
        key: &str,
        span: std::ops::Range<usize>,
    ) -> Result<(), ConfigError> {
        match self.changes.remove(key) {
            None => self.text.push_str(line),
            Some(Some(value)) => {
                self.text.push_str(&line[..span.start]);
                self.text.push_str(&encode(&value)?);
                self.text.push_str(&line[span.end..]);
            }
            Some(None) => {
                let note = line[span.end..].trim_start();
                if note.starts_with('#') {
                    self.text.push_str(note);
                }
            }
        }
        Ok(())
    }

    fn finish(mut self, account: &AccountConfig, newline: &str) -> Result<String, ConfigError> {
        if self.fields_at == 0 {
            self.text.push_str(&format!("[[accounts]]{newline}"));
            self.fields_at = self.text.len();
            self.changes.extend(
                Table::try_from(account)
                    .map_err(|_| error())?
                    .into_iter()
                    .map(|(k, v)| (k, Some(v))),
            );
        }
        let mut added = String::new();
        for (key, value) in self.changes {
            if let Some(value) = value {
                added.push_str(&format!("{key} = {}{newline}", encode(&value)?));
            }
        }
        if !added.is_empty() && !self.text[..self.fields_at].ends_with('\n') {
            added.insert_str(0, newline);
        }
        self.text.insert_str(self.fields_at, &added);
        Ok(self.text)
    }
}

pub(super) fn rewrite(config: &Config, existing: &str) -> Result<String, ConfigError> {
    let newline = if existing.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut out = String::new();
    let text = if let Some(text) = existing.strip_prefix('\u{feff}') {
        out.push('\u{feff}');
        text
    } else {
        existing
    };
    let root = DeTable::parse(text).map_err(|_| error())?;
    let mut spans = Vec::new();
    multiline(root.get_ref(), text, &mut spans);
    spans.sort_by_key(|span| std::cmp::Reverse(span.start));

    let mut sections = [
        Section {
            name: "general",
            values: Table::try_from(&config.general).map_err(|_| error())?,
            at: None,
            dotted: false,
        },
        Section {
            name: "rail",
            values: Table::try_from(&config.rail).map_err(|_| error())?,
            at: None,
            dotted: false,
        },
    ];
    let mut section = "root";
    let mut root_start = None;
    let original = toml::from_str::<Config>(text).ok();
    let editing = original
        .as_ref()
        .is_none_or(|old| old.accounts != config.accounts);
    let mut accounts_at = None;
    let mut blocks = std::collections::BTreeMap::<String, AccountBlock>::new();
    let mut current = None;
    let mut account_index = 0;
    let mut comments = String::new();
    let mut pos = 0;
    while pos < text.len() {
        let start = pos;
        pos = text[start..]
            .find('\n')
            .map_or(text.len(), |n| start + n + 1);
        while spans.last().is_some_and(|s| s.start < pos) {
            let end = spans.pop().unwrap().end;
            pos = text[end..].find('\n').map_or(text.len(), |n| end + n + 1);
        }
        let line = &text[start..pos];
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            comments.push_str(line);
            continue;
        }
        let parsed = DeTable::parse(line).map_err(|_| error())?;
        let (key, value) = parsed.get_ref().iter().next().ok_or_else(error)?;
        let key = key.get_ref().as_ref();
        let header = trimmed.starts_with('[');
        if editing && header && key == "accounts" {
            if matches!(value.get_ref(), DeValue::Array(_)) {
                // A top-level array header starts a new account. A nested
                // [[accounts.extension]] parses as a table rooted at accounts.
                if account_index == 0 {
                    out.push_str(&comments);
                    comments.clear();
                    root_start.get_or_insert(out.len());
                    accounts_at = Some(out.len());
                }
                let old = original
                    .as_ref()
                    .and_then(|c| c.accounts.get(account_index));
                current = None;
                if let Some((old, new)) = old.and_then(|a| config.account(&a.id).map(|b| (a, b))) {
                    let block = blocks.entry(old.id.clone()).or_default();
                    block.text.push_str(&comments);
                    block.start(line, old, new)?;
                    current = Some(old.id.as_str());
                }
                account_index += 1;
                section = "account";
            } else {
                if let Some(block) = current.and_then(|id| blocks.get_mut(id)) {
                    block.text.push_str(&comments);
                    block.text.push_str(line);
                }
                section = "extension";
            }
            comments.clear();
            continue;
        }
        if !header && matches!(section, "account" | "extension") {
            if let Some(block) = current.and_then(|id| blocks.get_mut(id)) {
                block.text.push_str(&comments);
                if section == "account" {
                    block.field(line, key, value.span())?;
                } else {
                    block.text.push_str(line);
                }
            }
            comments.clear();
            continue;
        }
        out.push_str(&comments);
        comments.clear();
        root_start.get_or_insert(out.len());
        if header {
            section = match (key, value.get_ref()) {
                ("rail", DeValue::Table(t)) if t.contains_key("position") => "position",
                ("rail", DeValue::Table(t)) if t.is_empty() => "rail",
                ("general", DeValue::Table(t)) if t.is_empty() => "general",
                _ => "other",
            };
            if section == "position" {
                continue;
            }
            out.push_str(line);
            if let Some(target) = sections.iter_mut().find(|s| s.name == section) {
                if !line.ends_with('\n') {
                    out.push_str(newline);
                }
                target.at = Some(out.len());
            }
            continue;
        }
        if editing && section == "root" && key == "accounts" {
            // Inline arrays have no [[accounts]] headers. Preserve extension
            // values when converting their entries into regular tables.
            let fields: Table = toml::from_str(line).map_err(|_| error())?;
            if let Some(items) = fields["accounts"].as_array() {
                for item in items {
                    let Some(table) = item.as_table() else {
                        continue;
                    };
                    let Some(id) = table.get("id").and_then(|id| id.as_str()) else {
                        continue;
                    };
                    let Some(old) = original.as_ref().and_then(|c| c.account(id)) else {
                        continue;
                    };
                    let Some(new) = config.account(id) else {
                        continue;
                    };
                    let block = blocks.entry(id.to_owned()).or_default();
                    block.start(&format!("[[accounts]]{newline}"), old, new)?;
                    for (k, v) in table {
                        let prefix = format!("{} = ", toml::Value::String(k.clone()));
                        let encoded = encode(v)?;
                        block.field(
                            &format!("{prefix}{encoded}{newline}"),
                            k,
                            prefix.len()..prefix.len() + encoded.len(),
                        )?;
                    }
                }
            }
            let note = line[value.span().end..].trim_start();
            if note.starts_with('#') {
                out.push_str(note);
            }
            continue;
        }
        if section == "position" {
            continue;
        }

        // TOML also permits rail.density = ... and rail = { ... } at
        // the root. Keep dotted keys dotted and never redefine the table.
        let (owner, key, value) = if section == "root" && matches!(key, "rail" | "general") {
            let target = sections
                .iter_mut()
                .find(|s| s.name == key)
                .ok_or_else(error)?;
            let range = value.span();
            let DeValue::Table(fields) = value.get_ref() else {
                return Err(error());
            };
            if line[range.clone()].starts_with('{') {
                let mut original: Table = toml::from_str(line).map_err(|_| error())?;
                let table = original
                    .get_mut(key)
                    .and_then(|v| v.as_table_mut())
                    .ok_or_else(error)?;
                table.retain(|k, _| !target.managed(k));
                table.extend(std::mem::take(&mut target.values));
                out.push_str(&line[..range.start]);
                out.push_str(&toml::Value::Table(std::mem::take(table)).to_string());
                out.push_str(&line[range.end..]);
                continue;
            }
            target.at.get_or_insert(out.len());
            target.dotted = true;
            let (field, v) = fields.iter().next().ok_or_else(error)?;
            (key, field.get_ref().as_ref(), v)
        } else {
            (section, key, value)
        };

        if let Some(target) = sections
            .iter_mut()
            .find(|s| s.name == owner && s.managed(key))
        {
            let range = value.span();
            // position.x / position.y are replaced by one inline table.
            if key == "position" && !line[range.clone()].starts_with('{') {
                if let Some((_, note)) = line.split_once('#') {
                    out.push('#');
                    out.push_str(note);
                }
                continue;
            }
            if let Some(new) = target.values.remove(key) {
                out.push_str(&line[..range.start]);
                out.push_str(&new.to_string());
                out.push_str(&line[range.end..]);
            } else if line[range.end..].trim_start().starts_with('#') {
                out.push_str(line[range.end..].trim_start());
            }
        } else {
            out.push_str(line);
        }
    }

    if let Some(block) = current
        .and_then(|id| blocks.get_mut(id))
        .filter(|_| matches!(section, "account" | "extension"))
    {
        block.text.push_str(&comments);
    } else {
        out.push_str(&comments);
    }

    // Insert backwards so earlier byte offsets stay valid. Empty accounts
    // belong at the root, before the first table, even on deletion.
    let mut inserts = Vec::new();
    for section in sections {
        if section.values.is_empty() {
            continue;
        }
        let mut block = String::new();
        if section.at.is_none() {
            block.push_str(&format!("[{}]{newline}", section.name));
        }
        for (key, value) in section.values {
            if section.dotted {
                block.push_str(section.name);
                block.push('.');
            }
            block.push_str(&format!("{key} = {value}{newline}"));
        }
        // On tied offsets, new keys must precede the next header.
        inserts.push((
            section.at.unwrap_or(out.len()),
            if section.at.is_some() { 1 } else { 2 },
            block,
        ));
    }
    if editing && config.accounts.is_empty() {
        inserts.push((
            root_start.unwrap_or(out.len()),
            0,
            format!("accounts = []{newline}"),
        ));
    } else if editing {
        let mut block = String::new();
        for account in &config.accounts {
            if !block.is_empty() && !block.ends_with('\n') {
                block.push_str(newline);
            }
            block.push_str(
                &blocks
                    .remove(&account.id)
                    .unwrap_or_default()
                    .finish(account, newline)?,
            );
        }
        let at = accounts_at.unwrap_or(out.len());
        if at < out.len() && !block.ends_with('\n') {
            block.push_str(newline);
        }
        inserts.push((at, 3, block));
    }
    inserts.sort_by_key(|(at, order, _)| std::cmp::Reverse((*at, *order)));
    for (at, _, mut block) in inserts {
        if !out[..at].ends_with(['\n', '\u{feff}']) && at > 0 {
            block.insert_str(0, newline);
        }
        out.insert_str(at, &block);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    const FIRST:&str = "[[accounts]] # first\nid='a'\nprovider='claude'\ninitial='A'\nlabel = 'old'  # keep\nunknown = [1,\n 2] # extra\n[accounts.plugin] # nested\nlabel = 'private'\n[[accounts.plugin.rules]]\nflag = true\n";
    const SECOND:&str = "\n# sibling\n[[accounts]] # second\nid='b'\nprovider='grok'\ninitial='G'\ncustom = { a=3 }\n[accounts.future]\nvalue = 'unchanged'\n";

    #[test]
    fn display_only_keeps_account_text_verbatim() {
        let text = format!("[rail]\nghost=true\n{FIRST}{SECOND}").replace('\n', "\r\n");
        let mut config = Config::from_toml(&text).unwrap();
        config.rail.ghost = false;
        let result = config.update_toml_preserving(&text).unwrap();
        assert!(result.contains(&text[text.find("[[accounts]]").unwrap()..]));
    }
    #[test]
    fn account_changes_preserve_extensions_and_follow_ids() {
        let text = format!("{FIRST}{SECOND}");
        let mut config = Config::from_toml(&text).unwrap();
        config.accounts[0].label = "new".into();
        config.accounts[0].manual = true;
        let result = config.update_toml_preserving(&text).unwrap();
        assert!(result.contains("label = \"new\"  # keep\nunknown = [1,\n 2] # extra"));
        assert!(result.contains(&FIRST[FIRST.find("[accounts.plugin]").unwrap()..]));
        assert!(result.contains(SECOND));
        config.accounts.swap(0, 1);
        let swapped = config.update_toml_preserving(&result).unwrap();
        assert!(swapped.contains(SECOND));
        assert!(swapped.find("# second") < swapped.find("# first"));
        config.accounts.remove(1);
        let remaining = config.update_toml_preserving(&swapped).unwrap();
        assert!(remaining.contains(SECOND));
        assert!(!remaining.contains("accounts.plugin"));
    }
}
