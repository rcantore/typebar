//! Registro de comandos del editor: la lista curada de `Action` "de comando",
//! AGRUPADA en secciones (archivo, edicion, formato, vista, navegacion, modo).
//!
//! Es la UNICA fuente de verdad de las dos superficies de descubrimiento: la
//! paleta (`palette.rs`, fuzzy por nombre) y la barra de menu (`menu.rs`,
//! navegable con F10). Las secciones son los headers de la paleta y los titulos
//! de la barra; los items son los comandos; las keys de i18n dan los labels
//! traducidos y `shortcut_map` la columna de atajos. No se escribe un arbol de
//! menu aparte: se desactualizaria y terminaria mintiendo.
//!
//! Quedan EXCLUIDOS los de tipeo/cursor (InsertChar, Backspace, Cursor*/Select*,
//! ...), que no tienen sentido invocar por nombre, y los que abren estas mismas
//! superficies (`OpenPalette`, `OpenMenu`), para no recursar.

use crate::keybinding::{Action, Keymap, shortcut_map};
use typebar_core::i18n::{self, Key};

/// Catalogo de comandos, AGRUPADO en secciones. Cada seccion es `(key i18n del
/// titulo, comandos en orden)`. El orden define la vista agrupada de la paleta
/// (y el desempate de su ranking) y el orden de la barra de menu.
pub(crate) const CATALOG: &[(Key, &[(Action, Key)])] = &[
    (
        Key::SectionFile,
        &[
            (Action::Save, Key::HintSave),
            (Action::SaveAndQuit, Key::HintSaveQuit),
            (Action::Quit, Key::HintQuit),
            (Action::NewBuffer, Key::HintNew),
            (Action::OpenSwitcher, Key::HintSwitcher),
            (Action::CloseBuffer, Key::HintCloseBuffer),
            (Action::ExportHtml, Key::HintExportHtml),
            (Action::ExportPdf, Key::HintExportPdf),
        ],
    ),
    (
        Key::SectionEdit,
        &[
            (Action::Search, Key::HintSearch),
            (Action::Replace, Key::HintReplace),
            (Action::Undo, Key::HintUndo),
            (Action::Redo, Key::HintRedo),
            (Action::Yank, Key::HintYank),
            (Action::Paste, Key::HintPaste),
        ],
    ),
    (
        Key::SectionFormat,
        &[
            (Action::ToggleBold, Key::HintBold),
            (Action::ToggleItalic, Key::HintItalic),
            (Action::ToggleCode, Key::HintCode),
        ],
    ),
    (
        Key::SectionView,
        &[
            (Action::OpenThemePicker, Key::HintTheme),
            (Action::ToggleZen, Key::HintZen),
            (Action::ToggleWhitepaper, Key::HintWhitepaper),
            (Action::CycleKeymapPreset, Key::HintCycleKeymap),
        ],
    ),
    (
        Key::SectionNav,
        &[
            (Action::LineStart, Key::HintLineStart),
            (Action::LineEnd, Key::HintLineEnd),
            (Action::DocStart, Key::HintDocStart),
            (Action::DocEnd, Key::HintDocEnd),
            (Action::PageUp, Key::HintPageUp),
            (Action::PageDown, Key::HintPageDown),
            (Action::FollowLink, Key::HintFollowLink),
        ],
    ),
    (
        Key::SectionMode,
        &[
            (Action::EnterInsert, Key::HintInsert),
            (Action::EnterNormal, Key::HintNormal),
            (Action::EnterVisual, Key::HintVisual),
        ],
    ),
];

/// Un comando ya resuelto: el `Action` a ejecutar, su nombre visible (label
/// i18n) y el atajo actual segun el keymap (vacio si no tiene).
pub(crate) struct Command {
    pub action: Action,
    pub name: String,
    /// Atajo actual del comando (ej `^S`, `^K X`), o vacio si el preset no lo
    /// bindea.
    pub shortcut: String,
}

/// Una seccion del catalogo ya resuelta: su titulo (label i18n, tal cual sale
/// de la tabla: en minuscula) y sus comandos en orden.
pub(crate) struct Section {
    pub title: String,
    pub commands: Vec<Command>,
}

/// Resuelve el catalogo contra `keymap`: cada comando toma su nombre i18n y su
/// atajo actual. El atajo se descubre PROBANDO el keymap (`shortcut_map`), no
/// leyendo la toolbar: asi refleja el binding real y activo (preset + remapeos)
/// de TODO comando, incluidos los que no viven en la barra de atajos.
pub(crate) fn sections(keymap: &dyn Keymap) -> Vec<Section> {
    let shortcuts = shortcut_map(keymap);
    CATALOG
        .iter()
        .map(|(title, cmds)| Section {
            title: i18n::t(*title).to_string(),
            commands: cmds
                .iter()
                .map(|&(action, key)| Command {
                    action,
                    name: i18n::t(key).to_string(),
                    shortcut: shortcuts
                        .iter()
                        .find(|(a, _)| *a == action)
                        .map(|(_, keys)| keys.clone())
                        .unwrap_or_default(),
                })
                .collect(),
        })
        .collect()
}

/// Titulos de las secciones, en orden, SIN resolver el keymap (barato: no
/// prueba atajos). Para dibujar la barra de menu cerrada.
pub(crate) fn section_titles() -> Vec<String> {
    CATALOG
        .iter()
        .map(|(title, _)| i18n::t(*title).to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybinding::StandardKeymap;

    #[test]
    fn no_lista_las_superficies_de_descubrimiento() {
        // Ni la paleta ni el menu se listan a si mismos (evita recursar).
        let all: Vec<Action> = CATALOG
            .iter()
            .flat_map(|(_, cmds)| cmds.iter().map(|(a, _)| *a))
            .collect();
        assert!(!all.contains(&Action::OpenPalette));
        assert!(!all.contains(&Action::OpenMenu));
    }

    #[test]
    fn sections_espeja_el_catalogo_y_resuelve_atajos() {
        let secs = sections(&StandardKeymap);
        assert_eq!(secs.len(), CATALOG.len());
        for (sec, (_, cmds)) in secs.iter().zip(CATALOG) {
            assert_eq!(sec.commands.len(), cmds.len());
        }
        // Locale En por default en tests.
        assert_eq!(secs[0].title, "file");
        let save = &secs[0].commands[0];
        assert_eq!(save.action, Action::Save);
        assert_eq!(save.shortcut, "^S");
        assert_eq!(section_titles()[0], "file");
    }
}
