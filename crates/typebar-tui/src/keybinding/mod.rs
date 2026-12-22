//! Sistema de keybindings con presets intercambiables.
//!
//! La idea es desacoplar la *tecla fisica* de la *accion semantica*: cada
//! preset implementa el trait `Keymap` y traduce una *secuencia* de `KeyEvent`
//! (segun el modo actual) a una `Action`. El loop de `main` aplica la `Action`
//! sobre el `Document` sin saber que preset esta activo.
//!
//! Para soportar **chords** (secuencias multi-tecla tipo `Ctrl-K S`) el trait
//! recibe el buffer de teclas pendientes y devuelve un `Resolve`: una accion
//! completa, `Pending` (la secuencia es prefijo de un chord, esperar mas
//! teclas) o `None` (no bindeada). El loop acumula teclas hasta resolver.
//!
//! Presets (uno por submodulo):
//! - `standard`: modeless (siempre se inserta), flechas para moverse. DEFAULT.
//! - `vim`: modal (Normal/Insert), replica el comportamiento Vim minimo.
//! - `wordstar`: modeless con chords, homenaje al editor clasico (diamante de
//!   navegacion `Ctrl-E/X/S/D` + chords `Ctrl-K`/`Ctrl-Q`).
//!
//! Encima de cualquier preset, el usuario puede definir overrides en
//! `config.toml` (ver `custom`): un `CustomKeymap` envuelve el preset base y
//! antepone los bindings del usuario, cayendo al preset cuando una secuencia no
//! esta overrideada.

mod custom;
mod standard;
mod vim;
mod wordstar;

pub use custom::{Binding, CustomKeymap, parse_binding};
pub use standard::StandardKeymap;
pub use vim::VimKeymap;
pub use wordstar::WordstarKeymap;

use ratatui::crossterm::event::{KeyEvent, KeyModifiers};

use typebar_core::document::Mode;

/// Operaciones semanticas que un keymap puede producir a partir de una tecla.
/// El loop principal las traduce a llamadas concretas sobre el `Document`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    CursorLeft,
    CursorRight,
    CursorUp,
    CursorDown,
    InsertChar(char),
    InsertNewline,
    Backspace,
    DeleteChar,
    EnterInsert,
    EnterNormal,
    /// La `a` de Vim: mover un grafema a la derecha y entrar a Insert.
    InsertAfter,
    /// La `o` de Vim: abrir una linea debajo y entrar a Insert.
    OpenLineBelow,
    /// Inicio de la linea actual (col 0).
    LineStart,
    /// Fin de la linea actual.
    LineEnd,
    /// Inicio del documento (linea 0, col 0).
    DocStart,
    /// Fin del documento (ultima linea con contenido).
    DocEnd,
    /// Avanzar el cursor una pagina (~ alto del viewport) hacia arriba.
    PageUp,
    /// Avanzar el cursor una pagina (~ alto del viewport) hacia abajo.
    PageDown,
    Save,
    /// Guardar y salir (el `Ctrl-K D`/`Ctrl-K X` de WordStar).
    SaveAndQuit,
    Quit,
    /// Togglear negrita (`**`) sobre la palabra bajo el cursor.
    ToggleBold,
    /// Togglear italica (`*`) sobre la palabra bajo el cursor.
    ToggleItalic,
    /// Togglear codigo inline (`` ` ``) sobre la palabra bajo el cursor.
    ToggleCode,
    /// Entrar al modo Visual de Vim (empieza una seleccion en el cursor).
    EnterVisual,
    /// Extender la seleccion un grafema a la izquierda/derecha o una linea
    /// arriba/abajo (Visual en Vim, Shift+flechas en presets modeless).
    SelectLeft,
    SelectRight,
    SelectUp,
    SelectDown,
    /// Borrar el rango seleccionado.
    DeleteSelection,
    /// Deshacer la ultima edicion.
    Undo,
    /// Rehacer la ultima edicion deshecha.
    Redo,
    /// Copiar la seleccion al portapapeles interno (yank).
    Yank,
    /// Pegar el portapapeles interno en el cursor (paste).
    Paste,
    /// Abrir el overlay de busqueda incremental.
    Search,
    /// Abrir el overlay de buscar y reemplazar.
    Replace,
    /// Togglear el modo zen/focus: oculta todo el chrome (borde, toolbar, status
    /// bar) para dejar solo el texto. Es estado de la vista del loop, no del
    /// documento; building block del modo whitepaper.
    ToggleZen,
    /// Abrir el switcher de archivos (fuzzy finder): lista los archivos del
    /// proyecto y los buffers abiertos para abrir/cambiar de uno. Opera a nivel
    /// workspace, no del documento; lo maneja `run`.
    OpenSwitcher,
    /// Abrir la paleta de comandos (estilo M-x): un overlay que fuzzy-filtra los
    /// comandos del editor por nombre y ejecuta el elegido. Como el switcher,
    /// opera a nivel del loop (`run`): al aceptar, despacha el `Action` elegido
    /// por el mismo camino que el keymap.
    OpenPalette,
    /// Abrir el theme picker (submenu view, `^O T` / `z t`): un overlay que lista
    /// los themes built-in con preview en vivo. Opera a nivel del loop (`run`): al
    /// aceptar, fija el theme elegido como base. Marca el theme actual.
    OpenThemePicker,
    /// Togglear el theme claro (Catppuccin Latte) en runtime, desde el submenu
    /// "view" (`^O L` / `z l`). Es estado de la vista del loop, no del documento;
    /// alterna entre el theme configurado (oscuro) y Latte (claro).
    ToggleLightTheme,
    /// Crear un buffer nuevo y vacio ("new file") y enfocarlo. Opera a nivel
    /// workspace, no del documento; lo maneja `run`.
    NewBuffer,
    /// Enfocar el buffer siguiente / anterior (cycle con wraparound). Nivel
    /// workspace; lo maneja `run`.
    NextBuffer,
    PrevBuffer,
    /// Cerrar el buffer activo. Si tiene cambios sin guardar, `run` abre un prompt
    /// de confirmacion antes de cerrar; si no, cierra directo. Cerrar el unico
    /// buffer lo reemplaza por uno vacio (nunca quedan cero tabs). Nivel workspace;
    /// lo maneja `run`.
    CloseBuffer,
    /// Togglear el modo whitepaper desde el submenu "view" (`^O W` / `z w`):
    /// orquesta zen + theme claro + columna de ancho fijo centrada, para la
    /// sensacion "hoja de papel"/typewriter. Estado de la vista del loop, no del
    /// documento; lo maneja `run`. Construido sobre zen + el theme Latte.
    ToggleWhitepaper,
    /// Exportar el buffer ACTUAL a HTML standalone sin salir del editor,
    /// mostrando el resultado en la status (flash). A diferencia del flag CLI
    /// `--export-html`, exporta el contenido en memoria (cambios sin guardar
    /// incluidos). Lo maneja `run` (escribe el archivo y setea el flash).
    ExportHtml,
    /// Exportar el buffer ACTUAL a PDF "via el navegador": genera un HTML
    /// print-ready (con `window.print()` al cargar) en el directorio temporal
    /// del sistema y lo abre en el navegador default; el usuario guarda como
    /// PDF desde el dialogo de impresion. Palette-only, como `ExportHtml`. Lo
    /// maneja `run` (escribe el archivo, lo abre y setea el flash).
    ExportPdf,
    /// Ciclar el preset de keybindings activo (standard -> vim -> wordstar ->
    /// standard...), desde el submenu "view" (`^O K` / `z k`). Reconstruye el
    /// keymap en runtime (con los overrides del usuario reaplicados), refleja
    /// el nuevo preset en la status bar/toolbar y lo persiste en el config. Es
    /// estado de la vista del loop, no del documento; lo maneja `run`.
    CycleKeymapPreset,
    /// Abrir la barra de menu navegable (`F10`, uniforme en los tres presets):
    /// las secciones del catalogo de comandos como menus desplegables, cada
    /// entrada con su atajo real al lado. Como la paleta, opera a nivel del loop
    /// (`run`): al aceptar, despacha el `Action` elegido por el mismo camino que
    /// el keymap. Con `[ui] menubar = "off"` no hace nada.
    OpenMenu,
    /// Seguir el link bajo el cursor (`Ctrl-L`, uniforme en los tres presets):
    /// un archivo de texto se abre como buffer, una URL `http`/`https`/`mailto`
    /// o un archivo no editable van al abridor del sistema, y un `[[wikilink]]`
    /// se resuelve contra los archivos del proyecto (o crea la nota). Nivel
    /// workspace; lo maneja `run`.
    FollowLink,
}

/// Resultado de resolver una secuencia de teclas contra un keymap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolve {
    /// La secuencia completa una accion.
    Action(Action),
    /// La secuencia es prefijo de un chord; esperar mas teclas.
    Pending,
    /// La secuencia no esta bindeada (cancela el buffer pendiente).
    None,
}

/// Un atajo a mostrar en la barra de atajos (toolbar estilo WordStar/Norton
/// Commander): la combinacion de teclas y que hace. `action` permite que el
/// overlay de keybindings remapeados reescriba `keys` con la tecla configurada
/// por el usuario en vez de la del preset; un hint *estructural* (prefijo de
/// chord como `^P`, sin una accion concreta) usa `None` y no se remapea.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    /// La accion que dispara (para reflejar remapeos del usuario). `None` en
    /// hints estructurales que no mapean a una accion unica (ej un prefijo de
    /// chord como `^P` para formato).
    pub action: Option<Action>,
    /// Etiqueta de la(s) tecla(s), ej `^S` o `^K X`.
    pub keys: String,
    /// Descripcion corta de la accion, ej `Guardar`.
    pub label: &'static str,
}

impl Hint {
    /// Hint comun: una accion concreta con su atajo.
    fn new(action: Action, keys: &str, label: &'static str) -> Self {
        Hint {
            action: Some(action),
            keys: keys.to_string(),
            label,
        }
    }

    /// Hint estructural: un prefijo de chord (ej `^P` -> Formato) que no
    /// dispara una accion concreta por si solo. No participa del remapeo.
    fn prefix(keys: &str, label: &'static str) -> Self {
        Hint {
            action: None,
            keys: keys.to_string(),
            label,
        }
    }
}

/// Contrato de un preset de teclado.
pub trait Keymap {
    /// Resuelve una secuencia de teclas en el modo actual: accion completa,
    /// `Pending` (prefijo de un chord) o `None` (no bindeada).
    fn resolve(&self, mode: Mode, keys: &[KeyEvent]) -> Resolve;
    /// Si el preset usa modos (Vim) o es modeless (standard).
    fn is_modal(&self) -> bool;
    /// Modo inicial al abrir el editor.
    fn initial_mode(&self) -> Mode;
    /// Nombre del preset para la status bar.
    fn name(&self) -> &'static str;
    /// Atajos a mostrar en la barra de atajos para el modo dado, en orden de
    /// aparicion. Cada preset expone los suyos mas utiles.
    fn hints(&self, mode: Mode) -> Vec<Hint>;
    /// Atajos de CONTINUACION de un chord en curso: dado el prefijo ya tipeado
    /// (`pending`), que acciones se alcanzan con la proxima tecla. La `keys` de
    /// cada hint es solo esa proxima tecla (el prefijo ya se muestra aparte).
    /// Default vacio: los presets sin chords no aportan continuaciones.
    fn chord_hints(&self, _mode: Mode, _pending: &[KeyEvent]) -> Vec<Hint> {
        Vec::new()
    }
}

use ratatui::crossterm::event::KeyCode;

/// Devuelve true si la tecla trae el modificador CONTROL. Compartido por los
/// submodulos de presets.
fn has_ctrl(key: KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL)
}

/// Comandos de workspace uniformes en los tres presets, todos bajo CONTROL:
/// `^G` abre el switcher de archivos ("Go to file"), `^A` la paleta de comandos
/// ("Actions"), `^N` crea un buffer nuevo, `^W` cierra el activo, `^L` sigue el
/// link bajo el cursor ("Link"), y
/// `Ctrl-PageDown`/`Ctrl-PageUp` ciclan al buffer siguiente/anterior (estilo tabs
/// de browser). Devuelve el `Action` correspondiente, o `None` si `key` no trae
/// CONTROL o no es uno de estos atajos. Cada preset lo consulta PRIMERO en su rama
/// ctrl para no repetir estas ramas identicas; las teclas idiosincraticas de cada
/// preset siguen aparte.
fn workspace_ctrl_command(key: KeyEvent) -> Option<Action> {
    if !has_ctrl(key) {
        return None;
    }
    match key.code {
        KeyCode::Char('g') => Some(Action::OpenSwitcher),
        KeyCode::Char('a') => Some(Action::OpenPalette),
        KeyCode::Char('n') => Some(Action::NewBuffer),
        KeyCode::Char('l') => Some(Action::FollowLink),
        KeyCode::Char('w') => Some(Action::CloseBuffer),
        KeyCode::PageDown => Some(Action::NextBuffer),
        KeyCode::PageUp => Some(Action::PrevBuffer),
        _ => None,
    }
}

/// Tecla de la barra de menu, uniforme en los tres presets y en todos los modos:
/// `F10` (herencia Turbo Pascal / Norton Commander, el mismo linaje que cita la
/// toolbar). Ningun preset usa teclas de funcion, asi que esta libre en los
/// tres; a diferencia de Alt, llega igual en cualquier terminal. Cada preset la
/// consulta PRIMERO en su resolucion de una tecla.
fn menu_key_command(key: KeyEvent) -> Option<Action> {
    (key.code == KeyCode::F(10)).then_some(Action::OpenMenu)
}

/// Etiqueta legible de UN `KeyEvent`, con la misma notacion que la toolbar
/// (`^S`, `⇧→`, `Home`): prefijo de modificadores + nombre de la tecla. Reusa
/// `key_code_label` (que ya pone las letras en mayuscula, convencion `^S`).
pub(crate) fn key_event_label(key: &KeyEvent) -> String {
    let mut s = String::new();
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        s.push('^');
    }
    if key.modifiers.contains(KeyModifiers::SHIFT) {
        s.push('⇧');
    }
    if key.modifiers.contains(KeyModifiers::ALT) {
        s.push_str("M-");
    }
    s.push_str(&custom::key_code_label(key.code));
    s
}

/// Etiqueta de una SECUENCIA de teclas (un chord), separando cada tecla por un
/// espacio: ej `^P B`, `^K F`.
pub(crate) fn key_seq_label(keys: &[KeyEvent]) -> String {
    keys.iter()
        .map(key_event_label)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Teclas candidatas que el prober prueba contra `resolve` para descubrir a que
/// accion mapea cada una. Cubre lo que los presets bindean: el ascii imprimible
/// PLANO primero, luego Ctrl+letra, y las teclas especiales (flechas, Home/End,
/// PgUp/Dn, Enter, Esc, Tab, Bksp, Del) planas y con Ctrl, y F1-F12. No pretende ser
/// exhaustivo de TODO KeyEvent posible, solo del espacio que los presets usan;
/// alcanza para poblar los atajos de la paleta.
///
/// El orden importa: las teclas PLANAS van antes que las Ctrl para que la segunda
/// tecla de un chord se etiquete sin un `^` espurio. Los chords de formato/vista
/// (`resolve_format_second`, `resolve_view_second`) matchean la letra ignorando el
/// modificador, asi que tanto `i` como `^I` disparan italica; probando la plana
/// primero, el chord queda como `^P I` (no `^P ^I`). Para la PRIMERA tecla no hay
/// ambiguedad: los comandos de un solo atajo que importan van con Ctrl (`^S`), y la
/// plana equivalente cae en tipeo (InsertChar), que no esta en el catalogo.
fn candidate_keys() -> Vec<KeyEvent> {
    let mut v = Vec::new();
    for c in 0x20u8..=0x7e {
        v.push(KeyEvent::new(KeyCode::Char(c as char), KeyModifiers::NONE));
    }
    for c in b'a'..=b'z' {
        v.push(KeyEvent::new(
            KeyCode::Char(c as char),
            KeyModifiers::CONTROL,
        ));
    }
    let specials = [
        KeyCode::Home,
        KeyCode::End,
        KeyCode::PageUp,
        KeyCode::PageDown,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::Enter,
        KeyCode::Esc,
        KeyCode::Tab,
        KeyCode::Backspace,
        KeyCode::Delete,
    ];
    for code in specials {
        v.push(KeyEvent::new(code, KeyModifiers::NONE));
        v.push(KeyEvent::new(code, KeyModifiers::CONTROL));
    }
    // Teclas de funcion (planas): la barra de menu vive en F10, y un override
    // del usuario puede bindear cualquier otra.
    for n in 1..=12 {
        v.push(KeyEvent::new(KeyCode::F(n), KeyModifiers::NONE));
    }
    v
}

/// Construye el mapa `Action -> etiqueta de atajo` PROBANDO el keymap: para cada
/// tecla candidata (y cada chord de dos teclas cuyo prefijo quede `Pending`)
/// pregunta `resolve` y anota que accion dispara. Asi el atajo sale del binding
/// REAL y activo (refleja el preset y los remapeos del usuario), no de lo que este
/// advertido en la toolbar; por eso la paleta puede mostrar el atajo de comandos
/// que no viven en la barra (ir a archivo, undo, copiar/pegar, formato...). La
/// PRIMERA ocurrencia gana, y como se prueban primero los Ctrl+letra, Guardar sale
/// como `^S` y no como una tecla equivalente menos canonica.
pub(crate) fn shortcut_map(keymap: &dyn Keymap) -> Vec<(Action, String)> {
    // Anota `(action, label)` solo si la accion no estaba ya (la primera gana).
    fn record(map: &mut Vec<(Action, String)>, action: Action, label: String) {
        if !map.iter().any(|(a, _)| *a == action) {
            map.push((action, label));
        }
    }
    let cands = candidate_keys();
    let mut map: Vec<(Action, String)> = Vec::new();
    for mode in [Mode::Normal, Mode::Insert, Mode::Visual] {
        for first in &cands {
            match keymap.resolve(mode, std::slice::from_ref(first)) {
                Resolve::Action(action) => record(&mut map, action, key_event_label(first)),
                Resolve::Pending => {
                    for second in &cands {
                        if let Resolve::Action(action) = keymap.resolve(mode, &[*first, *second]) {
                            record(&mut map, action, key_seq_label(&[*first, *second]));
                        }
                    }
                }
                Resolve::None => {}
            }
        }
    }
    map
}

/// Devuelve true si `key` es el prefijo de formato `Ctrl-P`. El chord `Ctrl-P`
/// seguido de una letra (`b`/`i`/`c`) togglea negrita/italica/codigo, uniforme
/// en los tres presets.
fn is_format_prefix(key: KeyEvent) -> bool {
    has_ctrl(key) && matches!(key.code, KeyCode::Char('p'))
}

/// Devuelve true si `key` es el prefijo del submenu "view" `Ctrl-O` (standard y
/// wordstar; homenaje al *Onscreen format* del WordStar real). En vim el submenu
/// cuelga de `z` y se detecta aparte. Ver `resolve_view_second`/`view_hints`.
fn is_view_prefix(key: KeyEvent) -> bool {
    has_ctrl(key) && matches!(key.code, KeyCode::Char('o'))
}

/// Resuelve la SEGUNDA tecla de un chord de formato `Ctrl-P` + letra
/// (case-insensitive): `b` -> negrita, `i` -> italica, `c` -> codigo. Cualquier
/// otra tecla cancela (`None`). Compartido por los tres presets.
fn resolve_format_second(second: KeyEvent) -> Resolve {
    let letter = match second.code {
        KeyCode::Char(c) => c.to_ascii_lowercase(),
        _ => return Resolve::None,
    };
    match letter {
        'b' => Resolve::Action(Action::ToggleBold),
        'i' => Resolve::Action(Action::ToggleItalic),
        'c' => Resolve::Action(Action::ToggleCode),
        _ => Resolve::None,
    }
}

/// Hints de continuacion del chord de formato `Ctrl-P` + letra, compartido por
/// los tres presets (igual que `resolve_format_second` comparte su resolucion).
fn format_hints() -> Vec<Hint> {
    use typebar_core::i18n::{Key, t};
    vec![
        Hint::new(Action::ToggleBold, "B", t(Key::HintBold)),
        Hint::new(Action::ToggleItalic, "I", t(Key::HintItalic)),
        Hint::new(Action::ToggleCode, "C", t(Key::HintCode)),
    ]
}

/// Submenu "view": prefijo de toggles de vista. El prefijo fisico difiere por
/// preset (homenaje a cada idioma: `Ctrl-O` —el *Onscreen format* de WordStar—
/// en standard/wordstar, `z` —el prefijo de comandos de vista de Vim— en vim),
/// pero la SEGUNDA tecla y los hints son compartidos para que la familia crezca
/// uniforme (`Z` -> zen, `L` -> theme light, `W` -> whitepaper).
///
/// Resuelve la segunda tecla del submenu (case-insensitive). Cualquier otra
/// cancela (`None`).
fn resolve_view_second(second: KeyEvent) -> Resolve {
    let letter = match second.code {
        KeyCode::Char(c) => c.to_ascii_lowercase(),
        _ => return Resolve::None,
    };
    match letter {
        'z' => Resolve::Action(Action::ToggleZen),
        'l' => Resolve::Action(Action::ToggleLightTheme),
        'w' => Resolve::Action(Action::ToggleWhitepaper),
        't' => Resolve::Action(Action::OpenThemePicker),
        'k' => Resolve::Action(Action::CycleKeymapPreset),
        _ => Resolve::None,
    }
}

/// Hints de continuacion del submenu "view", compartido por los tres presets
/// (igual que `format_hints`). La `keys` es solo la segunda tecla.
fn view_hints() -> Vec<Hint> {
    use typebar_core::i18n::{Key, t};
    vec![
        Hint::new(Action::ToggleZen, "Z", t(Key::HintZen)),
        Hint::new(Action::ToggleLightTheme, "L", t(Key::HintLight)),
        Hint::new(Action::ToggleWhitepaper, "W", t(Key::HintWhitepaper)),
        Hint::new(Action::OpenThemePicker, "T", t(Key::HintTheme)),
        Hint::new(Action::CycleKeymapPreset, "K", t(Key::HintCycleKeymap)),
    ]
}

/// Construye el preset segun su nombre. Si no matchea ninguno conocido, cae al
/// default `standard` (modeless).
pub fn keymap_from_name(name: &str) -> Box<dyn Keymap> {
    match name {
        "vim" => Box::new(VimKeymap),
        "wordstar" => Box::new(WordstarKeymap),
        _ => Box::new(StandardKeymap),
    }
}

/// Presets de keybindings conocidos, en el orden en que `CycleKeymapPreset` los
/// recorre. Nombres canonicos: coinciden con los que reconoce `keymap_from_name`
/// y con los que valida `config::is_known_preset`.
pub const PRESETS: &[&str] = &["standard", "vim", "wordstar"];

/// Devuelve el preset SIGUIENTE a `current` en `PRESETS`, con wrap-around (tras
/// el ultimo vuelve al primero). Si `current` no es un preset conocido (por
/// ejemplo porque el keymap activo es un `CustomKeymap`, cuyo `name()` delega al
/// preset base pero podria no calzar si se llama con otra cosa), arranca desde
/// el primero de la lista en vez de fallar.
pub fn next_preset(current: &str) -> &'static str {
    match PRESETS.iter().position(|p| *p == current) {
        Some(i) => PRESETS[(i + 1) % PRESETS.len()],
        None => PRESETS[0],
    }
}

/// Helpers compartidos por los tests de los submodulos de presets.
#[cfg(test)]
pub(crate) mod test_support {
    use super::{Keymap, Resolve};
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use typebar_core::document::Mode;

    /// KeyEvent simple sin modificadores.
    pub(crate) fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// KeyEvent con CONTROL.
    pub(crate) fn ctrl(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL)
    }

    /// KeyEvent con SHIFT (para las Shift+flechas de los presets modeless).
    pub(crate) fn shift(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::SHIFT)
    }

    /// Resuelve una secuencia de una sola tecla (atajo comun en los tests).
    pub(crate) fn resolve1(km: &dyn Keymap, mode: Mode, k: KeyEvent) -> Resolve {
        km.resolve(mode, &[k])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyCode;

    #[test]
    fn nombre_desconocido_cae_a_standard() {
        assert_eq!(keymap_from_name("loquesea").name(), "standard");
        assert_eq!(keymap_from_name("vim").name(), "vim");
        assert_eq!(keymap_from_name("standard").name(), "standard");
        assert_eq!(keymap_from_name("wordstar").name(), "wordstar");
    }

    #[test]
    fn next_preset_cicla_con_wraparound() {
        assert_eq!(next_preset("standard"), "vim");
        assert_eq!(next_preset("vim"), "wordstar");
        assert_eq!(next_preset("wordstar"), "standard");
    }

    #[test]
    fn next_preset_desconocido_arranca_del_primero() {
        // Un preset_id que no matchea ninguno conocido (config corrupto, o el
        // name() de un CustomKeymap) no debe fallar: arranca desde el primero.
        assert_eq!(next_preset("loquesea"), PRESETS[0]);
    }

    #[test]
    fn submenu_view_k_cicla_keymap_en_los_tres_presets() {
        // La segunda tecla del submenu "view" (`k`) es compartida por los tres
        // presets via `resolve_view_second`: alcanza con probarla una vez aca en
        // vez de repetirla en cada submodulo.
        assert_eq!(
            resolve_view_second(test_support::key(KeyCode::Char('k'))),
            Resolve::Action(Action::CycleKeymapPreset)
        );
        // Case-insensitive, como el resto del submenu.
        assert_eq!(
            resolve_view_second(test_support::key(KeyCode::Char('K'))),
            Resolve::Action(Action::CycleKeymapPreset)
        );
    }

    #[test]
    fn f10_abre_el_menu_en_los_tres_presets_y_en_todos_los_modos() {
        let f10 = test_support::key(KeyCode::F(10));
        for name in PRESETS {
            let km = keymap_from_name(name);
            for mode in [Mode::Normal, Mode::Insert, Mode::Visual] {
                assert_eq!(
                    km.resolve(mode, &[f10]),
                    Resolve::Action(Action::OpenMenu),
                    "preset {name}, modo {mode:?}"
                );
            }
            // Y el prober lo descubre con su etiqueta legible.
            let map = shortcut_map(km.as_ref());
            let label = map.iter().find(|(a, _)| *a == Action::OpenMenu);
            assert_eq!(label.map(|(_, l)| l.as_str()), Some("F10"), "preset {name}");
        }
    }

    #[test]
    fn ctrl_l_sigue_el_link_en_los_tres_presets() {
        // Uniforme via `workspace_ctrl_command`. En Vim Visual no aplica ningun
        // comando de workspace (ahi Ctrl solo guarda o da formato), igual que
        // `^N`/`^W`.
        let ctrl_l = test_support::ctrl(KeyCode::Char('l'));
        for name in PRESETS {
            let km = keymap_from_name(name);
            for mode in [Mode::Normal, Mode::Insert] {
                assert_eq!(
                    km.resolve(mode, &[ctrl_l]),
                    Resolve::Action(Action::FollowLink),
                    "preset {name}, modo {mode:?}"
                );
            }
            // Y la paleta/menu lo muestran con su atajo.
            let map = shortcut_map(km.as_ref());
            let label = map.iter().find(|(a, _)| *a == Action::FollowLink);
            assert_eq!(label.map(|(_, l)| l.as_str()), Some("^L"), "preset {name}");
        }
    }

    #[test]
    fn view_hints_incluye_ciclar_keymap() {
        let hints = view_hints();
        let hint = hints
            .iter()
            .find(|h| h.action == Some(Action::CycleKeymapPreset))
            .expect("deberia haber un hint de CycleKeymapPreset");
        assert_eq!(hint.keys, "K");
    }
}
