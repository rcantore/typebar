//! Barra de menu navegable (`F10`), estilo Turbo Vision / Norton Commander /
//! WordGrinder: las secciones del catalogo de comandos como titulos de una barra
//! en la fila de arriba, y bajo el titulo activo un desplegable con sus comandos.
//!
//! Es la unica superficie de descubrimiento que no exige vocabulario previo (la
//! paleta pide saber como se llama el comando; los chord hints, el prefijo). Pero
//! NO es la interfaz primaria: cada entrada muestra al lado el atajo real del
//! preset activo, asi que el menu ensena a no usarlo. Como ese atajo sale del
//! keymap vivo (`shortcut_map`), queda como documentacion ejecutable de los
//! presets.
//!
//! El arbol NO se escribe aca: sale de `crate::commands` (el mismo catalogo de la
//! paleta). Como la paleta y el switcher, opera a nivel del loop (`run`): al
//! aceptar devuelve el `Action` elegido y `run` lo despacha por el mismo camino
//! que el keymap.
//!
//! Geometria: la barra ocupa SIEMPRE la fila 0 de la pantalla. Con `[ui] menubar
//! = "always"` esa fila esta reservada en el layout; en `on-demand` (default) el
//! menu abierto se monta encima de lo que haya (el margen superior del editor o
//! la barra de tabs), atenuando el fondo como los demas popups.

use std::ops::Range;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use crate::commands::{self, Section};
use crate::keybinding::{Action, Keymap};
use crate::switcher::{PICKER_PAD_X, PICKER_PAD_Y, dim_area, picker_block, scroll_window};
use crate::theme::Theme;
use typebar_core::i18n::{self, Key};
use typebar_core::text::display_width;

/// Margen izquierdo de la barra: 1 celda, para que el primer titulo arranque en
/// la misma columna que el primer boton de la toolbar y el pill del status.
const BAR_MARGIN: u16 = 1;
/// Separacion minima entre el nombre de un comando y su atajo en el desplegable.
const ITEM_GAP: usize = 3;
/// Ancho del marcador de seleccion (`> `) que precede a cada item.
const ITEM_MARKER: usize = 2;
/// Ancho util minimo del desplegable, para que una seccion de nombres cortos no
/// quede como una columna demasiado angosta.
const MIN_INNER_WIDTH: usize = 18;

/// Que debe hacer `run` tras pasarle una tecla (o un click) al menu.
pub enum MenuOutcome {
    /// Seguir abierto (navego entre secciones o items).
    Stay,
    /// Cerrar sin elegir (Esc, F10, o un click fuera del menu).
    Cancel,
    /// Ejecutar este `Action` y cerrar. `run` lo despacha por el mismo camino
    /// que un action resuelto por el keymap.
    Accept(Action),
}

/// Estado del menu abierto: el catalogo resuelto contra el keymap activo y la
/// posicion (seccion, item) del resaltado.
pub struct Menu {
    sections: Vec<Section>,
    /// Indice de la seccion desplegada.
    section: usize,
    /// Indice del item resaltado dentro de la seccion desplegada.
    item: usize,
}

/// Geometria del menu abierto para un `area` dado: la comparten el render y el
/// hit-testing del mouse, asi lo que se dibuja y lo que responde al click
/// coinciden.
struct Geometry {
    /// Columnas de cada titulo en la fila de la barra.
    titles: Vec<Range<u16>>,
    /// Rect del desplegable (borde incluido).
    dropdown: Rect,
    /// Ancho util de una fila de item (dentro de borde y padding).
    inner_width: usize,
    /// Items visibles: rango de indices de la seccion activa (con scroll si la
    /// terminal es mas baja que la seccion).
    visible: Range<usize>,
}

/// Titulo de seccion como se muestra en la barra: la key i18n viene en
/// minuscula ("file", "archivo"); en la barra va capitalizado.
fn bar_title(title: &str) -> String {
    let mut chars = title.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Columnas que ocupa cada titulo en la barra, dado el arranque `x` de la fila.
/// Cada titulo se dibuja como ` Titulo ` (un espacio a cada lado), uno pegado al
/// otro, tras el margen izquierdo.
fn title_ranges(titles: &[String], x: u16) -> Vec<Range<u16>> {
    let mut col = x + BAR_MARGIN;
    titles
        .iter()
        .map(|t| {
            let width = display_width(&bar_title(t)) as u16 + 2;
            let range = col..col + width;
            col += width;
            range
        })
        .collect()
}

/// Construye la linea de la barra. Con `active` (menu abierto) el titulo
/// desplegado va resaltado como el tab activo (fondo de boton + negrita) y el
/// resto en texto normal; sin `active` (barra fija, menu cerrado) toda la barra
/// va atenuada, para que sea chrome silencioso y no compita con el texto.
fn bar_line(titles: &[String], active: Option<usize>, theme: &Theme) -> Line<'static> {
    let active_style = Style::default()
        .bg(theme.toolbar_button_bg)
        .fg(theme.heading_2)
        .add_modifier(Modifier::BOLD);
    let idle_style = if active.is_some() {
        Style::default()
    } else {
        Style::default().add_modifier(Modifier::DIM)
    };
    let mut spans = vec![Span::raw(" ".repeat(BAR_MARGIN as usize))];
    for (i, title) in titles.iter().enumerate() {
        let style = if active == Some(i) {
            active_style
        } else {
            idle_style
        };
        spans.push(Span::styled(format!(" {} ", bar_title(title)), style));
    }
    Line::from(spans)
}

/// Dibuja la barra CERRADA en `area` (una fila): solo los titulos, atenuados.
/// La usa `draw` con `[ui] menubar = "always"`.
pub fn render_bar(frame: &mut Frame, area: Rect, theme: &Theme) {
    let titles = commands::section_titles();
    frame.render_widget(Paragraph::new(bar_line(&titles, None, theme)), area);
}

/// Hit-testing de la barra CERRADA: a que seccion corresponde un click en la
/// columna `col` de la fila de la barra (que arranca en `x`). `None` si cayo
/// fuera de los titulos.
pub fn bar_hit(x: u16, col: u16) -> Option<usize> {
    title_ranges(&commands::section_titles(), x)
        .iter()
        .position(|r| r.contains(&col))
}

impl Menu {
    /// Abre el menu resolviendo el catalogo contra `keymap` (nombres i18n +
    /// atajo actual de cada comando), con la primera seccion desplegada.
    pub fn new(keymap: &dyn Keymap) -> Self {
        Menu {
            sections: commands::sections(keymap),
            section: 0,
            item: 0,
        }
    }

    /// Despliega la seccion `index` con el resaltado en su primer item. No-op si
    /// esta fuera de rango.
    pub fn select_section(&mut self, index: usize) {
        if index < self.sections.len() {
            self.section = index;
            self.item = 0;
        }
    }

    /// Comandos de la seccion desplegada.
    fn items(&self) -> &[commands::Command] {
        &self.sections[self.section].commands
    }

    /// Cambia de seccion `delta` lugares, con wraparound (de la ultima vuelve a
    /// la primera), y arranca en su primer item.
    fn move_section(&mut self, delta: isize) {
        let n = self.sections.len() as isize;
        self.section = (self.section as isize + delta).rem_euclid(n) as usize;
        self.item = 0;
    }

    /// Mueve el resaltado `delta` items dentro de la seccion, con wraparound
    /// (como cualquier menu desplegable: bajar desde el ultimo vuelve al primero).
    fn move_item(&mut self, delta: isize) {
        let n = self.items().len() as isize;
        self.item = (self.item as isize + delta).rem_euclid(n) as usize;
    }

    /// Procesa una tecla y dice que hacer. Izquierda/derecha (o Tab/Shift-Tab,
    /// `h`/`l`) cambian de seccion; arriba/abajo (o Ctrl-P/Ctrl-N, `k`/`j`)
    /// mueven el resaltado; Enter ejecuta; Esc o F10 cierran.
    pub fn handle_key(&mut self, key: KeyEvent) -> MenuOutcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc | KeyCode::F(10) => return MenuOutcome::Cancel,
            KeyCode::Enter => return MenuOutcome::Accept(self.items()[self.item].action),
            KeyCode::Char('n') if ctrl => self.move_item(1),
            KeyCode::Char('p') if ctrl => self.move_item(-1),
            KeyCode::Right | KeyCode::Tab | KeyCode::Char('l') => self.move_section(1),
            KeyCode::Left | KeyCode::BackTab | KeyCode::Char('h') => self.move_section(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_item(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_item(-1),
            KeyCode::Home => self.item = 0,
            KeyCode::End => self.item = self.items().len() - 1,
            _ => {}
        }
        MenuOutcome::Stay
    }

    /// Procesa un click izquierdo en `(col, row)`: sobre un titulo despliega esa
    /// seccion; sobre un item lo ejecuta; fuera del menu lo cierra. El borde y
    /// el padding del desplegable no hacen nada (no cierran: seria facil errarle
    /// a un item por una celda y perder el menu).
    pub fn click(&mut self, area: Rect, col: u16, row: u16) -> MenuOutcome {
        let geo = self.geometry(area);
        if row == area.y {
            return match geo.titles.iter().position(|r| r.contains(&col)) {
                Some(i) => {
                    self.select_section(i);
                    MenuOutcome::Stay
                }
                None => MenuOutcome::Cancel,
            };
        }
        let d = geo.dropdown;
        if col < d.x || col >= d.right() || row < d.y || row >= d.bottom() {
            return MenuOutcome::Cancel;
        }
        // Primera fila de items: bajo el borde superior y el padding.
        let first_row = d.y + 1 + PICKER_PAD_Y;
        let inside_x = col > d.x && col + 1 < d.right();
        if inside_x && row >= first_row {
            let index = geo.visible.start + (row - first_row) as usize;
            if index < geo.visible.end {
                return MenuOutcome::Accept(self.items()[index].action);
            }
        }
        MenuOutcome::Stay
    }

    /// Calcula la geometria del menu abierto dentro de `area`. El desplegable
    /// cuelga del titulo activo (fila 1), se ajusta a su contenido y se corre a
    /// la izquierda si no entra; si la terminal es mas baja que la seccion,
    /// muestra una ventana con scroll alrededor del resaltado.
    fn geometry(&self, area: Rect) -> Geometry {
        let titles: Vec<String> = self.sections.iter().map(|s| s.title.clone()).collect();
        let title_cols = title_ranges(&titles, area.x);

        // Ancho util: el item mas ancho (marcador + nombre + respiro + atajo).
        let content = self
            .items()
            .iter()
            .map(|c| {
                let shortcut = display_width(&c.shortcut);
                let gap = if shortcut > 0 { ITEM_GAP } else { 0 };
                ITEM_MARKER + display_width(&c.name) + gap + shortcut
            })
            .max()
            .unwrap_or(0)
            .max(MIN_INNER_WIDTH);
        let chrome_x = 2 + 2 * PICKER_PAD_X;
        let width = (content as u16 + chrome_x).min(area.width);
        let inner_width = width.saturating_sub(chrome_x) as usize;

        // Cuelga del titulo activo; si se sale por la derecha, se corre.
        let anchor = title_cols[self.section].start;
        let x = anchor.min(area.right().saturating_sub(width)).max(area.x);

        // Alto: items + borde + padding, hasta donde de la pantalla bajo la barra.
        let chrome_y = 2 + 2 * PICKER_PAD_Y;
        let available = area.height.saturating_sub(1);
        let max_rows = available.saturating_sub(chrome_y).max(1) as usize;
        let visible = scroll_window(self.item, self.items().len(), max_rows);
        let height = (visible.len() as u16 + chrome_y).min(available);

        Geometry {
            titles: title_cols,
            dropdown: Rect {
                x,
                y: area.y + 1,
                width,
                height,
            },
            inner_width,
            visible,
        }
    }

    /// Filas del desplegable: `> nombre ........ atajo`, con el atajo atenuado y
    /// alineado a la derecha y la fila resaltada en reverse de borde a borde.
    /// Mismo lenguaje visual que las filas de la paleta.
    fn item_lines(&self, visible: Range<usize>, width: usize) -> Vec<Line<'static>> {
        let mut lines = Vec::with_capacity(visible.len());
        for index in visible {
            let cmd = &self.items()[index];
            let selected = index == self.item;
            let mut base = Style::default();
            let mut shortcut_style = Style::default().add_modifier(Modifier::DIM);
            if selected {
                base = base.add_modifier(Modifier::REVERSED);
                shortcut_style = shortcut_style.add_modifier(Modifier::REVERSED);
            }
            // Un prefijo marca el seleccionado (se nota aunque el terminal no
            // pinte el reverse).
            let marker = if selected { "> " } else { "  " };
            let used = ITEM_MARKER + display_width(&cmd.name) + display_width(&cmd.shortcut);
            let pad = width.saturating_sub(used);
            lines.push(Line::from(vec![
                Span::styled(format!("{marker}{}", cmd.name), base),
                Span::styled(" ".repeat(pad), base),
                Span::styled(cmd.shortcut.clone(), shortcut_style),
            ]));
        }
        lines
    }

    /// Renderiza el menu abierto: atenua el editor de fondo (como los demas
    /// popups), pinta la barra en la fila de arriba con el titulo activo
    /// resaltado y una ayuda de teclas a la derecha, y bajo el titulo el
    /// desplegable con borde redondeado.
    pub fn render(&self, frame: &mut Frame, theme: &Theme) {
        let area = frame.area();
        if area.height < 2 || area.width == 0 {
            return;
        }
        let geo = self.geometry(area);
        dim_area(frame.buffer_mut(), area);

        // Barra: titulos a la izquierda y, si entra, la ayuda de teclas tenue a
        // la derecha (con el mismo margen de 1 que el lado izquierdo).
        let bar = Rect { height: 1, ..area };
        let titles: Vec<String> = self.sections.iter().map(|s| s.title.clone()).collect();
        let mut line = bar_line(&titles, Some(self.section), theme);
        let hint = i18n::t(Key::MenuHints);
        let used = geo.titles.last().map_or(0, |r| r.end - area.x) as usize;
        let hint_width = display_width(hint) + BAR_MARGIN as usize;
        if used + 2 + hint_width <= area.width as usize {
            let pad = area.width as usize - used - hint_width;
            line.spans.push(Span::raw(" ".repeat(pad)));
            line.spans.push(Span::styled(
                hint.to_string(),
                Style::default().add_modifier(Modifier::DIM),
            ));
        }
        frame.render_widget(Clear, bar);
        frame.render_widget(Paragraph::new(line), bar);

        // Desplegable.
        let rows = self.item_lines(geo.visible.clone(), geo.inner_width);
        frame.render_widget(Clear, geo.dropdown);
        frame.render_widget(
            Paragraph::new(rows).block(picker_block(theme)),
            geo.dropdown,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::CATALOG;
    use crate::keybinding::StandardKeymap;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn menu() -> Menu {
        Menu::new(&StandardKeymap)
    }

    /// Pantalla de prueba: 80x24.
    fn screen() -> Rect {
        Rect::new(0, 0, 80, 24)
    }

    fn accepted(outcome: MenuOutcome) -> Action {
        match outcome {
            MenuOutcome::Accept(action) => action,
            _ => panic!("esperaba Accept"),
        }
    }

    #[test]
    fn el_arbol_sale_del_catalogo_compartido() {
        // Una sola fuente de verdad: mismas secciones y comandos que la paleta.
        let m = menu();
        assert_eq!(m.sections.len(), CATALOG.len());
        for (sec, (_, cmds)) in m.sections.iter().zip(CATALOG) {
            let actions: Vec<Action> = sec.commands.iter().map(|c| c.action).collect();
            let expected: Vec<Action> = cmds.iter().map(|(a, _)| *a).collect();
            assert_eq!(actions, expected);
        }
    }

    #[test]
    fn enter_ejecuta_el_item_resaltado() {
        let mut m = menu();
        assert_eq!(
            accepted(m.handle_key(key(KeyCode::Enter))),
            CATALOG[0].1[0].0
        );
        m.handle_key(key(KeyCode::Down));
        assert_eq!(
            accepted(m.handle_key(key(KeyCode::Enter))),
            CATALOG[0].1[1].0
        );
    }

    #[test]
    fn arriba_y_abajo_dan_la_vuelta() {
        let mut m = menu();
        let last = CATALOG[0].1.len() - 1;
        // Subir desde el primero cae en el ultimo.
        m.handle_key(key(KeyCode::Up));
        assert_eq!(m.item, last);
        // Y bajar desde el ultimo vuelve al primero.
        m.handle_key(key(KeyCode::Down));
        assert_eq!(m.item, 0);
    }

    #[test]
    fn cambiar_de_seccion_da_la_vuelta_y_resetea_el_item() {
        let mut m = menu();
        m.handle_key(key(KeyCode::Down));
        m.handle_key(key(KeyCode::Right));
        assert_eq!((m.section, m.item), (1, 0), "arranca en el primer item");
        // Izquierda desde la primera seccion salta a la ultima.
        m.handle_key(key(KeyCode::Left));
        m.handle_key(key(KeyCode::Left));
        assert_eq!(m.section, CATALOG.len() - 1);
        m.handle_key(key(KeyCode::Right));
        assert_eq!(m.section, 0);
    }

    #[test]
    fn esc_y_f10_cierran() {
        let mut m = menu();
        assert!(matches!(
            m.handle_key(key(KeyCode::Esc)),
            MenuOutcome::Cancel
        ));
        assert!(matches!(
            m.handle_key(key(KeyCode::F(10))),
            MenuOutcome::Cancel
        ));
    }

    #[test]
    fn los_titulos_van_capitalizados_y_pegados_tras_el_margen() {
        assert_eq!(bar_title("file"), "File");
        assert_eq!(bar_title("edicion"), "Edicion");
        let ranges = title_ranges(&["file".to_string(), "edit".to_string()], 0);
        // " File " son 6 columnas tras 1 de margen (1..7); " Edit " sigue pegado.
        assert_eq!(ranges, vec![1..7, 7..13]);
    }

    #[test]
    fn el_desplegable_cuelga_del_titulo_y_no_se_sale_de_la_pantalla() {
        let mut m = menu();
        let geo = m.geometry(screen());
        assert_eq!(geo.dropdown.y, 1, "justo bajo la barra");
        assert_eq!(geo.dropdown.x, geo.titles[0].start);
        // En una terminal angosta, la ultima seccion se corre a la izquierda
        // para entrar entera.
        let narrow = Rect::new(0, 0, 40, 24);
        m.select_section(CATALOG.len() - 1);
        let geo = m.geometry(narrow);
        assert!(geo.dropdown.right() <= narrow.right());
        assert!(geo.dropdown.bottom() <= narrow.bottom());
    }

    #[test]
    fn en_una_terminal_baja_el_desplegable_scrollea_hasta_el_resaltado() {
        let mut m = menu();
        // 8 filas: 1 de barra + 4 de borde/padding = quedan 3 para items.
        let short = Rect::new(0, 0, 80, 8);
        let geo = m.geometry(short);
        assert_eq!(geo.visible, 0..3);
        assert!(geo.dropdown.bottom() <= short.bottom());
        // Subir da la vuelta al ultimo item: la ventana lo sigue.
        m.handle_key(key(KeyCode::Up));
        let geo = m.geometry(short);
        assert!(geo.visible.contains(&m.item));
    }

    #[test]
    fn click_en_un_titulo_despliega_esa_seccion() {
        let mut m = menu();
        let col = m.geometry(screen()).titles[2].start;
        assert!(matches!(m.click(screen(), col, 0), MenuOutcome::Stay));
        assert_eq!((m.section, m.item), (2, 0));
        assert_eq!(bar_hit(0, col), Some(2), "mismo hit con la barra cerrada");
        assert_eq!(bar_hit(0, 0), None, "el margen no es ningun titulo");
    }

    #[test]
    fn click_en_un_item_lo_ejecuta_y_fuera_del_menu_cierra() {
        let mut m = menu();
        let d = m.geometry(screen()).dropdown;
        // Primera fila de items: bajo borde y padding. El segundo item, una mas.
        let first_row = d.y + 1 + PICKER_PAD_Y;
        let col = d.x + 3;
        assert_eq!(
            accepted(m.click(screen(), col, first_row + 1)),
            CATALOG[0].1[1].0
        );
        // El borde del desplegable no ejecuta ni cierra.
        assert!(matches!(m.click(screen(), d.x, d.y), MenuOutcome::Stay));
        // Fuera del menu: cierra.
        assert!(matches!(m.click(screen(), 70, 20), MenuOutcome::Cancel));
    }

    #[test]
    fn las_filas_alinean_el_atajo_a_la_derecha() {
        let m = menu();
        let width = 30;
        let lines = m.item_lines(0..m.items().len(), width);
        for (line, cmd) in lines.iter().zip(m.items()) {
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            assert_eq!(display_width(&text), width, "fila de ancho completo");
            assert!(text.ends_with(&cmd.shortcut));
        }
        // La primera fila es la resaltada: lleva el marcador.
        let first: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(first.starts_with("> Save"), "{first}");
        assert!(first.ends_with("^S"), "muestra el atajo real del preset");
    }
}
