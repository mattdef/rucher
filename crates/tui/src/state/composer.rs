use rucher_protocol::{MessageAttachment, ThreadId};

#[derive(Debug, Clone, Default)]
pub struct TranscriptState {
    pub(crate) follow: bool,
    pub(crate) scroll: u16,
    pub(crate) max_scroll: u16,
    pub(crate) search: Option<String>,
    /// Brouillon de la recherche du transcript (overlay TranscriptSearch).
    pub(crate) search_input: String,
    pub(crate) search_index: usize,
}

/// Cache des fichiers proposés pour les mentions `@` du composer : les chemins
/// relatifs du workspace du thread chargé (ou liste vide après un échec, le
/// thread restant marqué comme chargé pour ne pas boucler les retries).
#[derive(Debug, Clone, Default)]
pub struct MentionFilesState {
    pub(crate) thread_id: Option<ThreadId>,
    pub(crate) files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ComposerState {
    pub(crate) text: String,
    /// Position du curseur en offset d'octets (toujours sur une frontière UTF-8).
    pub(crate) cursor: usize,
    pub(crate) focused: bool,
    pub(crate) history_index: Option<usize>,
    pub(crate) stash: Vec<String>,
    pub(crate) chips: Vec<MessageAttachment>,
    pub(crate) scroll: u16,
    /// Index sélectionné dans le menu de suggestions de commandes slash.
    pub(crate) slash_selected: usize,
    /// Index sélectionné dans le menu de mentions `@fichier`.
    pub(crate) mention_selected: usize,
    /// Début (offset d'octets) du token `@` masqué par `Échap` : le menu de
    /// mentions reste fermé tant que ce même token est sous le curseur.
    pub(crate) mention_dismissed_at: Option<usize>,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            focused: true,
            history_index: None,
            stash: Vec::new(),
            chips: Vec::new(),
            scroll: 0,
            slash_selected: 0,
            mention_selected: 0,
            mention_dismissed_at: None,
        }
    }
}

impl ComposerState {
    pub fn clamp_cursor(&mut self) {
        self.cursor = self.cursor.min(self.text.len());
        while self.cursor > 0 && !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
    }

    /// Oublie le masquage d'un token `@` par `Échap` quand l'édition courante
    /// l'a fait disparaître (plus de `@` à cette position) : retaper un `@` au
    /// même endroit rouvre alors le menu des mentions.
    fn prune_mention_dismissal(&mut self) {
        if let Some(start) = self.mention_dismissed_at
            && self.text.as_bytes().get(start) != Some(&b'@')
        {
            self.mention_dismissed_at = None;
        }
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.cursor = self.text.len();
        self.history_index = None;
        self.scroll = 0;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.mention_dismissed_at = None;
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.history_index = None;
        self.scroll = 0;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.mention_dismissed_at = None;
    }

    pub fn insert_char(&mut self, ch: char) {
        self.clamp_cursor();
        self.text.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
        self.history_index = None;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.prune_mention_dismissal();
    }

    pub fn insert_newline(&mut self) {
        self.insert_char('\n');
    }

    /// Insère `text` au curseur (collage) et avance le curseur après le texte inséré.
    pub fn insert_text(&mut self, text: &str) {
        self.clamp_cursor();
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.history_index = None;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.prune_mention_dismissal();
    }

    pub fn backspace(&mut self) {
        self.clamp_cursor();
        if self.cursor == 0 {
            return;
        }
        let prev = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
            .unwrap_or(0);
        self.text.drain(prev..self.cursor);
        self.cursor = prev;
        self.history_index = None;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.prune_mention_dismissal();
    }

    pub fn delete_forward(&mut self) {
        self.clamp_cursor();
        if self.cursor >= self.text.len() {
            return;
        }
        let len = self.text[self.cursor..]
            .chars()
            .next()
            .map(char::len_utf8)
            .unwrap_or(0);
        self.text.drain(self.cursor..self.cursor + len);
        self.history_index = None;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.prune_mention_dismissal();
    }

    pub fn move_left(&mut self) {
        self.clamp_cursor();
        if self.cursor > 0
            && let Some((index, _)) = self.text[..self.cursor].char_indices().next_back()
        {
            self.cursor = index;
        }
    }

    pub fn move_right(&mut self) {
        self.clamp_cursor();
        if self.cursor < self.text.len() {
            let len = self.text[self.cursor..]
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(0);
            self.cursor += len;
        }
    }

    pub fn move_word_left(&mut self) {
        self.clamp_cursor();
        let mut pos = self.cursor;
        while pos > 0 {
            let (index, ch) = self.text[..pos]
                .char_indices()
                .next_back()
                .unwrap_or((0, ' '));
            if ch.is_whitespace() {
                pos = index;
            } else {
                break;
            }
        }
        while pos > 0 {
            let (index, ch) = self.text[..pos]
                .char_indices()
                .next_back()
                .unwrap_or((0, ' '));
            if !ch.is_whitespace() {
                pos = index;
            } else {
                break;
            }
        }
        self.cursor = pos;
    }

    pub fn move_word_right(&mut self) {
        self.clamp_cursor();
        let mut advanced = 0;
        for (offset, ch) in self.text[self.cursor..].char_indices() {
            advanced = offset + ch.len_utf8();
            if ch.is_whitespace() {
                break;
            }
        }
        self.cursor += advanced;
        while self.cursor < self.text.len() {
            let ch = self.text[self.cursor..].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            self.cursor += ch.len_utf8();
        }
    }

    fn line_bounds(&self) -> (usize, usize) {
        let pos = self.cursor.min(self.text.len());
        let start = self.text[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let end = self.text[pos..]
            .find('\n')
            .map(|i| pos + i)
            .unwrap_or(self.text.len());
        (start, end)
    }

    pub fn move_home(&mut self) {
        let (start, _) = self.line_bounds();
        self.cursor = start;
    }

    pub fn move_end(&mut self) {
        let (_, end) = self.line_bounds();
        self.cursor = end;
    }

    /// Déplace le curseur d'une ligne vers le haut. Retourne `false` si déjà sur la première ligne.
    pub fn move_up(&mut self) -> bool {
        self.clamp_cursor();
        let (start, _) = self.line_bounds();
        if start == 0 {
            return false;
        }
        let col_chars = self.text[start..self.cursor].chars().count();
        let prev_end = start - 1; // index du '\n' précédent
        let prev_start = self.text[..prev_end]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        self.cursor = byte_offset_at_char(&self.text, prev_start, prev_end, col_chars);
        true
    }

    /// Déplace le curseur d'une ligne vers le bas. Retourne `false` si déjà sur la dernière ligne.
    pub fn move_down(&mut self) -> bool {
        self.clamp_cursor();
        let (start, end) = self.line_bounds();
        if end >= self.text.len() {
            return false;
        }
        let col_chars = self.text[start..self.cursor].chars().count();
        let next_start = end + 1;
        let next_end = self.text[next_start..]
            .find('\n')
            .map(|i| next_start + i)
            .unwrap_or(self.text.len());
        self.cursor = byte_offset_at_char(&self.text, next_start, next_end, col_chars);
        true
    }

    pub fn delete_word_back(&mut self) {
        self.clamp_cursor();
        let end = self.cursor;
        let mut pos = end;
        while pos > 0 {
            let (index, ch) = self.text[..pos]
                .char_indices()
                .next_back()
                .unwrap_or((0, ' '));
            if ch.is_whitespace() {
                pos = index;
            } else {
                break;
            }
        }
        while pos > 0 {
            let (index, ch) = self.text[..pos]
                .char_indices()
                .next_back()
                .unwrap_or((0, ' '));
            if !ch.is_whitespace() {
                pos = index;
            } else {
                break;
            }
        }
        self.text.drain(pos..end);
        self.cursor = pos;
        self.history_index = None;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.prune_mention_dismissal();
    }

    pub fn delete_to_line_start(&mut self) {
        self.clamp_cursor();
        let (start, _) = self.line_bounds();
        self.text.drain(start..self.cursor);
        self.cursor = start;
        self.history_index = None;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.prune_mention_dismissal();
    }
}

fn byte_offset_at_char(text: &str, start: usize, end: usize, col_chars: usize) -> usize {
    text[start..end]
        .char_indices()
        .nth(col_chars)
        .map(|(offset, _)| start + offset)
        .unwrap_or(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_text_inserts_at_cursor_and_advances() {
        let mut composer = ComposerState::default();
        composer.set_text("bonjour monde");
        // Curseur après « bonjour ».
        composer.cursor = 7;
        composer.history_index = Some(2);
        composer.slash_selected = 3;
        composer.mention_selected = 2;
        composer.insert_text(" beau");
        assert_eq!(composer.text, "bonjour beau monde");
        assert_eq!(composer.cursor, 12);
        assert_eq!(composer.history_index, None);
        assert_eq!(composer.slash_selected, 0);
        assert_eq!(composer.mention_selected, 0);

        composer.insert_text(" !");
        assert_eq!(composer.text, "bonjour beau ! monde");
        assert_eq!(composer.cursor, 14);
    }
}
