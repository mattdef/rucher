use ratatui::style::Color;

#[derive(Debug, Clone)]
pub struct Theme {
    pub accent: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub muted: Color,
    pub border: Color,
    pub user: Color,
    pub assistant: Color,
    pub selected_bg: Color,
}

impl Theme {
    pub fn load_default() -> Self {
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
        let mut theme = Self {
            accent: Color::Cyan,
            success: Color::Green,
            warning: Color::Yellow,
            error: Color::Red,
            muted: Color::DarkGray,
            border: Color::DarkGray,
            user: Color::Cyan,
            assistant: Color::Green,
            selected_bg: Color::Indexed(236),
        };
        if no_color {
            theme.accent = Color::Reset;
            theme.success = Color::Reset;
            theme.warning = Color::Reset;
            theme.error = Color::Reset;
            theme.muted = Color::Reset;
            theme.border = Color::Reset;
            theme.user = Color::Reset;
            theme.assistant = Color::Reset;
            theme.selected_bg = Color::Reset;
            return theme;
        }
        if let Some(path) = crate::keymap::config_dir().map(|dir| dir.join("theme.toml"))
            && let Ok(source) = std::fs::read_to_string(path)
            && let Ok(value) = source.parse::<toml::Value>()
        {
            let table = value.as_table();
            if let Some(table) = table {
                if let Some(color) = table.get("accent").and_then(toml::Value::as_str) {
                    theme.accent = parse_color(color).unwrap_or(theme.accent);
                }
                if let Some(color) = table.get("success").and_then(toml::Value::as_str) {
                    theme.success = parse_color(color).unwrap_or(theme.success);
                }
                if let Some(color) = table.get("warning").and_then(toml::Value::as_str) {
                    theme.warning = parse_color(color).unwrap_or(theme.warning);
                }
                if let Some(color) = table.get("error").and_then(toml::Value::as_str) {
                    theme.error = parse_color(color).unwrap_or(theme.error);
                }
                if let Some(color) = table.get("muted").and_then(toml::Value::as_str) {
                    theme.muted = parse_color(color).unwrap_or(theme.muted);
                }
                if let Some(color) = table.get("border").and_then(toml::Value::as_str) {
                    theme.border = parse_color(color).unwrap_or(theme.border);
                }
            }
        }
        theme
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
