//! Modelo del documento editable: buffer de texto + estado del cursor.
//!
//! El buffer es un `ropey::Rope`. El cursor se guarda como (linea, `col`) donde
//! `col` es un indice de *char* dentro de la linea, con la invariante de que
//! siempre cae sobre un limite de grafema: el cursor se mueve y borra por
//! grafema completo (nunca adentro de un cluster ZWJ, emoji o marca
//! combinante). La columna *visual* (celdas de terminal) se calcula aparte con
//! `display_col`, porque char != columna cuando hay CJK/emoji (ver `text.rs`).
//!
//! La `impl Document` se reparte en submodulos: la geometria/guardado vive
//! aca, la edicion en `edit` y el movimiento en `motion`. Los submodulos son
//! descendientes de `document`, asi que pueden tocar los campos privados del
//! struct.

mod clipboard;
mod edit;
mod find;
mod history;
mod motion;
mod select;

use std::io;
use std::path::{Path, PathBuf};

use ropey::Rope;

use crate::text::LineGraphemes;

/// Modo de edicion estilo Vim minimo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    /// Modo Visual de Vim: se extiende la seleccion con los movimientos y se
    /// opera sobre ella (toggle de estilo, borrado). Solo lo usa el preset Vim;
    /// los presets modeless manejan la seleccion sin cambiar de modo.
    Visual,
}

/// Documento en memoria con cursor y estado de guardado.
pub struct Document {
    buffer: Rope,
    /// Linea del cursor (0-based).
    pub line: usize,
    /// Columna del cursor en chars dentro de la linea (0-based). Invariante:
    /// siempre sobre un limite de grafema.
    pub col: usize,
    /// Columna *visual* (en celdas) deseada para movimiento vertical, RELATIVA
    /// al arranque de la fila visual del cursor: al subir/bajar tratamos de
    /// volver a esta columna de pantalla aunque pasemos por filas mas cortas o
    /// con anchos distintos. Sin soft wrap (`wrap_width == 0`) toda linea es
    /// una sola fila que arranca en 0, asi que equivale a la columna visual
    /// dentro de la linea.
    preferred_display_col: usize,
    /// Ancho (en celdas) al que la vista envuelve las lineas largas, o `0` si
    /// no hay soft wrap. Lo fija la UI en cada frame (`set_wrap_width`) y solo
    /// afecta al MOVIMIENTO: el buffer no cambia, pero el cursor sube y baja
    /// por las filas visuales que se ven en pantalla en vez de saltar la linea
    /// logica entera (un parrafo largo son varias filas y una sola linea).
    wrap_width: usize,
    pub mode: Mode,
    pub path: PathBuf,
    pub dirty: bool,
    /// `true` si el documento corresponde a un archivo que existe en disco (se
    /// abrio de uno existente o ya se guardo al menos una vez). `false` para un
    /// buffer "untitled"/scratch o un path que todavia no se escribio. Junto con
    /// `dirty` define `unsaved()`: la marca `[+]` de la status bar y el switcher.
    persisted: bool,
    /// Momento del ultimo guardado EXITOSO en esta sesion (manual o autosave), o
    /// `None` si todavia no se guardo. Lo lee la status bar para mostrar "guardado
    /// hace N min" cuando el autosave esta activo. No entra en los snapshots de
    /// undo: es un dato del archivo en disco, no del texto.
    last_saved: Option<std::time::Instant>,
    /// Ancla de la seleccion: char-index ABSOLUTO donde empezo a seleccionarse.
    /// `None` = sin seleccion. El rango va del min al max entre ancla y cursor
    /// (ver `select`).
    selection_anchor: Option<usize>,
    /// Pila de estados para deshacer (el tope es el estado mas reciente). Cada
    /// mutacion empuja un snapshot del estado PREVIO aca antes de mutar (ver
    /// `history`).
    undo_stack: Vec<history::Snapshot>,
    /// Pila de estados para rehacer. Se llena al deshacer y se vacia ante
    /// cualquier edicion nueva.
    redo_stack: Vec<history::Snapshot>,
    /// Flag de coalescing del tipeo: si la ultima mutacion fue un `insert_char`,
    /// los `insert_char` siguientes no toman un snapshot nuevo (asi `undo` borra
    /// toda la corrida de tipeo de una). Un movimiento o cualquier otra mutacion
    /// lo apaga, cortando el grupo.
    last_was_insert: bool,
    /// Portapapeles INTERNO del editor, usado como FALLBACK cuando el clipboard
    /// del SO no esta disponible o una operacion falla (ej. headless/CI): texto
    /// copiado con `yank` que `paste` reinserta. `None` = vacio. No persiste
    /// entre sesiones.
    clipboard: Option<String>,
    /// Handle al clipboard del SO via `arboard`. Es lazy/opcional a proposito:
    /// `arboard::Clipboard::new()` puede fallar en entornos sin servidor de
    /// portapapeles (CI, ssh sin X11, etc.), y en ese caso queda en `None` y
    /// todo cae al buffer interno. No es `Clone`, por eso se maneja por
    /// operacion y nunca entra en los snapshots de undo.
    sys_clipboard: Option<arboard::Clipboard>,
}

impl Document {
    /// Abre el archivo en `path`. Si no existe, arranca con buffer vacio (se
    /// crea recien al guardar).
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        // `persisted` solo si el archivo EXISTIA en disco. Abrir un path inexistente
        // (`typebar nuevo.md`) arranca vacio y NO persistido: la marca `[+]` avisa
        // que todavia no esta en disco, hasta el primer guardado.
        let (buffer, persisted) = match std::fs::read_to_string(&path) {
            Ok(text) => (Rope::from_str(&text), true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (Rope::new(), false),
            Err(e) => return Err(e),
        };
        Ok(Self::with_buffer(path, buffer, persisted))
    }

    /// Crea un documento NUEVO y vacio con el `path` dado, SIN tocar el disco (a
    /// diferencia de `open`, que leeria el archivo si existe). Para el comando
    /// "new file": un buffer en blanco que recien se escribe al guardar.
    pub fn empty(path: impl AsRef<Path>) -> Self {
        // Un buffer nuevo no existe en disco todavia: NO persistido.
        Self::with_buffer(path.as_ref().to_path_buf(), Rope::new(), false)
    }

    /// Constructor comun de `open`/`empty`: arma el `Document` con un `buffer`
    /// dado y el resto del estado inicial (cursor arriba, sin dirty/seleccion/
    /// undo, clipboard del SO si se puede abrir). `persisted` indica si el path ya
    /// existe en disco (abierto de un archivo existente) o no (untitled/scratch).
    fn with_buffer(path: std::path::PathBuf, buffer: Rope, persisted: bool) -> Self {
        Self {
            buffer,
            line: 0,
            col: 0,
            preferred_display_col: 0,
            wrap_width: 0,
            mode: Mode::Normal,
            path,
            dirty: false,
            persisted,
            last_saved: None,
            selection_anchor: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_was_insert: false,
            clipboard: None,
            // Intentamos abrir el clipboard del SO al inicio. Si falla (headless,
            // sin X11, etc.) queda en `None` y se usa el buffer interno. Nunca
            // paniquea: `.ok()` se traga el error a proposito.
            sys_clipboard: arboard::Clipboard::new().ok(),
        }
    }

    /// Texto completo del documento, para pasarselo al render (reparseo full
    /// cada frame: aceptable para este milestone).
    pub fn text(&self) -> String {
        self.buffer.to_string()
    }

    /// Cantidad de palabras del documento completo (limites Unicode, ver
    /// `text::count_words`). Se recalcula al vuelo: barato para prosa, que es el
    /// caso de uso; si algun dia hay documentos enormes, cachear en cada edit.
    pub fn word_count(&self) -> usize {
        crate::text::count_words(&self.buffer.to_string())
    }

    // --- Helpers de geometria interna --------------------------------------

    /// Largo en chars de una linea SIN contar el `\n` final (si lo hay). Es el
    /// maximo `col` valido para moverse (en Normal el cursor no pasa del ultimo
    /// char; en Insert puede pararse justo despues, ver `max_col`).
    fn line_len_chars(&self, line: usize) -> usize {
        if line >= self.buffer.len_lines() {
            return 0;
        }
        let slice = self.buffer.line(line);
        let mut len = slice.len_chars();
        // Restar el salto de linea final si esta presente.
        if len > 0 {
            let last = slice.char(len - 1);
            if last == '\n' {
                len -= 1;
                // Soportar CRLF: restar tambien el '\r'.
                if len > 0 && slice.char(len - 1) == '\r' {
                    len -= 1;
                }
            }
        }
        len
    }

    /// Columna maxima donde puede pararse el cursor en la linea actual. En
    /// Insert puede pararse despues del ultimo char (para tipear al final).
    fn max_col(&self, line: usize) -> usize {
        self.line_len_chars(line)
    }

    /// Indice de char absoluto del cursor actual.
    fn cursor_char_idx(&self) -> usize {
        self.buffer.line_to_char(self.line) + self.col
    }

    /// Re-clampea `col` al largo de la linea actual (tras moverse o editar).
    fn clamp_col(&mut self) {
        let max = self.max_col(self.line);
        if self.col > max {
            self.col = max;
        }
    }

    /// Texto de una linea SIN el `\n` final, para analisis de grafemas.
    fn line_text(&self, line: usize) -> String {
        if line >= self.buffer.len_lines() {
            return String::new();
        }
        let start = self.buffer.line_to_char(line);
        let end = start + self.line_len_chars(line);
        self.buffer.slice(start..end).to_string()
    }

    /// Analisis de grafemas de una linea (limites + anchos).
    fn graphemes(&self, line: usize) -> LineGraphemes {
        LineGraphemes::analyze(&self.line_text(line))
    }

    /// Columna *visual* (en celdas) del cursor en la linea actual. Es lo que la
    /// UI usa para posicionar el cursor real de terminal.
    pub fn display_col(&self) -> usize {
        self.graphemes(self.line).display_col(self.col)
    }

    /// Fija la columna visual deseada a la actual (tras moverse en horizontal o
    /// editar; NO se llama al moverse en vertical, para preservarla). Con soft
    /// wrap la columna se guarda relativa al arranque de la fila visual, que es
    /// lo que el movimiento vertical trata de conservar (ver `wrap_width`).
    fn sync_preferred(&mut self) {
        let g = self.graphemes(self.line);
        let display_col = g.display_col(self.col);
        let rows = g.row_boundaries(self.wrap_width);
        self.preferred_display_col = display_col - rows[crate::text::row_at(&rows, display_col)];
    }

    /// Fija el ancho al que la vista envuelve las lineas largas (`0` = sin soft
    /// wrap). La UI lo actualiza en cada frame, antes de procesar teclas, para
    /// que el movimiento vertical use las mismas filas visuales que se dibujan.
    pub fn set_wrap_width(&mut self, width: usize) {
        self.wrap_width = width;
    }

    /// Reposiciona el cursor (line, col) a partir de un char-index absoluto,
    /// clampeando al documento.
    fn set_cursor_char_idx(&mut self, idx: usize) {
        let max = self.buffer.len_chars();
        let idx = idx.min(max);
        let line = self.buffer.char_to_line(idx);
        let line_start = self.buffer.line_to_char(line);
        self.line = line;
        self.col = idx - line_start;
    }

    // --- Guardado ----------------------------------------------------------

    /// Escribe el buffer al path y limpia `dirty`. Tras guardar, el documento ya
    /// existe en disco: queda `persisted`.
    pub fn save(&mut self) -> io::Result<()> {
        std::fs::write(&self.path, self.buffer.to_string())?;
        self.dirty = false;
        self.persisted = true;
        self.last_saved = Some(std::time::Instant::now());
        Ok(())
    }

    /// `true` si el documento corresponde a un archivo que ya existe en disco
    /// (abierto de uno existente o guardado al menos una vez). El autosave solo
    /// toca estos: nunca crea por su cuenta un archivo que el usuario no pidio
    /// (un untitled, o un path nuevo todavia sin guardar).
    pub fn persisted(&self) -> bool {
        self.persisted
    }

    /// Momento del ultimo guardado exitoso en esta sesion (`None` = todavia no
    /// se guardo). Ver el campo `last_saved`.
    pub fn last_saved(&self) -> Option<std::time::Instant> {
        self.last_saved
    }

    /// `true` si el buffer no esta "a salvo en disco": tiene cambios sin guardar
    /// (`dirty`) o todavia no existe como archivo (untitled / nunca guardado). Es
    /// el criterio de la marca `[+]`, igual en la status bar y en el switcher.
    pub fn unsaved(&self) -> bool {
        self.dirty || !self.persisted
    }
}

/// Helpers compartidos por los tests de los submodulos de `document` y, via la
/// feature `test-support`, por los tests de los crates que consumen el nucleo
/// (p.ej. la TUI, que construye `Document`s de prueba).
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use super::{Document, Mode};
    use ropey::Rope;
    use std::path::PathBuf;

    /// Construye un `Document` desde texto crudo seteando los campos privados
    /// directamente (atajo comun en los tests).
    pub fn doc_with(text: &str) -> Document {
        Document {
            buffer: Rope::from_str(text),
            line: 0,
            col: 0,
            preferred_display_col: 0,
            wrap_width: 0,
            mode: Mode::Normal,
            path: PathBuf::from("scratch.md"),
            dirty: false,
            // Por default los docs de test se tratan como "ya en disco" (limpios):
            // asi `unsaved()` es false salvo que el test edite (dirty) a proposito.
            persisted: true,
            last_saved: None,
            selection_anchor: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_was_insert: false,
            clipboard: None,
            // En tests no abrimos el clipboard del SO a proposito: en CI no
            // existe y ademas seria estado global compartido entre tests. Con
            // `None` forzamos el path de FALLBACK al buffer interno, que es
            // justo lo que queremos verificar de forma deterministica.
            sys_clipboard: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::doc_with;
    use super::{Document, Mode};

    #[test]
    fn line_len_ignora_newline() {
        let d = doc_with("hola\n");
        assert_eq!(d.line_len_chars(0), 4);
    }

    #[test]
    fn unsaved_marca_dirty_o_no_persistido() {
        // Un buffer nuevo (untitled) no existe en disco: unsaved, aunque este vacio
        // y sin editar.
        let nuevo = Document::empty("untitled.md");
        assert!(!nuevo.dirty, "un buffer nuevo arranca sin cambios");
        assert!(nuevo.unsaved(), "pero no esta en disco -> unsaved");

        // Un doc "ya en disco" y sin editar: NO unsaved.
        let mut limpio = doc_with("hola");
        assert!(
            !limpio.unsaved(),
            "abierto de disco y sin cambios -> guardado"
        );

        // Tras editarlo (dirty), vuelve a unsaved aunque exista en disco.
        limpio.mode = Mode::Insert;
        limpio.insert_char('!');
        assert!(limpio.dirty);
        assert!(limpio.unsaved(), "con cambios sin guardar -> unsaved");
    }

    #[test]
    fn save_registra_el_momento_y_deja_el_doc_persistido() {
        let dir = std::env::temp_dir().join(format!("typebar-doc-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut d = Document::empty(dir.join("nuevo.md"));
        assert!(!d.persisted());
        assert!(d.last_saved().is_none(), "sin guardar no hay momento");

        d.save().unwrap();
        assert!(d.persisted(), "tras guardar ya existe en disco");
        assert!(d.last_saved().is_some(), "guardar registra el momento");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- Grafemas anchos / multi-char --------------------------------------

    #[test]
    fn display_col_cuenta_celdas_no_chars() {
        // "a中b": el CJK ocupa 2 celdas. col es char-index; display_col es celdas.
        let mut d = doc_with("a中b");
        d.col = 0;
        assert_eq!(d.display_col(), 0);
        d.col = 1; // despues de 'a'
        assert_eq!(d.display_col(), 1);
        d.col = 2; // despues de '中' (2 celdas)
        assert_eq!(d.display_col(), 3);
    }
}
