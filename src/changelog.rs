//! ChangeSet form, XML generation and validation independent of the GUI.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use xml::{ParserConfig, attribute::OwnedAttribute, common::Position, reader::XmlEvent};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Flags {
    pub on_change: bool,
    pub transaction: bool,
    pub relative: bool,
    pub split: bool,
    pub strip: bool,
}
impl Default for Flags {
    fn default() -> Self {
        Self {
            on_change: true,
            transaction: false,
            relative: true,
            split: false,
            strip: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub(crate) struct Item {
    pub path: String,
    pub id: String,
    pub context: String,
    pub labels: String,
    pub rollback: String,
    pub search_path: String,
    pub rollback_search: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<Flags>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Form {
    pub author: String,
    pub prefix: String,
    pub number: String,
    pub labels: String,
    pub context: String,
    pub comment: String,
    pub flags: Flags,
    pub items: Vec<Item>,
    pub manual: bool,
    pub xml: String,
}
impl Default for Form {
    fn default() -> Self {
        Self {
            author: String::new(),
            prefix: "GROM".into(),
            number: String::new(),
            labels: String::new(),
            context: "grom".into(),
            comment: String::new(),
            flags: Flags::default(),
            items: vec![],
            manual: false,
            xml: String::new(),
        }
    }
}

pub(crate) fn relative_path(version: &str, file: &str) -> String {
    let mut parts: Vec<_> = version.split('/').collect();
    parts.pop();
    let target: Vec<_> = file.split('/').collect();
    let shared = parts
        .iter()
        .zip(&target)
        .take_while(|(a, b)| a == b)
        .count();
    format!(
        "{}{}",
        "../".repeat(parts.len() - shared),
        target[shared..].join("/")
    )
}

fn escape(value: &str) -> String {
    xml::escape::escape_str_attribute(value).into_owned()
}
fn inherited<'a>(value: &'a str, default: &'a str) -> &'a str {
    if value.trim().is_empty() {
        default
    } else {
        value.trim()
    }
}

fn sql_tag(version: &str, path: &str, search: &str, flags: &Flags) -> String {
    let path = if flags.relative {
        relative_path(version, path)
    } else {
        search.trim().to_owned()
    };
    format!(
        r#"<sqlFile path="{}" relativeToChangelogFile="{}" splitStatements="{}" stripComments="{}"/>"#,
        escape(&path),
        flags.relative,
        flags.split,
        flags.strip
    )
}

impl Form {
    pub fn task(&self) -> String {
        format!("{}-{}", self.prefix.trim(), self.number.trim())
    }

    pub fn ids(&self, existing: &BTreeSet<String>) -> Vec<String> {
        let task = self.task();
        let prefix = format!("{task}_");
        let highest = existing
            .iter()
            .filter_map(|s| s.strip_prefix(&prefix)?.parse::<u64>().ok())
            .max();
        let numbered = self.items.len() > 1 || existing.contains(&task) || highest.is_some();
        self.items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                if !item.id.trim().is_empty() {
                    item.id.trim().to_owned()
                } else if numbered {
                    format!(
                        "{prefix}{}",
                        u128::from(highest.unwrap_or(0)) + index as u128 + 1
                    )
                } else {
                    task.clone()
                }
            })
            .collect()
    }

    pub fn generate(&self, version: &str, existing: &BTreeSet<String>, indent: &str) -> String {
        let task = self.task();
        let labels = inherited(&self.labels, &task);
        let mut blocks = vec![];
        for (item, id) in self.items.iter().zip(self.ids(existing)) {
            let flags = item.flags.as_ref().unwrap_or(&self.flags);
            let mut lines = vec![format!(
                r#"<changeSet id="{}" author="{}" runOnChange="{}" runInTransaction="{}" context="{}" labels="{}">"#,
                escape(&id),
                escape(self.author.trim()),
                flags.on_change,
                flags.transaction,
                escape(inherited(&item.context, &self.context)),
                escape(inherited(&item.labels, labels))
            )];
            if !self.comment.trim().is_empty() {
                lines.push(format!(
                    "{indent}<comment>{}</comment>",
                    escape(&self.comment)
                ));
            }
            lines.push(format!(
                "{indent}{}",
                sql_tag(version, &item.path, &item.search_path, flags)
            ));
            if !item.rollback.is_empty() {
                lines.push(format!("{indent}<rollback>"));
                lines.push(format!(
                    "{indent}{indent}{}",
                    sql_tag(version, &item.rollback, &item.rollback_search, flags)
                ));
                lines.push(format!("{indent}</rollback>"));
            }
            lines.push("</changeSet>".into());
            blocks.push(lines.join("\n"));
        }
        blocks.join("\n")
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.author.trim().is_empty()
            || self.prefix.trim().is_empty()
            || self.context.trim().is_empty()
        {
            return Err("Заполните автора, префикс задачи и контекст".into());
        }
        let code = self.number.trim();
        if code.is_empty() || !code.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
            return Err("Код задачи должен содержать только буквы, цифры и подчёркивания".into());
        }
        if self.items.is_empty() {
            return Err("Отметьте хотя бы один SQL-файл".into());
        }
        Ok(())
    }
}

#[derive(Default, Debug)]
pub(crate) struct Document {
    pub includes: Vec<(String, bool)>,
    pub changes: Vec<Change>,
}
#[derive(Default, Debug)]
pub(crate) struct Change {
    pub id: String,
    pub author: String,
    pub context: String,
    pub labels: String,
    pub files: Vec<Sql>,
}
#[derive(Debug)]
pub(crate) struct Sql {
    pub path: String,
    pub relative: bool,
    pub rollback: bool,
}

fn attr<'a>(attrs: &'a [OwnedAttribute], key: &str) -> &'a str {
    attrs
        .iter()
        .find(|a| a.name.local_name == key && a.name.prefix.is_none())
        .map_or("", |a| a.value.trim())
}

pub(crate) fn parse(text: &str, fragment: bool) -> Result<Document, String> {
    if text.contains("<!DOCTYPE") {
        return Err("DOCTYPE не поддерживается".into());
    }
    let mut doc = Document::default();
    let mut reader = ParserConfig::new()
        .ignore_comments(false)
        .create_reader(text.as_bytes());
    let mut stack: Vec<String> = vec![];
    let mut root_seen = false;
    loop {
        let event = reader
            .next()
            .map_err(|e| format!("Строка {} — {e}", e.position().row + 1))?;
        let err = |reason: &str| format!("Строка {} — {reason}", reader.position().row + 1);
        match event {
            XmlEvent::StartDocument { encoding, .. } if !encoding.eq_ignore_ascii_case("UTF-8") => {
                return Err(err("ожидается UTF-8"));
            }
            XmlEvent::StartElement {
                name, attributes, ..
            } => {
                let tag = name.local_name;
                let parent = stack.last().map(String::as_str).unwrap_or("");
                let get = |key| attr(&attributes, key);
                if fragment && (name.prefix.is_some() || name.namespace.is_some()) {
                    return Err(err(
                        "используйте элементы без префиксов и объявлений пространств имён",
                    ));
                }
                match (parent, tag.as_str()) {
                    ("", "databaseChangeLog") if !root_seen && name.prefix.is_none() => {
                        root_seen = true
                    }
                    ("", _) => return Err(err("ожидается databaseChangeLog")),
                    ("databaseChangeLog", "include") if !fragment => {
                        if get("file").is_empty() || get("relativeToChangelogFile") != "true" {
                            return Err(err("для include нужен файл относительно master.xml"));
                        }
                        doc.includes.push((get("file").into(), true));
                    }
                    ("databaseChangeLog", "changeSet") => {
                        if get("id").is_empty() || get("author").is_empty() {
                            return Err(err("для changeSet нужны id и author"));
                        }
                        doc.changes.push(Change {
                            id: get("id").into(),
                            author: get("author").into(),
                            context: get("context").into(),
                            labels: get("labels").into(),
                            files: vec![],
                        });
                    }
                    ("changeSet", "comment" | "rollback") => {}
                    ("changeSet" | "rollback", "sqlFile") => {
                        if get("path").is_empty() {
                            return Err(err("не указан путь sqlFile"));
                        }
                        let change = doc
                            .changes
                            .last_mut()
                            .ok_or_else(|| err("sqlFile вне changeSet"))?;
                        change.files.push(Sql {
                            path: get("path").into(),
                            relative: get("relativeToChangelogFile") == "true",
                            rollback: parent == "rollback",
                        });
                    }
                    _ if fragment || parent == "databaseChangeLog" => {
                        return Err(err(&format!("неподдерживаемый элемент {tag}")));
                    }
                    _ => {}
                }
                if fragment {
                    for key in [
                        "runOnChange",
                        "runInTransaction",
                        "relativeToChangelogFile",
                        "stripComments",
                        "splitStatements",
                    ] {
                        if attributes.iter().any(|a| a.name.local_name == key)
                            && !matches!(get(key), "true" | "false")
                        {
                            return Err(err(&format!("некорректное значение {key}")));
                        }
                    }
                }
                stack.push(tag);
            }
            XmlEvent::EndElement { .. } => {
                stack.pop();
            }
            XmlEvent::Comment(comment)
                if !fragment
                    && stack.len() == 1
                    && comment.trim_start().starts_with("<include ") =>
            {
                if let Ok(disabled) = parse(
                    &format!("<databaseChangeLog>{comment}</databaseChangeLog>"),
                    false,
                ) {
                    doc.includes
                        .extend(disabled.includes.into_iter().map(|(file, _)| (file, false)));
                }
            }
            XmlEvent::Characters(s) | XmlEvent::CData(s)
                if fragment
                    && !s.trim().is_empty()
                    && !stack.last().is_some_and(|t| t == "comment") =>
            {
                return Err(err("лишний текст в XML"));
            }
            XmlEvent::EndDocument => break,
            _ => {}
        }
    }
    Ok(doc)
}

pub(crate) fn parse_fragment(xml: &str) -> Result<Vec<Change>, String> {
    let doc = parse(
        &format!("<databaseChangeLog>{xml}</databaseChangeLog>"),
        true,
    )?;
    if doc.changes.is_empty() {
        return Err("Нет changeSet".into());
    }
    for change in &doc.changes {
        let main = change.files.iter().filter(|f| !f.rollback).count();
        if main != 1 || change.files.len() > 2 || change.files[0].rollback {
            return Err(format!(
                "{} — нужен один sqlFile и не более одного файла rollback",
                change.id
            ));
        }
    }
    Ok(doc.changes)
}

pub(crate) fn append(source: &str, xml: &str, indent: &str) -> Result<String, String> {
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let body = source.strip_prefix('\u{feff}').unwrap_or(source);
    let offset = source.len() - body.len();
    let mut reader = quick_xml::Reader::from_str(body);
    let at = loop {
        let pos = reader.buffer_position() as usize;
        match reader.read_event().map_err(|e| e.to_string())? {
            quick_xml::events::Event::End(tag) if tag.name().as_ref() == b"databaseChangeLog" => {
                break offset + pos;
            }
            quick_xml::events::Event::Eof => {
                return Err("Нет закрывающего тега databaseChangeLog".into());
            }
            _ => {}
        }
    };
    let before = source[..at].trim_end_matches([' ', '\t']);
    let mut result = before.to_owned();
    if !before.ends_with('\n') {
        result.push_str(newline)
    }
    for line in xml.lines() {
        result.push_str(indent);
        result.push_str(line);
        result.push_str(newline);
    }
    result.push_str(&source[before.len()..]);
    parse(&result, false)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_unicode_letters_digits_and_underscores_in_task_codes() {
        let mut form = Form {
            author: "Tester".into(),
            items: vec![Item {
                path: "view.sql".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        for code in ["6500", "test", "Тест42", "版本٢", "my_test"] {
            form.number = code.into();
            assert!(form.validate().is_ok());
            let xml = form.generate("version.xml", &BTreeSet::new(), "    ");
            assert_eq!(parse_fragment(&xml).unwrap()[0].id, format!("GROM-{code}"));
        }

        for invalid in ["", "два слова", "test/2", "🧪"] {
            form.number = invalid.into();
            assert!(form.validate().is_err());
        }
    }

    #[test]
    fn continues_task_numbering_and_escapes_text() {
        let mut form = Form {
            number: "6123".into(),
            author: "A & B".into(),
            comment: "<тест>".into(),
            items: vec![Item {
                path: "v.0.2/f & f.sql".into(),
                rollback: "v.0.2/back.sql".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(form.ids(&BTreeSet::new()), ["GROM-6123"]);
        form.items.push(Item {
            path: "v.0.1/old.sql".into(),
            ..Default::default()
        });
        assert_eq!(form.ids(&BTreeSet::new()), ["GROM-6123_1", "GROM-6123_2"]);
        let existing = BTreeSet::from(["GROM-6123_3".to_owned()]);
        let xml = form.generate("v.0.2/version.xml", &existing, "\t");
        let changes = parse_fragment(&xml).unwrap();
        assert_eq!(changes[0].id, "GROM-6123_4");
        assert_eq!(changes[1].id, "GROM-6123_5");
        assert_eq!(changes[0].author, "A & B");
        assert!(changes[0].files[1].rollback);
        assert_eq!(changes[0].files[0].path, "f & f.sql");
        assert_eq!(changes[1].files[0].path, "../v.0.1/old.sql");
    }

    #[test]
    fn rejects_invalid_manual_edits() {
        for xml in [
            "<changeSet>",
            "<changeSet id=\"a\" author=\"b\"/>",
            "<include file=\"bad.xml\"/>",
            "<changeSet id=\"1\" author=\"A\"><sql>DROP</sql></changeSet>",
        ] {
            assert!(parse_fragment(xml).is_err());
        }
        assert!(
            parse("<databaseChangeLog>\n<changeSet></bad>", false)
                .unwrap_err()
                .contains("Строка 2")
        );
    }

    #[test]
    fn preserves_original_bytes_and_line_endings() {
        let source = "\u{feff}<databaseChangeLog>\r\n  <!--old-->\r\n</databaseChangeLog><!-- </databaseChangeLog> -->";
        let result = append(source, "<!--new-->\n<!--more-->", "  ").unwrap();
        assert_eq!(
            result,
            source.replacen(
                "</databaseChangeLog>",
                "  <!--new-->\r\n  <!--more-->\r\n</databaseChangeLog>",
                1
            )
        );
    }
}
