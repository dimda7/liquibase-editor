//! Syntax coloring for the generated changeSet preview.

use eframe::egui::{self, Color32, TextFormat, Ui, text::LayoutJob};

pub(super) fn show(ui: &mut Ui, text: &str, lines: &[usize]) {
    let height = ui.text_style_height(&egui::TextStyle::Monospace);
    egui::ScrollArea::both().id_salt("preview_xml").show_rows(
        ui,
        height,
        lines.len(),
        |ui, range| {
            for index in range {
                let end = lines.get(index + 1).copied().unwrap_or(text.len());
                let line = text[lines[index]..end].trim_end_matches(['\r', '\n']);
                highlight(ui, line, index + 1);
            }
        },
    );
}

fn highlight(ui: &mut Ui, line: &str, number: usize) {
    let visuals = ui.visuals();
    let tag = visuals.hyperlink_color;
    let text = visuals.text_color();
    let muted = visuals.weak_text_color();
    let attribute = if visuals.dark_mode {
        Color32::from_rgb(206, 178, 245)
    } else {
        Color32::from_rgb(111, 68, 147)
    };
    let value = visuals.warn_fg_color;
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let mut job = LayoutJob::default();
    let mut push = |s: &str, color| job.append(s, 0., TextFormat::simple(font.clone(), color));
    push(&format!("{number:>4}   "), muted);
    let mut rest = line;
    let mut inside_tag = false;
    while !rest.is_empty() {
        let (end, color) = if rest.starts_with('<') {
            inside_tag = true;
            let end = rest
                .find(|c: char| c.is_whitespace() || c == '>')
                .unwrap_or(rest.len());
            (end, tag)
        } else if inside_tag && rest.starts_with('>') {
            inside_tag = false;
            (1, tag)
        } else if inside_tag && rest.starts_with('"') {
            (
                rest[1..].find('"').map_or(rest.len(), |offset| offset + 2),
                value,
            )
        } else if inside_tag {
            let end = rest
                .char_indices()
                .skip(1)
                .find(|(_, c)| c.is_whitespace() || matches!(c, '"' | '>' | '<' | '='))
                .map_or(rest.len(), |(index, _)| index);
            (end, attribute)
        } else {
            (rest.find('<').unwrap_or(rest.len()), text)
        };
        push(&rest[..end], color);
        rest = &rest[end..];
    }
    ui.add(egui::Label::new(job).extend().selectable(true));
}
