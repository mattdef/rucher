use ratatui::style::{Color, Modifier, Style};

/// Palette de la TUI (défaut inspiré de Tokyo Night, surchargée par `theme.toml`).
#[derive(Debug, Clone)]
pub struct Theme {
    pub no_color: bool,
    pub accent: Color,
    pub purple: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub muted: Color,
    pub border: Color,
    pub user: Color,
    pub assistant: Color,
    pub text: Color,
    pub surface: Color,
    pub selected_bg: Color,
    pub inline_code_bg: Color,
}

impl Theme {
    pub fn load_default() -> Self {
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
        let mut theme = Self {
            no_color,
            accent: Color::Rgb(0x7a, 0xa2, 0xf7),
            purple: Color::Rgb(0xbb, 0x9a, 0xf7),
            success: Color::Rgb(0x9e, 0xce, 0x6a),
            warning: Color::Rgb(0xe0, 0xaf, 0x68),
            error: Color::Rgb(0xf7, 0x76, 0x8e),
            muted: Color::Rgb(0x56, 0x5f, 0x89),
            border: Color::Rgb(0x3b, 0x42, 0x61),
            user: Color::Rgb(0x7d, 0xcf, 0xff),
            assistant: Color::Rgb(0xbb, 0x9a, 0xf7),
            text: Color::Rgb(0xc0, 0xca, 0xf5),
            surface: Color::Rgb(0x1a, 0x1b, 0x26),
            selected_bg: Color::Rgb(0x28, 0x34, 0x57),
            inline_code_bg: Color::Rgb(0x24, 0x28, 0x3b),
        };
        if no_color {
            theme.accent = Color::Reset;
            theme.purple = Color::Reset;
            theme.success = Color::Reset;
            theme.warning = Color::Reset;
            theme.error = Color::Reset;
            theme.muted = Color::Reset;
            theme.border = Color::Reset;
            theme.user = Color::Reset;
            theme.assistant = Color::Reset;
            theme.text = Color::Reset;
            theme.surface = Color::Reset;
            theme.selected_bg = Color::Reset;
            theme.inline_code_bg = Color::Reset;
            return theme;
        }
        if let Some(path) = crate::keymap::config_dir().map(|dir| dir.join("theme.toml"))
            && let Ok(source) = std::fs::read_to_string(path)
            && let Ok(value) = source.parse::<toml::Value>()
            && let Some(table) = value.as_table()
        {
            let overrides: [(&str, &mut Color); 13] = [
                ("accent", &mut theme.accent),
                ("purple", &mut theme.purple),
                ("success", &mut theme.success),
                ("warning", &mut theme.warning),
                ("error", &mut theme.error),
                ("muted", &mut theme.muted),
                ("border", &mut theme.border),
                ("user", &mut theme.user),
                ("assistant", &mut theme.assistant),
                ("text", &mut theme.text),
                ("surface", &mut theme.surface),
                ("selected_bg", &mut theme.selected_bg),
                ("inline_code_bg", &mut theme.inline_code_bg),
            ];
            for (key, target) in overrides {
                if let Some(color) = table.get(key).and_then(toml::Value::as_str) {
                    *target = parse_color(color).unwrap_or(*target);
                }
            }
        }
        theme
    }

    pub fn muted_style(&self) -> Style {
        let style = Style::default().fg(self.muted);
        if self.no_color {
            style.add_modifier(Modifier::DIM)
        } else {
            style
        }
    }

    pub fn border_style(&self, focused: bool) -> Style {
        let color = if focused { self.accent } else { self.border };
        let style = Style::default().fg(color);
        if self.no_color && focused {
            style.add_modifier(Modifier::BOLD)
        } else {
            style
        }
    }

    pub fn selected_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::REVERSED)
        } else {
            Style::default().bg(self.selected_bg)
        }
    }

    /// Style de surbrillance d'une sélection de texte (transcript / composer).
    pub fn selection_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::REVERSED)
        } else {
            Style::default().bg(self.accent).fg(self.surface)
        }
    }

    pub fn badge_style(&self, bg: Color) -> Style {
        if self.no_color {
            Style::default()
                .fg(self.text)
                .add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
            Style::default()
                .fg(Color::Rgb(0x16, 0x17, 0x22))
                .bg(bg)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub fn surface_style(&self) -> Style {
        if self.no_color {
            Style::default()
        } else {
            Style::default().bg(self.surface).fg(self.text)
        }
    }
}

pub fn parse_color(value: &str) -> Option<Color> {
    let value = value.trim();
    if let Some(hex) = value.strip_prefix('#') {
        if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some(Color::Rgb(r, g, b));
        }
        return None;
    }
    match value.to_lowercase().as_str() {
        "black" => Some(Color::Black),
        "red" => Some(Color::Red),
        "green" => Some(Color::Green),
        "yellow" => Some(Color::Yellow),
        "blue" => Some(Color::Blue),
        "magenta" => Some(Color::Magenta),
        "cyan" => Some(Color::Cyan),
        "gray" | "grey" => Some(Color::Gray),
        "darkgray" | "darkgrey" => Some(Color::DarkGray),
        "white" => Some(Color::White),
        "reset" => Some(Color::Reset),
        _ => None,
    }
}
