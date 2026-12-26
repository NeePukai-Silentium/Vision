use crate::{Accent, Palette, Theme};

use super::config::{number, parse_color};

/// Values of core/ui/theme.slint before any file is applied.
#[derive(Clone)]
pub struct Styles {
    pub light: Palette,
    pub dark: Palette,
    pub light_accent: Accent,
    pub dark_accent: Accent,
    danger: slint::Color,
    unit: f32,
    scrollbar_width: f32,
    scrollbar_gap: f32,
    radius: f32,
    control_height: f32,
    icon_size: f32,
    minimize_button: f32,
    maximize_button: f32,
    close_button: f32,
    window_icon: f32,
    font_size: f32,
    anim: i64,
    easing: slint::SharedString,
    gear_turn: f32,
    gear_ms: i64,
    gear_easing: slint::SharedString,
    icons: slint::SharedString,
    transition_version: i32,
    wave: i32,
    switch_ms: i64,
    /// How many times slower it goes, to look at it closely: only in development builds.
    switch_slow: i64,
    switch_easing: slint::SharedString,
    /// Folder name in `fonts\`, e.g. "Nunito".
    pub font: String,
}

impl Styles {
    pub fn defaults(theme: &Theme<'_>) -> Self {
        Self {
            light: theme.get_light_palette(),
            dark: theme.get_dark_palette(),
            light_accent: theme.get_light_accent(),
            dark_accent: theme.get_dark_accent(),
            danger: theme.get_danger(),
            unit: theme.get_unit(),
            scrollbar_width: theme.get_scrollbar_width(),
            scrollbar_gap: theme.get_scrollbar_gap(),
            radius: theme.get_radius(),
            control_height: theme.get_control_height(),
            icon_size: theme.get_icon_size(),
            minimize_button: theme.get_minimize_button_size(),
            maximize_button: theme.get_maximize_button_size(),
            close_button: theme.get_close_button_size(),
            window_icon: theme.get_window_icon_size(),
            font_size: theme.get_font_size(),
            anim: theme.get_anim_ms(),
            easing: theme.get_easing_name(),
            gear_turn: theme.get_gear_turn(),
            gear_ms: theme.get_gear_ms(),
            gear_easing: theme.get_gear_easing(),
            icons: theme.get_icon_set(),
            transition_version: theme.get_transition_version(),
            wave: theme.get_wave_kind(),
            switch_ms: theme.get_switch_ms(),
            switch_slow: 1,
            switch_easing: theme.get_switch_easing(),
            font: String::new(),
        }
    }

    /// The defaults with the file's values on top.
    pub fn with(&self, values: &[(String, String)]) -> Self {
        let mut s = self.clone();
        for (key, value) in values {
            let (key, value) = (key.as_str(), value.as_str());
            if let Some((group, field)) = key.split_once('.')
                && let Some(color) = parse_color(value)
            {
                match group {
                    "light" => set_color(&mut s.light, field, color),
                    "dark" => set_color(&mut s.dark, field, color),
                    _ => {}
                }
                continue;
            }
            match key {
                "accent_light" => s.light_accent.color = parse_color(value).unwrap_or(s.light_accent.color),
                "accent_light_text" => s.light_accent.text = parse_color(value).unwrap_or(s.light_accent.text),
                "accent_dark" => s.dark_accent.color = parse_color(value).unwrap_or(s.dark_accent.color),
                "accent_dark_text" => s.dark_accent.text = parse_color(value).unwrap_or(s.dark_accent.text),
                "danger" => s.danger = parse_color(value).unwrap_or(s.danger),
                "unit" => s.unit = number(value, 1.0, 16.0).unwrap_or(s.unit),
                "scrollbar_width" => s.scrollbar_width = number(value, 2.0, 48.0).filter(|n| n.is_finite()).unwrap_or(s.scrollbar_width),
                "scrollbar_gap" => s.scrollbar_gap = number(value, 0.0, 48.0).filter(|n| n.is_finite()).unwrap_or(s.scrollbar_gap),
                "radius" => s.radius = number(value, 0.0, 40.0).unwrap_or(s.radius),
                "control_height" => s.control_height = number(value, 16.0, 64.0).unwrap_or(s.control_height),
                "icon_size" => s.icon_size = number(value, 8.0, 48.0).unwrap_or(s.icon_size),
                "minimize_button_size" => s.minimize_button = number(value, 0.0, 96.0).unwrap_or(s.minimize_button),
                "maximize_button_size" => s.maximize_button = number(value, 0.0, 96.0).unwrap_or(s.maximize_button),
                "close_button_size" => s.close_button = number(value, 0.0, 96.0).unwrap_or(s.close_button),
                "window_icon_size" => s.window_icon = number(value, 0.0, 64.0).unwrap_or(s.window_icon),
                "font_size" => s.font_size = number(value, 8.0, 32.0).unwrap_or(s.font_size),
                "anim_ms" => s.anim = number(value, 0.0, 3000.0).map_or(s.anim, |n| n as i64),
                "easing" => s.easing = value.into(),
                "gear_turn" => s.gear_turn = number(value, -1440.0, 1440.0).unwrap_or(s.gear_turn),
                "gear_ms" => s.gear_ms = number(value, 0.0, 5000.0).map_or(s.gear_ms, |n| n as i64),
                "gear_easing" => s.gear_easing = value.into(),
                "icons" => s.icons = value.into(),
                "font" => s.font = value.to_string(),
                "transition_version" => {
                    s.transition_version = match value {
                        "vector" | "water" => 1,
                        "trigonometric" => 2,
                        "diagonal" => 3,
                        "quarter-circle" => 4,
                        "stairs" => 5,
                        "tide" => 6,
                        "sail" => 7,
                        "scallops" => 8,
                        _ => 0,
                    }
                }
                "wave" => {
                    s.wave = match value {
                        "tsunami" => 1,
                        "ink" => 2,
                        _ => 0,
                    }
                }
                "switch_ms" => s.switch_ms = number(value, 0.0, 10000.0).map_or(s.switch_ms, |n| n as i64),
                "switch_slow" if cfg!(feature = "dev") => s.switch_slow = number(value, 1.0, 20.0).map_or(1, |n| n as i64),
                "switch_easing" => s.switch_easing = value.into(),
                _ => {}
            }
        }
        s
    }

    /// Everything except the font: that one needs the family name, see `fonts`.
    pub fn apply(&self, theme: &Theme<'_>) {
        theme.set_light_palette(self.light.clone());
        theme.set_dark_palette(self.dark.clone());
        theme.set_light_accent(self.light_accent.clone());
        theme.set_dark_accent(self.dark_accent.clone());
        theme.set_danger(self.danger);
        theme.set_unit(self.unit);
        theme.set_scrollbar_width(self.scrollbar_width);
        theme.set_scrollbar_gap(self.scrollbar_gap);
        theme.set_radius(self.radius);
        theme.set_control_height(self.control_height);
        theme.set_icon_size(self.icon_size);
        theme.set_minimize_button_size(self.minimize_button);
        theme.set_maximize_button_size(self.maximize_button);
        theme.set_close_button_size(self.close_button);
        theme.set_window_icon_size(self.window_icon);
        theme.set_font_size(self.font_size);
        theme.set_anim_ms(self.anim);
        theme.set_easing_name(self.easing.clone());
        theme.set_gear_turn(self.gear_turn);
        theme.set_gear_ms(self.gear_ms);
        theme.set_gear_easing(self.gear_easing.clone());
        theme.set_icon_set(self.icons.clone());
        theme.set_transition_version(self.transition_version);
        theme.set_wave_kind(self.wave);
        theme.set_switch_ms(self.switch_ms * self.switch_slow);
        theme.set_switch_easing(self.switch_easing.clone());
    }
}

fn set_color(palette: &mut Palette, field: &str, color: slint::Color) {
    let slot = match field {
        "bg" => &mut palette.bg,
        "bg2" => &mut palette.bg2,
        "surface" => &mut palette.surface,
        "surface_hover" => &mut palette.surface_hover,
        "surface_active" => &mut palette.surface_active,
        "border" => &mut palette.border,
        "text" => &mut palette.text,
        "text_muted" => &mut palette.text_muted,
        "scrim" => &mut palette.scrim,
        _ => return,
    };
    *slot = color;
}
