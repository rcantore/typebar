//! Links del documento: detectar el link bajo el cursor y resolver a donde
//! apunta. Todo puro (texto y listas de paths adentro, valores afuera), sin
//! tocar el disco ni abrir nada: la UI decide que hacer con el destino. Vive en
//! el nucleo para que la TUI y la GUI sigan los links igual.
//!
//! Tres familias de link:
//! - Markdown: `[texto](destino "titulo")`, imagenes `![alt](destino)`,
//!   autolinks `<https://...>` / `<a@b.co>` y links por referencia
//!   (`[texto][ref]`, `[ref][]`, `[ref]` con su `[ref]: destino`). Salen del AST
//!   de tree-sitter-md, igual que el resto de las consultas de `markdown`.
//! - Wikilinks: `[[nota]]`, `[[nota|alias]]`, `[[nota#seccion]]`. No son
//!   CommonMark (tree-sitter los ve como corchetes sueltos), asi que se detectan
//!   escaneando la linea; nunca dentro de codigo (bloque o inline).
//!
//! Nodos relevantes de la gramatica inline (verificados empiricamente):
//! `inline_link` e `image` tienen un hijo `link_destination` (y `link_title`
//! opcional, que se ignora); `uri_autolink`/`email_autolink` incluyen los `<>`;
//! `full_reference_link` trae un `link_label` (`[ref]`), y
//! `collapsed_reference_link`/`shortcut_link` usan su `link_text` como etiqueta;
//! la definicion es un `link_reference_definition` con `link_label` y
//! `link_destination`.

use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use tree_sitter_md::{MarkdownParser, MarkdownTree};

/// A donde apunta un link, ya clasificado.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LinkTarget {
    /// Una URL con esquema (`https://...`, `mailto:...`, `file:...`): el texto
    /// tal cual esta en el documento. Si el esquema se abre o no lo decide la UI
    /// (ver `url_scheme`).
    Url(String),
    /// Una ruta de archivo, YA limpia: sin `#fragmento`, sin `<>` y con los
    /// `%XX` decodificados. Relativa al directorio del documento, salvo que sea
    /// absoluta. Vacia si el link era solo un fragmento (`#seccion`).
    Path(String),
    /// El nombre de nota de un wikilink (`[[nota|alias]]` -> `nota`), sin alias
    /// ni seccion. Se resuelve contra los archivos del proyecto con
    /// `resolve_wikilink`.
    Wiki(String),
}

/// El link bajo `byte_offset`, si hay alguno. "Bajo" es `start <= offset < end`
/// del link entero (texto, destino o corchetes: cualquier parte cuenta); si no
/// hay ninguno asi, se acepta tambien el cursor parado justo DESPUES del link
/// (`offset == end`), que es donde queda al terminar de tipearlo en un preset
/// modeless. Ante links anidados gana el mas interno.
pub fn link_at(text: &str, byte_offset: usize) -> Option<LinkTarget> {
    let mut parser = MarkdownParser::default();
    let tree = parser.parse(text.as_bytes(), None)?;

    // Una pasada de corrido por el arbol (block + inline) junta: si el offset
    // cae en codigo, los links markdown que lo contienen y las definiciones de
    // referencia del documento.
    let mut in_code = false;
    let mut hits: Vec<(Range<usize>, RawLink)> = Vec::new();
    let mut definitions: Vec<(String, String)> = Vec::new();
    let mut cursor = tree.walk();
    'walk: loop {
        let node = cursor.node();
        let range = node.byte_range();
        let touches = range.start <= byte_offset && byte_offset <= range.end;
        match node.kind() {
            "code_span" | "fenced_code_block" | "indented_code_block"
                if range.start <= byte_offset && byte_offset < range.end =>
            {
                in_code = true;
            }
            "link_reference_definition" => {
                let label = child_text(&node, "link_label", text).map(reference_label);
                let dest = child_text(&node, "link_destination", text);
                if let (Some(label), Some(dest)) = (label, dest) {
                    // Parado sobre la definicion misma tambien se sigue.
                    if touches {
                        hits.push((range.clone(), RawLink::Destination(dest.to_string())));
                    }
                    definitions.push((label, dest.to_string()));
                }
            }
            "inline_link" | "image" if touches => {
                if let Some(dest) = child_text(&node, "link_destination", text) {
                    hits.push((range.clone(), RawLink::Destination(dest.to_string())));
                }
            }
            "uri_autolink" | "email_autolink" if touches => {
                let inner = text[range.clone()]
                    .trim_start_matches('<')
                    .trim_end_matches('>');
                let url = if node.kind() == "email_autolink" {
                    format!("mailto:{inner}")
                } else {
                    inner.to_string()
                };
                hits.push((range.clone(), RawLink::Destination(url)));
            }
            "full_reference_link" if touches => {
                if let Some(label) = child_text(&node, "link_label", text) {
                    hits.push((range.clone(), RawLink::Reference(reference_label(label))));
                }
            }
            "collapsed_reference_link" | "shortcut_link" if touches => {
                if let Some(label) = child_text(&node, "link_text", text) {
                    hits.push((range.clone(), RawLink::Reference(reference_label(label))));
                }
            }
            _ => {}
        }

        if cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }

    // Wikilinks: van primero (un `[[nota]]` contiene un `[nota]` que tree-sitter
    // ve como shortcut link), pero nunca dentro de codigo.
    if !in_code && let Some(name) = wikilink_at(text, byte_offset) {
        return Some(LinkTarget::Wiki(name));
    }

    // Links markdown: primero los que contienen estrictamente al offset, despues
    // los que terminan justo en el; dentro de cada grupo, el mas interno (mayor
    // start). Una referencia sin definicion no es un link: se saltea.
    let resolve = |raw: &RawLink| match raw {
        RawLink::Destination(dest) => Some(classify(dest)),
        RawLink::Reference(label) => definitions
            .iter()
            .find(|(l, _)| l == label)
            .map(|(_, dest)| classify(dest)),
    };
    for strict in [true, false] {
        let mut group: Vec<&(Range<usize>, RawLink)> = hits
            .iter()
            .filter(|(r, _)| (byte_offset < r.end) == strict)
            .collect();
        group.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
        if let Some(target) = group.iter().find_map(|(_, raw)| resolve(raw)) {
            return Some(target);
        }
    }
    None
}

/// Un link del documento con su ubicacion, para que la UI lo pinte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkSpan {
    /// Rango (en bytes) de la parte VISIBLE del link, la que tiene sentido
    /// colorear: el texto de `[texto](destino)` o `[texto][ref]`, el autolink
    /// entero, o lo que va entre los corchetes de un `[[wikilink]]`.
    pub text: Range<usize>,
    /// A donde apunta.
    pub target: LinkTarget,
}

/// Todos los links del documento, sobre un arbol YA parseado (la UI ya lo tiene
/// para el render: no se parsea de nuevo). Mismas familias que `link_at`, salvo
/// las imagenes (no se leen como links) y las definiciones de referencia. Una
/// referencia sin definicion no es un link. Los wikilinks dentro de codigo
/// (bloque o inline) no cuentan. Devuelve los spans ordenados por posicion.
pub fn links_in_tree(tree: &MarkdownTree, text: &str) -> Vec<LinkSpan> {
    let mut collector = LinkCollector::default();
    let mut cursor = tree.walk();
    'walk: loop {
        collector.visit(&cursor.node(), text);
        if cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    collector.finish(text)
}

/// Junta los links de un documento nodo por nodo. Existe para quien YA recorre
/// el arbol por otro motivo (el render de la TUI, para los estilos): le pasa
/// cada nodo a `visit` y se ahorra una segunda pasada entera, que es lo caro.
/// `links_in_tree` es esto mismo con su propio recorrido.
#[derive(Default)]
pub struct LinkCollector {
    code: Vec<Range<usize>>,
    raw: Vec<(Range<usize>, RawLink)>,
    definitions: Vec<(String, String)>,
}

impl LinkCollector {
    /// Mira un nodo del arbol (block o inline). Hay que pasarle TODOS, en
    /// cualquier orden.
    pub fn visit(&mut self, node: &tree_sitter::Node, text: &str) {
        let range = node.byte_range();
        match node.kind() {
            "code_span" | "fenced_code_block" | "indented_code_block" => self.code.push(range),
            "link_reference_definition" => {
                let label = child_text(node, "link_label", text).map(reference_label);
                let dest = child_text(node, "link_destination", text);
                if let (Some(label), Some(dest)) = (label, dest) {
                    self.definitions.push((label, dest.to_string()));
                }
            }
            "inline_link" => {
                let dest = child_text(node, "link_destination", text);
                if let (Some(shown), Some(dest)) = (child_range(node, "link_text"), dest) {
                    self.raw
                        .push((shown, RawLink::Destination(dest.to_string())));
                }
            }
            "uri_autolink" | "email_autolink" => {
                let inner = text[range.clone()]
                    .trim_start_matches('<')
                    .trim_end_matches('>');
                let url = if node.kind() == "email_autolink" {
                    format!("mailto:{inner}")
                } else {
                    inner.to_string()
                };
                self.raw.push((range, RawLink::Destination(url)));
            }
            "full_reference_link" => {
                let label = child_text(node, "link_label", text);
                if let (Some(shown), Some(label)) = (child_range(node, "link_text"), label) {
                    self.raw
                        .push((shown, RawLink::Reference(reference_label(label))));
                }
            }
            "collapsed_reference_link" | "shortcut_link" => {
                if let Some(shown) = child_range(node, "link_text") {
                    let label = reference_label(&text[shown.clone()]);
                    self.raw.push((shown, RawLink::Reference(label)));
                }
            }
            _ => {}
        }
    }

    /// Los links juntados, ordenados por posicion (ver `links_in_tree`).
    pub fn finish(self, text: &str) -> Vec<LinkSpan> {
        let mut spans: Vec<LinkSpan> = self
            .raw
            .into_iter()
            .filter_map(|(shown, link)| {
                let target = match link {
                    RawLink::Destination(dest) => classify(&dest),
                    RawLink::Reference(label) => {
                        classify(&self.definitions.iter().find(|(l, _)| *l == label)?.1)
                    }
                };
                Some(LinkSpan {
                    text: shown,
                    target,
                })
            })
            .collect();

        // Wikilinks: linea por linea, fuera de codigo. Solo si el documento tiene
        // algun `[[` (el caso comun es que no, y ahi no se recorre nada).
        if text.contains("[[") {
            let mut line_start = 0;
            for line in text.split('\n') {
                for (range, inner) in wikilinks_in_line(line) {
                    let start = line_start + range.start;
                    let in_code = self.code.iter().any(|c| c.start <= start && start < c.end);
                    if let (false, Some(name)) = (in_code, wikilink_name(inner)) {
                        spans.push(LinkSpan {
                            // Lo de adentro de los corchetes (`[[` y `]]` afuera).
                            text: start + 2..line_start + range.end - 2,
                            target: LinkTarget::Wiki(name),
                        });
                    }
                }
                line_start += line.len() + 1;
            }
        }
        spans.sort_by_key(|s| s.text.start);
        spans
    }
}

/// Un link markdown todavia sin clasificar: su destino literal, o la etiqueta
/// de la referencia que hay que buscar entre las definiciones.
enum RawLink {
    Destination(String),
    Reference(String),
}

/// Texto del primer hijo directo de `node` con el `kind` dado.
fn child_text<'a>(node: &tree_sitter::Node, kind: &str, text: &'a str) -> Option<&'a str> {
    let mut walk = node.walk();
    node.children(&mut walk)
        .find(|c| c.kind() == kind)
        .map(|c| &text[c.byte_range()])
}

/// Rango en bytes del primer hijo directo de `node` con el `kind` dado.
fn child_range(node: &tree_sitter::Node, kind: &str) -> Option<Range<usize>> {
    let mut walk = node.walk();
    node.children(&mut walk)
        .find(|c| c.kind() == kind)
        .map(|c| c.byte_range())
}

/// Normaliza una etiqueta de referencia para compararla: sin los corchetes (el
/// `link_label` los trae, el `link_text` no), sin espacios de mas y en
/// minuscula (CommonMark las matchea case-insensitive).
fn reference_label(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Nombre de nota del wikilink que contiene a `byte_offset`, escaneando solo la
/// linea del cursor (un wikilink no cruza lineas). Mismo criterio de contencion
/// que `link_at`: estrictamente adentro primero, pegado al final despues.
/// Devuelve `None` si el nombre queda vacio (ej `[[#seccion]]`, `[[|x]]`).
fn wikilink_at(text: &str, byte_offset: usize) -> Option<String> {
    let offset = byte_offset.min(text.len());
    let line_start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    let line = &text[line_start..line_end];
    let pos = offset - line_start;

    let found = wikilinks_in_line(line);
    let hit = found
        .iter()
        .find(|(r, _)| r.start <= pos && pos < r.end)
        .or_else(|| found.iter().find(|(r, _)| pos == r.end))?;

    wikilink_name(hit.1)
}

/// Los `[[...]]` de una linea: el rango de cada uno (corchetes incluidos,
/// relativo a la linea) y lo que lleva adentro. Un wikilink no cruza lineas.
fn wikilinks_in_line(line: &str) -> Vec<(Range<usize>, &str)> {
    let mut found: Vec<(Range<usize>, &str)> = Vec::new();
    let mut from = 0;
    while let Some(open) = line[from..].find("[[").map(|i| from + i) {
        let inner_start = open + 2;
        let Some(close) = line[inner_start..].find("]]").map(|i| inner_start + i) else {
            break;
        };
        let inner = &line[inner_start..close];
        // Un `[[` adentro significa que el primero no abria nada: reintentar
        // desde el siguiente corchete (ej `[[[nota]]`).
        if inner.contains("[[") {
            from = open + 1;
            continue;
        }
        found.push((open..close + 2, inner));
        from = close + 2;
    }
    found
}

/// Nombre de nota de lo que va dentro de un wikilink: `nota|alias` -> `nota`,
/// `nota#seccion` -> `nota`. `None` si queda vacio (ej `[[#seccion]]`, `[[|x]]`).
fn wikilink_name(inner: &str) -> Option<String> {
    let name = inner.split('|').next().unwrap_or_default();
    let name = name.split('#').next().unwrap_or_default().trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Clasifica el destino literal de un link markdown: URL si arranca con un
/// esquema, ruta si no. La ruta sale limpia (ver `LinkTarget::Path`).
fn classify(dest: &str) -> LinkTarget {
    // Destino entre `<>` (la forma de escribir rutas con espacios).
    let dest = dest.trim();
    let dest = dest
        .strip_prefix('<')
        .and_then(|d| d.strip_suffix('>'))
        .unwrap_or(dest);
    if url_scheme(dest).is_some() {
        return LinkTarget::Url(dest.to_string());
    }
    let path = dest.split('#').next().unwrap_or_default();
    LinkTarget::Path(percent_decode(path))
}

/// Esquema de una URL (`https://x` -> `https`), en minuscula, o `None` si el
/// texto no arranca con uno. Pide al menos dos caracteres antes del `:`, para
/// no tomar la letra de unidad de una ruta de Windows (`C:\notas`) por esquema,
/// y que el texto no tenga espacios (una URL no los lleva; un nombre de archivo
/// con `:` si puede).
pub fn url_scheme(url: &str) -> Option<String> {
    let (scheme, _) = url.split_once(':')?;
    let mut chars = scheme.chars();
    // Una URL no lleva espacios crudos: `nota: con dos puntos.md` es una ruta.
    let valid = !url.contains(char::is_whitespace)
        && scheme.len() >= 2
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid.then(|| scheme.to_ascii_lowercase())
}

/// Decodifica los `%XX` de una ruta (`a%20b.md` -> `a b.md`). Un `%` que no va
/// seguido de dos hexadecimales queda literal. Los bytes resultantes se leen
/// como UTF-8 (con reemplazo si no lo son).
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| s.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Extensiones que cuentan como "nota" para un wikilink sin extension.
const NOTE_EXTENSIONS: &[&str] = &["md", "markdown", "txt"];

/// `true` si `path` es un archivo que el editor abre como buffer de texto: sin
/// extension, o con una de las de nota (`md`, `markdown`, `txt`).
pub fn is_text_path(path: &Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        None => true,
        Some(ext) => NOTE_EXTENSIONS.iter().any(|n| ext.eq_ignore_ascii_case(n)),
    }
}

/// Resuelve el nombre de un wikilink contra los archivos del proyecto
/// (`candidates`, tipicamente `files::discover`). Devuelve el candidato elegido
/// tal cual vino, o `None` si ninguno matchea (el llamador crea la nota).
///
/// Matcheo, siempre case-insensitive: por nombre de archivo sin extension
/// (`[[nota]]` -> `nota.md`, solo entre archivos de nota) o, si el nombre trae
/// extension, por nombre completo (`[[foto.png]]`). Si el nombre trae `/`, los
/// componentes tienen que coincidir con el FINAL de la ruta del candidato
/// (`[[proyectos/nota]]` -> `vault/proyectos/nota.md`).
///
/// Desempate entre varios: primero el que vive en `doc_dir` (el directorio del
/// documento actual, en la misma forma que los candidatos), despues la ruta con
/// menos componentes, despues la mas corta y por ultimo orden alfabetico.
pub fn resolve_wikilink(name: &str, candidates: &[PathBuf], doc_dir: &Path) -> Option<PathBuf> {
    let wanted: Vec<String> = name
        .split('/')
        .map(|part| part.trim().to_lowercase())
        .filter(|part| !part.is_empty())
        .collect();
    let (last, parents) = wanted.split_last()?;
    let named_with_extension = Path::new(last).extension().is_some();

    let matches = |candidate: &PathBuf| {
        let file = if named_with_extension {
            candidate.file_name()
        } else if is_text_path(candidate) && candidate.extension().is_some() {
            candidate.file_stem()
        } else {
            None
        };
        if file.map(|f| f.to_string_lossy().to_lowercase()).as_deref() != Some(last.as_str()) {
            return false;
        }
        // Los directorios pedidos, de atras para adelante contra los del candidato.
        let dirs: Vec<String> = candidate
            .parent()
            .into_iter()
            .flat_map(Path::components)
            .filter_map(|c| match c {
                Component::Normal(part) => Some(part.to_string_lossy().to_lowercase()),
                _ => None,
            })
            .collect();
        parents.len() <= dirs.len()
            && parents
                .iter()
                .rev()
                .zip(dirs.iter().rev())
                .all(|(a, b)| a == b)
    };

    let doc_dir = normalize(doc_dir);
    candidates
        .iter()
        .filter(|c| matches(c))
        .min_by_key(|c| {
            let dir = normalize(c.parent().unwrap_or(Path::new("")));
            (
                dir != doc_dir,
                c.components().count(),
                c.as_os_str().len(),
                (*c).clone(),
            )
        })
        .cloned()
}

/// Normaliza una ruta de forma LEXICA (sin tocar el disco): saca los `.` y
/// resuelve los `dir/..`. Sirve para que `./a.md`, `sub/../a.md` y `a.md` sean
/// el mismo buffer, y para comparar directorios escritos de distinta forma.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                // Solo se cancela contra un directorio con nombre; un `..` al
                // principio (o tras otro `..`) se conserva.
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `links_in_tree` sobre `text`, como pares (texto visible, destino).
    fn links_of(text: &str) -> Vec<(&str, LinkTarget)> {
        let tree = MarkdownParser::default()
            .parse(text.as_bytes(), None)
            .unwrap();
        links_in_tree(&tree, text)
            .into_iter()
            .map(|span| (&text[span.text], span.target))
            .collect()
    }

    #[test]
    fn links_in_tree_lista_cada_familia_con_su_texto_visible() {
        let text = "un [texto](a.md \"titulo\"), <https://x.com>, [[nota|alias]] y [ref][r]\n\n[r]: b.md\n";
        assert_eq!(
            links_of(text),
            vec![
                ("texto", LinkTarget::Path("a.md".into())),
                ("<https://x.com>", LinkTarget::Url("https://x.com".into())),
                ("nota|alias", LinkTarget::Wiki("nota".into())),
                ("ref", LinkTarget::Path("b.md".into())),
            ]
        );
    }

    #[test]
    fn links_in_tree_ignora_codigo_imagenes_y_referencias_sin_definir() {
        let text =
            "`[[en codigo]]` ![alt](foto.png) [sin definir] [[si]]\n\n```\n[[tampoco]]\n```\n";
        assert_eq!(links_of(text), vec![("si", LinkTarget::Wiki("si".into()))]);
    }

    #[test]
    fn links_in_tree_ubica_wikilinks_en_cualquier_linea_y_con_multibyte() {
        let text = "ñandú [[uno]]\n\notra línea con [[dos]] y [[tres#sec]]\n";
        assert_eq!(
            links_of(text),
            vec![
                ("uno", LinkTarget::Wiki("uno".into())),
                ("dos", LinkTarget::Wiki("dos".into())),
                ("tres#sec", LinkTarget::Wiki("tres".into())),
            ]
        );
    }

    /// `link_at` con el cursor sobre la primera aparicion de `needle`.
    fn at(text: &str, needle: &str) -> Option<LinkTarget> {
        link_at(text, text.find(needle).expect("needle en el texto"))
    }

    fn url(s: &str) -> Option<LinkTarget> {
        Some(LinkTarget::Url(s.to_string()))
    }

    fn path(s: &str) -> Option<LinkTarget> {
        Some(LinkTarget::Path(s.to_string()))
    }

    fn wiki(s: &str) -> Option<LinkTarget> {
        Some(LinkTarget::Wiki(s.to_string()))
    }

    // --- Links markdown ----------------------------------------------------

    #[test]
    fn link_inline_se_detecta_desde_cualquier_parte() {
        let t = "ver [la guia](docs/guia.md) aca\n";
        // Sobre el texto visible, sobre el destino y sobre los corchetes.
        assert_eq!(at(t, "guia]"), path("docs/guia.md"));
        assert_eq!(at(t, "docs/"), path("docs/guia.md"));
        assert_eq!(at(t, "[la"), path("docs/guia.md"));
        assert_eq!(at(t, ") aca"), path("docs/guia.md"));
    }

    #[test]
    fn fuera_del_link_no_hay_nada() {
        let t = "ver [la guia](docs/guia.md) aca\n";
        assert_eq!(at(t, "ver"), None);
        assert_eq!(at(t, "aca"), None);
        // Un offset pasado del final del texto no rompe.
        assert_eq!(link_at(t, t.len() + 10), None);
        assert_eq!(link_at("", 0), None);
    }

    #[test]
    fn cursor_justo_despues_del_link_tambien_cuenta() {
        // En un preset modeless el cursor queda tras el `)` al terminar de
        // tipear el link: se sigue igual.
        let t = "[a](x.md) resto";
        let end = t.find(')').unwrap() + 1;
        assert_eq!(link_at(t, end), path("x.md"));
        // Pero un caracter mas alla ya no.
        assert_eq!(link_at(t, end + 1), None);
    }

    #[test]
    fn entre_dos_links_pegados_gana_el_que_empieza_ahi() {
        let t = "[a](uno.md)[b](dos.md)";
        let borde = t.find("[b]").unwrap();
        assert_eq!(link_at(t, borde), path("dos.md"));
        assert_eq!(link_at(t, borde - 1), path("uno.md"));
    }

    #[test]
    fn el_titulo_y_el_fragmento_se_descartan_y_los_porcentajes_se_decodifican() {
        let t = "[x](sub/a%20b.md#seccion \"un titulo\")";
        assert_eq!(at(t, "x"), path("sub/a b.md"));
        // Destino entre <> (rutas con espacios).
        let t = "[x](<con espacio.md>)";
        assert_eq!(at(t, "x"), path("con espacio.md"));
        // Solo fragmento: ruta vacia (la UI avisa que no salta a secciones).
        assert_eq!(at("[x](#seccion)", "x"), path(""));
    }

    #[test]
    fn un_destino_con_esquema_es_url() {
        assert_eq!(
            at("[sitio](https://example.com/a?b=c#d)", "sitio"),
            url("https://example.com/a?b=c#d")
        );
        assert_eq!(at("[m](mailto:a@b.co)", "m"), url("mailto:a@b.co"));
        // Cualquier esquema se clasifica como URL; abrirlo o no es de la UI.
        assert_eq!(at("[f](file:///etc/hosts)", "f"), url("file:///etc/hosts"));
    }

    #[test]
    fn autolinks_de_url_y_de_mail() {
        let t = "mira <https://example.com> o <ana@example.com>.";
        assert_eq!(at(t, "https"), url("https://example.com"));
        assert_eq!(at(t, "ana@"), url("mailto:ana@example.com"));
    }

    #[test]
    fn imagen_devuelve_su_ruta() {
        assert_eq!(at("![alt](img/foto.png)", "alt"), path("img/foto.png"));
    }

    #[test]
    fn links_por_referencia_se_resuelven_contra_su_definicion() {
        let t = "un [texto][Ref] y [ref] sueltos\n\n[ref]: https://example.com\n";
        assert_eq!(at(t, "texto"), url("https://example.com"));
        assert_eq!(at(t, "[ref] sueltos"), url("https://example.com"));
        // Parado sobre la definicion misma.
        assert_eq!(at(t, "[ref]:"), url("https://example.com"));
        // Una referencia sin definicion no es un link.
        assert_eq!(at("un [texto][nada] aca", "texto"), None);
    }

    #[test]
    fn un_link_dentro_de_negrita_se_detecta() {
        assert_eq!(at("**[a](x.md)**", "a]"), path("x.md"));
    }

    // --- Wikilinks ---------------------------------------------------------

    #[test]
    fn wikilink_simple_con_alias_y_con_seccion() {
        assert_eq!(at("ver [[mi nota]] aca", "mi nota"), wiki("mi nota"));
        assert_eq!(at("ver [[nota|otro texto]]", "otro"), wiki("nota"));
        assert_eq!(at("ver [[nota#seccion]]", "seccion"), wiki("nota"));
        assert_eq!(at("ver [[nota#s|alias]]", "alias"), wiki("nota"));
        assert_eq!(at("[[carpeta/nota]]", "nota"), wiki("carpeta/nota"));
    }

    #[test]
    fn wikilink_bordes_del_cursor() {
        let t = "a [[nota]] b";
        let open = t.find("[[").unwrap();
        let end = t.find("]]").unwrap() + 2;
        assert_eq!(link_at(t, open), wiki("nota"), "sobre el primer corchete");
        assert_eq!(
            link_at(t, end - 1),
            wiki("nota"),
            "sobre el ultimo corchete"
        );
        assert_eq!(link_at(t, end), wiki("nota"), "justo despues");
        assert_eq!(link_at(t, open - 1), None, "antes");
        assert_eq!(link_at(t, end + 1), None, "despues");
    }

    #[test]
    fn dos_wikilinks_en_la_linea_no_se_mezclan() {
        let t = "[[uno]] y [[dos]]";
        assert_eq!(at(t, "uno"), wiki("uno"));
        assert_eq!(at(t, "dos"), wiki("dos"));
        assert_eq!(at(t, " y"), wiki("uno"), "pegado al final del primero");
        assert_eq!(at(t, "y "), None, "entre los dos no hay link");
    }

    #[test]
    fn wikilink_vacio_o_sin_cerrar_no_cuenta() {
        assert_eq!(at("[[]] x", "]]"), None);
        assert_eq!(at("[[#solo-seccion]] x", "solo"), None);
        assert_eq!(at("[[sin cerrar x", "sin"), None);
        // No cruza lineas.
        assert_eq!(at("[[abre\ncierra]]", "abre"), None);
    }

    #[test]
    fn wikilink_dentro_de_codigo_no_se_detecta() {
        // Codigo inline.
        assert_eq!(at("usa `[[nota]]` literal", "nota"), None);
        // Bloque fenced.
        let fenced = "```\n[[nota]]\n```\n";
        assert_eq!(at(fenced, "nota"), None);
        // Bloque indentado.
        let indented = "parrafo\n\n    [[nota]]\n";
        assert_eq!(at(indented, "nota"), None);
        // Y fuera del codigo, en el mismo documento, si.
        let mixto = "`[[no]]` pero [[si]]";
        assert_eq!(at(mixto, "si"), wiki("si"));
    }

    #[test]
    fn wikilink_con_unicode_antes_no_rompe_los_offsets() {
        let t = "ñandú 中文 [[año nuevo]] fin";
        assert_eq!(at(t, "año"), wiki("año nuevo"));
    }

    // --- Esquemas ------------------------------------------------------------

    #[test]
    fn url_scheme_reconoce_esquemas_y_no_unidades_de_windows() {
        assert_eq!(url_scheme("https://x.com").as_deref(), Some("https"));
        assert_eq!(url_scheme("MAILTO:a@b.co").as_deref(), Some("mailto"));
        assert_eq!(
            url_scheme("javascript:alert(1)").as_deref(),
            Some("javascript")
        );
        assert_eq!(url_scheme("C:\\notas\\a.md"), None, "letra de unidad");
        assert_eq!(url_scheme("docs/guia.md"), None);
        assert_eq!(url_scheme("nota: con dos puntos.md"), None);
        assert_eq!(url_scheme(""), None);
    }

    #[test]
    fn percent_decode_tolera_porcentajes_sueltos() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("a%C3%B1o"), "año");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("50%zz"), "50%zz");
    }

    // --- Resolucion de wikilinks ---------------------------------------------

    fn paths(v: &[&str]) -> Vec<PathBuf> {
        v.iter().map(PathBuf::from).collect()
    }

    fn resolve(name: &str, candidates: &[&str], doc_dir: &str) -> Option<String> {
        resolve_wikilink(name, &paths(candidates), Path::new(doc_dir))
            .map(|p| p.to_string_lossy().into_owned())
    }

    #[test]
    fn wikilink_resuelve_por_stem_sin_importar_mayusculas() {
        let files = ["README.md", "notas/Mi Nota.md", "src/main.rs"];
        assert_eq!(
            resolve("mi nota", &files, "").as_deref(),
            Some("notas/Mi Nota.md")
        );
        assert_eq!(resolve("readme", &files, "").as_deref(), Some("README.md"));
    }

    #[test]
    fn wikilink_inexistente_es_none() {
        assert_eq!(resolve("no-existe", &["a.md", "b.md"], ""), None);
        assert_eq!(resolve("", &["a.md"], ""), None);
        assert_eq!(resolve("/", &["a.md"], ""), None);
    }

    #[test]
    fn wikilink_sin_extension_solo_mira_archivos_de_nota() {
        // `[[foto]]` no debe abrir `foto.png` como si fuera una nota.
        assert_eq!(resolve("foto", &["foto.png"], ""), None);
        assert_eq!(
            resolve("foto", &["foto.png", "foto.md"], "").as_deref(),
            Some("foto.md")
        );
        // Con la extension escrita, matchea por nombre completo.
        assert_eq!(
            resolve("foto.png", &["img/foto.png", "foto.md"], "").as_deref(),
            Some("img/foto.png")
        );
    }

    #[test]
    fn wikilink_desempata_por_mismo_directorio_y_despues_por_ruta_mas_corta() {
        let files = ["a/b/nota.md", "nota.md", "x/nota.md"];
        // Desde x/: gana la vecina, aunque haya una mas corta.
        assert_eq!(resolve("nota", &files, "x").as_deref(), Some("x/nota.md"));
        assert_eq!(resolve("nota", &files, "./x").as_deref(), Some("x/nota.md"));
        // Desde otro lado: la de ruta mas corta.
        assert_eq!(resolve("nota", &files, "otro").as_deref(), Some("nota.md"));
        // Sin vecina y mismo largo de ruta: la mas corta en texto, y a igual
        // largo, alfabetico.
        assert_eq!(
            resolve("nota", &["zz/nota.md", "a/nota.md", "bbb/nota.md"], "").as_deref(),
            Some("a/nota.md")
        );
    }

    #[test]
    fn wikilink_con_barra_matchea_por_sufijo_de_ruta() {
        let files = [
            "vault/proyectos/nota.md",
            "vault/archivo/nota.md",
            "nota.md",
        ];
        assert_eq!(
            resolve("proyectos/nota", &files, "").as_deref(),
            Some("vault/proyectos/nota.md")
        );
        assert_eq!(
            resolve("Vault/Archivo/Nota", &files, "").as_deref(),
            Some("vault/archivo/nota.md")
        );
        assert_eq!(resolve("otra/nota", &files, ""), None);
    }

    #[test]
    fn normalize_saca_puntos_y_resuelve_padres() {
        assert_eq!(normalize(Path::new("./a.md")), PathBuf::from("a.md"));
        assert_eq!(normalize(Path::new("sub/../a.md")), PathBuf::from("a.md"));
        assert_eq!(normalize(Path::new("../a.md")), PathBuf::from("../a.md"));
        assert_eq!(normalize(Path::new("a/./b/../c")), PathBuf::from("a/c"));
        assert_eq!(normalize(Path::new("")), PathBuf::from(""));
    }

    #[test]
    fn is_text_path_acepta_notas_y_archivos_sin_extension() {
        assert!(is_text_path(Path::new("a.md")));
        assert!(is_text_path(Path::new("a.MARKDOWN")));
        assert!(is_text_path(Path::new("notas.txt")));
        assert!(is_text_path(Path::new("LEEME")));
        assert!(!is_text_path(Path::new("foto.png")));
        assert!(!is_text_path(Path::new("doc.pdf")));
    }
}
