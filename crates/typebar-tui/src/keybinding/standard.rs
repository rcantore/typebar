//! Preset `standard`: modeless. Siempre se inserta texto, las flechas mueven el
//! cursor. Es el comportamiento esperado por la mayoria de la gente (no hay
//! modos). Default del editor.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{
    Action, Hint, Keymap, Resolve, format_hints, has_ctrl, is_format_prefix, is_view_prefix,
    menu_key_command, resolve_format_second, resolve_view_second, view_hints,
    workspace_ctrl_command,
};
use typebar_core::document::Mode;

/// Devuelve la accion de extender seleccion si `key` es una flecha con SHIFT, o
/// `None` si no aplica. Las flechas SIN shift siguen el camino normal (que
/// colapsa). Compartido por standard y wordstar.
pub(super) fn shift_arrow_select(key: KeyEvent) -> Option<Action> {
    if !key.modifiers.contains(KeyModifiers::SHIFT) {
        return None;
    }
    match key.code {
        KeyCode::Left => Some(Action::SelectLeft),
        KeyCode::Right => Some(Action::SelectRight),
        KeyCode::Up => Some(Action::SelectUp),
        KeyCode::Down => Some(Action::SelectDown),
        _ => None,
    }
}

pub struct StandardKeymap;

impl StandardKeymap {
    /// Resolucion de una unica tecla. `Ctrl-P` solo queda pendiente (prefijo de
    /// formato, ver `resolve`).
    fn resolve_key(&self, key: KeyEvent) -> Resolve {
        // Shift+flecha extiende la seleccion (las flechas sin shift colapsan).
        if let Some(action) = shift_arrow_select(key) {
            return Resolve::Action(action);
        }
        // F10: barra de menu (uniforme en los tres presets).
        if let Some(action) = menu_key_command(key) {
            return Resolve::Action(action);
        }
        // Atajos con CONTROL primero (no deben tipearse como texto).
        if has_ctrl(key) {
            // Comandos de workspace uniformes en los tres presets (^G/^A/^N,
            // Ctrl-PageDown/Up): se resuelven en el helper compartido.
            if let Some(action) = workspace_ctrl_command(key) {
                return Resolve::Action(action);
            }
            return match key.code {
                // Ctrl-E: switcher de archivos ("go to filE"). Alternativa
                // zellij-safe al ^G del helper compartido (zellij se queda con ^G
                // para su lock/unlock, asi que ahi nunca llega a typebar).
                KeyCode::Char('e') => Resolve::Action(Action::OpenSwitcher),
                KeyCode::Char('s') => Resolve::Action(Action::Save),
                KeyCode::Char('q') => Resolve::Action(Action::Quit),
                // Ctrl-Z deshace, Ctrl-Y rehace (convencion moderna).
                KeyCode::Char('z') => Resolve::Action(Action::Undo),
                KeyCode::Char('y') => Resolve::Action(Action::Redo),
                // Ctrl-C copia (yank), Ctrl-V pega (paste): atajos modernos. El
                // raw mode captura Ctrl-C asi que no interrumpe el proceso.
                KeyCode::Char('c') => Resolve::Action(Action::Yank),
                KeyCode::Char('v') => Resolve::Action(Action::Paste),
                // Ctrl-F busca, Ctrl-R reemplaza (convencion moderna).
                KeyCode::Char('f') => Resolve::Action(Action::Search),
                KeyCode::Char('r') => Resolve::Action(Action::Replace),
                // Ctrl-B: negrita directa (memoria muscular). Ctrl-I no se
                // bindea: en la terminal es indistinguible de Tab; por eso la
                // italica va por el chord Ctrl-P I.
                KeyCode::Char('b') => Resolve::Action(Action::ToggleBold),
                // Ctrl-P: prefijo de formato, espera la segunda tecla.
                KeyCode::Char('p') => Resolve::Pending,
                // Ctrl-O: prefijo del submenu "view" (zen, etc.).
                KeyCode::Char('o') => Resolve::Pending,
                _ => Resolve::None,
            };
        }
        match key.code {
            KeyCode::Left => Resolve::Action(Action::CursorLeft),
            KeyCode::Right => Resolve::Action(Action::CursorRight),
            KeyCode::Up => Resolve::Action(Action::CursorUp),
            KeyCode::Down => Resolve::Action(Action::CursorDown),
            // Saltos comunes (esperados por usuarios de cualquier editor).
            KeyCode::Home => Resolve::Action(Action::LineStart),
            KeyCode::End => Resolve::Action(Action::LineEnd),
            KeyCode::PageUp => Resolve::Action(Action::PageUp),
            KeyCode::PageDown => Resolve::Action(Action::PageDown),
            KeyCode::Enter => Resolve::Action(Action::InsertNewline),
            KeyCode::Backspace => Resolve::Action(Action::Backspace),
            KeyCode::Char(c) => Resolve::Action(Action::InsertChar(c)),
            _ => Resolve::None,
        }
    }
}

impl Keymap for StandardKeymap {
    fn resolve(&self, _mode: Mode, keys: &[KeyEvent]) -> Resolve {
        match keys {
            [single] => self.resolve_key(*single),
            // Chord de formato: `Ctrl-P` + letra (b/i/c).
            [prefix, second] if is_format_prefix(*prefix) => resolve_format_second(*second),
            // Submenu "view": `Ctrl-O` + letra (z = zen).
            [prefix, second] if is_view_prefix(*prefix) => resolve_view_second(*second),
            _ => Resolve::None,
        }
    }

    fn is_modal(&self) -> bool {
        false
    }

    fn initial_mode(&self) -> Mode {
        Mode::Insert
    }

    fn name(&self) -> &'static str {
        "standard"
    }

    fn hints(&self, _mode: Mode) -> Vec<Hint> {
        use typebar_core::i18n::{Key, t};
        // Toolbar "lean": lo esencial mas "ir a archivo" (`^E`, tan de uso diario
        // que gana su lugar) y los dos submenus. El resto (nuevo, undo, copiar/
        // pegar, reemplazar, negrita) se descubre por la paleta (`^A`) y por sus
        // teclas. Tener `^E` aca ademas hace que la paleta muestre su atajo (lo
        // resuelve por reverse-lookup contra estos hints). La negrita vive bajo
        // Formato (`^P`). Nota de ancho: son 7 botones (~89 columnas); en terminales
        // mas angostas que eso el ultimo (Salir) se recorta.
        vec![
            // Primero el menu: es la superficie de descubrimiento que no exige
            // vocabulario previo, la puerta de entrada para quien recien llega.
            Hint::new(Action::OpenMenu, "F10", t(Key::HintMenu)),
            Hint::new(Action::Save, "^S", t(Key::HintSave)),
            Hint::new(Action::OpenPalette, "^A", t(Key::HintPalette)),
            Hint::new(Action::OpenSwitcher, "^E", t(Key::HintSwitcher)),
            Hint::new(Action::Search, "^F", t(Key::HintSearch)),
            // Prefijos de chord de formato y vista: avisan que `^P`/`^O` abren un
            // submenu. No son acciones: no se remapean.
            Hint::prefix("^P", t(Key::HintFormatPrefix)),
            Hint::prefix("^O", t(Key::HintViewPrefix)),
            Hint::new(Action::Quit, "^Q", t(Key::HintQuit)),
        ]
    }

    fn chord_hints(&self, _mode: Mode, pending: &[KeyEvent]) -> Vec<Hint> {
        // Chords de standard: el prefijo de formato `Ctrl-P` y el submenu `Ctrl-O`.
        match pending {
            [k] if is_format_prefix(*k) => format_hints(),
            [k] if is_view_prefix(*k) => view_hints(),
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::StandardKeymap;
    use crate::keybinding::test_support::{ctrl, key, resolve1, shift};
    use crate::keybinding::{Action, Keymap, Resolve};
    use ratatui::crossterm::event::KeyCode;
    use typebar_core::document::Mode;

    #[test]
    fn standard_shift_flechas_extienden_seleccion() {
        let km = StandardKeymap;
        assert_eq!(
            resolve1(&km, Mode::Insert, shift(KeyCode::Right)),
            Resolve::Action(Action::SelectRight)
        );
        assert_eq!(
            resolve1(&km, Mode::Insert, shift(KeyCode::Left)),
            Resolve::Action(Action::SelectLeft)
        );
        assert_eq!(
            resolve1(&km, Mode::Insert, shift(KeyCode::Up)),
            Resolve::Action(Action::SelectUp)
        );
        assert_eq!(
            resolve1(&km, Mode::Insert, shift(KeyCode::Down)),
            Resolve::Action(Action::SelectDown)
        );
    }

    #[test]
    fn standard_es_modeless_y_arranca_en_insert() {
        let km = StandardKeymap;
        assert!(!km.is_modal());
        assert_eq!(km.initial_mode(), Mode::Insert);
        assert_eq!(km.name(), "standard");
    }

    #[test]
    fn standard_inserta_chars() {
        let km = StandardKeymap;
        assert_eq!(
            resolve1(&km, Mode::Insert, key(KeyCode::Char('a'))),
            Resolve::Action(Action::InsertChar('a'))
        );
    }

    #[test]
    fn standard_flechas_mueven() {
        let km = StandardKeymap;
        assert_eq!(
            resolve1(&km, Mode::Insert, key(KeyCode::Right)),
            Resolve::Action(Action::CursorRight)
        );
        assert_eq!(
            resolve1(&km, Mode::Insert, key(KeyCode::Left)),
            Resolve::Action(Action::CursorLeft)
        );
        assert_eq!(
            resolve1(&km, Mode::Insert, key(KeyCode::Up)),
            Resolve::Action(Action::CursorUp)
        );
        assert_eq!(
            resolve1(&km, Mode::Insert, key(KeyCode::Down)),
            Resolve::Action(Action::CursorDown)
        );
    }

    #[test]
    fn standard_atajos_de_control() {
        let km = StandardKeymap;
        assert_eq!(
            resolve1(&km, Mode::Insert, ctrl(KeyCode::Char('s'))),
            Resolve::Action(Action::Save)
        );
        assert_eq!(
            resolve1(&km, Mode::Insert, ctrl(KeyCode::Char('q'))),
            Resolve::Action(Action::Quit)
        );
        // Ctrl-E abre el switcher (alternativa zellij-safe al ^G del helper).
        assert_eq!(
            resolve1(&km, Mode::Insert, ctrl(KeyCode::Char('e'))),
            Resolve::Action(Action::OpenSwitcher)
        );
    }

    #[test]
    fn standard_undo_redo() {
        let km = StandardKeymap;
        assert_eq!(
            resolve1(&km, Mode::Insert, ctrl(KeyCode::Char('z'))),
            Resolve::Action(Action::Undo)
        );
        assert_eq!(
            resolve1(&km, Mode::Insert, ctrl(KeyCode::Char('y'))),
            Resolve::Action(Action::Redo)
        );
    }

    #[test]
    fn standard_ctrl_c_y_ctrl_v_clipboard() {
        let km = StandardKeymap;
        assert_eq!(
            resolve1(&km, Mode::Insert, ctrl(KeyCode::Char('c'))),
            Resolve::Action(Action::Yank)
        );
        assert_eq!(
            resolve1(&km, Mode::Insert, ctrl(KeyCode::Char('v'))),
            Resolve::Action(Action::Paste)
        );
    }

    #[test]
    fn standard_no_bindea_esc() {
        let km = StandardKeymap;
        assert_eq!(
            resolve1(&km, Mode::Insert, key(KeyCode::Esc)),
            Resolve::None
        );
    }

    #[test]
    fn standard_secuencia_no_prefijo_es_none() {
        // Una secuencia de dos teclas que no arranca con el prefijo de formato
        // no se resuelve.
        let km = StandardKeymap;
        assert_eq!(
            km.resolve(
                Mode::Insert,
                &[key(KeyCode::Char('a')), key(KeyCode::Char('b'))]
            ),
            Resolve::None
        );
    }

    #[test]
    fn standard_ctrl_p_solo_da_pending() {
        let km = StandardKeymap;
        assert_eq!(
            resolve1(&km, Mode::Insert, ctrl(KeyCode::Char('p'))),
            Resolve::Pending
        );
    }

    #[test]
    fn standard_chord_formato_togglea() {
        let km = StandardKeymap;
        let p = ctrl(KeyCode::Char('p'));
        assert_eq!(
            km.resolve(Mode::Insert, &[p, key(KeyCode::Char('b'))]),
            Resolve::Action(Action::ToggleBold)
        );
        assert_eq!(
            km.resolve(Mode::Insert, &[p, key(KeyCode::Char('i'))]),
            Resolve::Action(Action::ToggleItalic)
        );
        assert_eq!(
            km.resolve(Mode::Insert, &[p, key(KeyCode::Char('c'))]),
            Resolve::Action(Action::ToggleCode)
        );
        // Case-insensitive.
        assert_eq!(
            km.resolve(Mode::Insert, &[p, key(KeyCode::Char('B'))]),
            Resolve::Action(Action::ToggleBold)
        );
        // Letra no bindeada cancela.
        assert_eq!(
            km.resolve(Mode::Insert, &[p, key(KeyCode::Char('z'))]),
            Resolve::None
        );
    }

    #[test]
    fn standard_home_end_pgup_pgdown() {
        let km = StandardKeymap;
        assert_eq!(
            resolve1(&km, Mode::Insert, key(KeyCode::Home)),
            Resolve::Action(Action::LineStart)
        );
        assert_eq!(
            resolve1(&km, Mode::Insert, key(KeyCode::End)),
            Resolve::Action(Action::LineEnd)
        );
        assert_eq!(
            resolve1(&km, Mode::Insert, key(KeyCode::PageUp)),
            Resolve::Action(Action::PageUp)
        );
        assert_eq!(
            resolve1(&km, Mode::Insert, key(KeyCode::PageDown)),
            Resolve::Action(Action::PageDown)
        );
    }

    #[test]
    fn standard_ctrl_o_submenu_view_zen() {
        // `^O` solo queda pendiente (prefijo del submenu view); `^O Z` togglea zen.
        let km = StandardKeymap;
        assert_eq!(
            resolve1(&km, Mode::Insert, ctrl(KeyCode::Char('o'))),
            Resolve::Pending
        );
        let o = ctrl(KeyCode::Char('o'));
        assert_eq!(
            km.resolve(Mode::Insert, &[o, key(KeyCode::Char('z'))]),
            Resolve::Action(Action::ToggleZen)
        );
        // Case-insensitive.
        assert_eq!(
            km.resolve(Mode::Insert, &[o, key(KeyCode::Char('Z'))]),
            Resolve::Action(Action::ToggleZen)
        );
        // `^O L` togglea el theme claro.
        assert_eq!(
            km.resolve(Mode::Insert, &[o, key(KeyCode::Char('l'))]),
            Resolve::Action(Action::ToggleLightTheme)
        );
        // `^O W` togglea el modo whitepaper.
        assert_eq!(
            km.resolve(Mode::Insert, &[o, key(KeyCode::Char('w'))]),
            Resolve::Action(Action::ToggleWhitepaper)
        );
        // Segunda tecla no bindeada cancela.
        assert_eq!(
            km.resolve(Mode::Insert, &[o, key(KeyCode::Char('q'))]),
            Resolve::None
        );
    }

    #[test]
    fn standard_ctrl_b_es_negrita() {
        let km = StandardKeymap;
        assert_eq!(
            resolve1(&km, Mode::Insert, ctrl(KeyCode::Char('b'))),
            Resolve::Action(Action::ToggleBold)
        );
    }
}
