//! Color palettes and shared surfaces for the editor.

use eframe::egui::{
    self, Color32, Context, CornerRadius, Frame, Margin, RichText, Shadow, Stroke, Theme,
    ThemePreference, Ui, Visuals, style::WidgetVisuals, vec2,
};

pub(super) const CHOICES: [(u8, &str); 3] = [(0, "Системная"), (1, "Бумага"), (2, "Графит")];

struct Palette {
    canvas: Color32,
    surface: Color32,
    input: Color32,
    border: Color32,
    text: Color32,
    muted: Color32,
    accent: Color32,
    selected: Color32,
    warning: Color32,
    error: Color32,
}

impl Palette {
    const DARK: Self = Self {
        canvas: Color32::from_rgb(20, 29, 34),
        surface: Color32::from_rgb(27, 39, 45),
        input: Color32::from_rgb(15, 23, 28),
        border: Color32::from_rgb(55, 74, 81),
        text: Color32::from_rgb(230, 241, 240),
        muted: Color32::from_rgb(158, 182, 184),
        accent: Color32::from_rgb(112, 219, 195),
        selected: Color32::from_rgb(39, 73, 72),
        warning: Color32::from_rgb(244, 193, 130),
        error: Color32::from_rgb(255, 157, 157),
    };

    const LIGHT: Self = Self {
        canvas: Color32::from_rgb(242, 239, 229),
        surface: Color32::from_rgb(255, 252, 244),
        input: Color32::from_rgb(249, 246, 236),
        border: Color32::from_rgb(192, 191, 177),
        text: Color32::from_rgb(32, 49, 47),
        muted: Color32::from_rgb(82, 98, 94),
        accent: Color32::from_rgb(0, 103, 91),
        selected: Color32::from_rgb(209, 233, 223),
        warning: Color32::from_rgb(129, 74, 18),
        error: Color32::from_rgb(166, 50, 57),
    };

    fn visuals(&self, theme: Theme) -> Visuals {
        let mut visuals = theme.default_visuals();
        visuals.panel_fill = self.canvas;
        visuals.window_fill = self.surface;
        visuals.extreme_bg_color = self.input;
        visuals.text_edit_bg_color = Some(self.input);
        visuals.faint_bg_color = self.surface;
        visuals.weak_text_color = Some(self.muted);
        visuals.hyperlink_color = self.accent;
        visuals.warn_fg_color = self.warning;
        visuals.error_fg_color = self.error;
        visuals.window_stroke = Stroke::new(1., self.border);
        visuals.window_corner_radius = CornerRadius::same(12);
        visuals.menu_corner_radius = CornerRadius::same(8);
        visuals.window_shadow = Shadow::NONE;
        visuals.selection.bg_fill = self.selected;
        visuals.selection.stroke = Stroke::new(1., self.accent);
        let widget = |fill, weak_fill, outline| WidgetVisuals {
            bg_fill: fill,
            weak_bg_fill: weak_fill,
            bg_stroke: Stroke::new(1., outline),
            corner_radius: CornerRadius::same(6),
            fg_stroke: Stroke::new(1.5, self.text),
            expansion: 0.,
        };
        visuals.widgets.noninteractive = widget(self.surface, self.surface, self.border);
        visuals.widgets.inactive = widget(self.canvas, self.surface, self.border);
        visuals.widgets.hovered = widget(self.selected, self.selected, self.accent);
        visuals.widgets.active = widget(self.selected, self.selected, self.accent);
        visuals.widgets.open = widget(self.surface, self.surface, self.accent);
        visuals
    }
}

pub(crate) fn install(ctx: &Context) {
    for (theme, palette) in [(Theme::Dark, Palette::DARK), (Theme::Light, Palette::LIGHT)] {
        ctx.style_mut_of(theme, |style| {
            style.visuals = palette.visuals(theme);
            style.spacing.item_spacing = vec2(7., 6.);
            style.spacing.button_padding = vec2(9., 3.);
            style.spacing.interact_size.y = 27.;
            style.spacing.text_edit_width = 180.;
        });
    }
}

pub(crate) fn select(ctx: &Context, preference: u8) {
    ctx.set_theme(match preference {
        1 => ThemePreference::Light,
        2 => ThemePreference::Dark,
        _ => ThemePreference::System,
    });
}

pub(crate) fn surface(ui: &Ui) -> Frame {
    Frame::new()
        .fill(ui.visuals().window_fill)
        .inner_margin(Margin::symmetric(14, 10))
}

pub(super) fn card(ui: &Ui) -> Frame {
    Frame::new()
        .fill(ui.visuals().extreme_bg_color)
        .stroke(ui.visuals().window_stroke)
        .corner_radius(9)
        .inner_margin(10)
}

pub(super) fn primary(ui: &mut Ui, enabled: bool, label: &str) -> egui::Response {
    let visuals = ui.visuals();
    let accent = visuals.hyperlink_color;
    let ink = if visuals.dark_mode {
        Palette::DARK.input
    } else {
        Color32::WHITE
    };
    let button = egui::Button::new(RichText::new(label).strong().color(ink))
        .fill(accent)
        .stroke(Stroke::new(1., accent))
        .min_size(vec2(116., 32.));
    let response = ui.add_enabled(enabled, button);
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.expand(2.),
            8,
            Stroke::new(1., accent),
            egui::StrokeKind::Outside,
        );
    }
    response
}
