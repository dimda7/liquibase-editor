//! Lightweight SQL syntax coloring for the read-only viewer.
use eframe::egui::{self, TextFormat, Ui, text::LayoutJob};

pub(super) fn show(ui: &mut Ui, text: &str, lines: &[usize]) {
    let height = ui.text_style_height(&egui::TextStyle::Monospace);
    egui::ScrollArea::both()
        .id_salt("sql")
        .show_rows(ui, height, lines.len(), |ui, range| {
            for index in range {
                let end = lines.get(index + 1).copied().unwrap_or(text.len());
                let line = text[lines[index]..end].trim_end_matches(['\r', '\n']);
                highlight(ui, line, index + 1);
            }
        });
}

fn highlight(ui: &mut Ui, line: &str, number: usize) {
    let mut job = LayoutJob::default();
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let normal = ui.visuals().text_color();
    let keyword = ui.visuals().hyperlink_color;
    let string = ui.visuals().warn_fg_color;
    let muted = ui.visuals().weak_text_color();
    let mut push = |s: &str, color| job.append(s, 0., TextFormat::simple(font.clone(), color));
    push(&format!("{number:>4}   "), muted);
    let mut rest = line;
    while let Some(first) = rest.chars().next() {
        if rest.starts_with("--") {
            push(rest, muted);
            break;
        }
        let (size, color) = if first == '\'' || first == '"' {
            (rest[1..].find(first).map_or(rest.len(), |n| n + 2), string)
        } else if first.is_alphanumeric() || first == '_' {
            let len = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            let color = match rest[..len].to_ascii_uppercase().as_str() {
                "CREATE" | "OR" | "REPLACE" | "FUNCTION" | "PROCEDURE" | "BEGIN" | "END"
                | "DECLARE" | "IF" | "THEN" | "ELSE" | "SELECT" | "FROM" | "WHERE" | "IN"
                | "ON" | "AS" | "JOIN" | "AND" | "NOT" | "NULL" | "INSERT" | "INTO" | "VALUES"
                | "UPDATE" | "SET" | "DELETE" | "TABLE" | "VIEW" | "INDEX" | "DROP" | "ALTER"
                | "ADD" | "RETURN" | "RETURNS" | "LANGUAGE" | "WITH" | "ORDER" | "BY" | "GROUP" => {
                    keyword
                }
                _ => normal,
            };
            (len, color)
        } else {
            (first.len_utf8(), normal)
        };
        push(&rest[..size], color);
        rest = &rest[size..];
    }

    ui.add(egui::Label::new(job).extend().selectable(true));
}
