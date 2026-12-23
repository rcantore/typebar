//! Seguir el link bajo el cursor: la DECISION de que abrir, separada del efecto.
//!
//! `plan` mira el documento y devuelve un `FollowPlan` (abrir tal buffer, mandar
//! tal cosa al abridor del sistema, o por que no se abre nada); quien lo ejecuta
//! es `dispatch_action`. Asi los tests ejercitan toda la logica sin abrir el
//! navegador ni tocar el workspace.
//!
//! La deteccion del link y la resolucion de wikilinks viven en
//! `typebar_core::links` (compartidas con la GUI); aca queda lo que depende del
//! entorno de la TUI: el directorio del documento, el cwd y el disco.

use std::path::{Path, PathBuf};

use typebar_core::links::{self, LinkTarget};

/// Esquemas de URL que se le pasan al abridor del sistema. Cualquier otro
/// (`file:`, `javascript:`, esquemas de apps...) NO se abre: un documento ajeno
/// no deberia poder lanzar cualquier cosa con un link.
const OPENABLE_SCHEMES: &[&str] = &["http", "https", "mailto"];

/// Extensiones de archivos LOCALES que se le pasan al abridor del sistema:
/// documentos e imagenes para mirar. Es una lista cerrada a proposito. El
/// abridor no solo "muestra": en macOS `open` EJECUTA un `.command`, lanza un
/// `.app` (que es un directorio) y corre lo que tenga asociado cualquier otra
/// extension. Un `.md` ajeno (un repo clonado) no deberia poder disparar eso con
/// un link, asi que todo lo que no este aca, y todo directorio, se rechaza.
const VIEWABLE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "pdf"];

/// `true` si `path` tiene una de las `VIEWABLE_EXTENSIONS`.
fn is_viewable(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            VIEWABLE_EXTENSIONS
                .iter()
                .any(|v| ext.eq_ignore_ascii_case(v))
        })
}

/// Que hacer al seguir el link bajo el cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FollowPlan {
    /// No hay ningun link bajo el cursor.
    NoLink,
    /// Abrir (o enfocar, si ya esta abierto) este archivo como buffer. Si no
    /// existe, queda como buffer nuevo sin guardar (se crea al guardar).
    OpenBuffer(PathBuf),
    /// Pasarle esto (una URL permitida, o la ruta de una imagen o pdf existente)
    /// al abridor del sistema.
    OpenExternal(String),
    /// Un destino que no se abre: una URL con un esquema no permitido, un
    /// directorio, o un archivo local que no es ni texto ni imagen/pdf. Lleva
    /// el destino para mostrarlo.
    Refused(String),
    /// Una imagen o pdf que no existe en disco.
    Missing(PathBuf),
    /// Un link a una seccion del propio documento (`#seccion`): todavia no se
    /// salta a secciones.
    Section,
}

/// Decide que abrir para el link bajo `cursor_byte` en `text`.
///
/// - `doc_path`: path del documento actual. Las rutas relativas de los links y
///   las notas nuevas se resuelven contra SU directorio, no contra el cwd.
/// - `cwd`: directorio de trabajo, para expresar el directorio del documento en
///   la misma forma que los candidatos (relativos al cwd) al desempatar
///   wikilinks. `None` si no se conoce.
/// - `candidates`: los archivos del proyecto (tipicamente `files::discover`).
///   Es un closure porque solo hace falta para wikilinks: seguir un link comun
///   no recorre el disco.
pub fn plan(
    doc_path: &Path,
    text: &str,
    cursor_byte: usize,
    cwd: Option<&Path>,
    candidates: impl FnOnce() -> Vec<PathBuf>,
) -> FollowPlan {
    match links::link_at(text, cursor_byte) {
        None => FollowPlan::NoLink,
        Some(target) => plan_target(target, doc_path, cwd, candidates),
    }
}

/// Como `plan`, pero para un destino ya detectado. Lo comparte el coloreo de
/// links (`crate::linkstyle`): un link se pinta como valido exactamente cuando
/// seguirlo abriria algo, asi que las dos cosas salen de la misma decision.
pub fn plan_target(
    target: LinkTarget,
    doc_path: &Path,
    cwd: Option<&Path>,
    candidates: impl FnOnce() -> Vec<PathBuf>,
) -> FollowPlan {
    let doc_dir = doc_path.parent().unwrap_or(Path::new(""));
    match target {
        LinkTarget::Url(url) => {
            let openable = links::url_scheme(&url)
                .is_some_and(|scheme| OPENABLE_SCHEMES.contains(&scheme.as_str()));
            if openable {
                FollowPlan::OpenExternal(url)
            } else {
                FollowPlan::Refused(url)
            }
        }
        LinkTarget::Path(path) if path.is_empty() => FollowPlan::Section,
        LinkTarget::Path(path) => {
            let target = links::normalize(&doc_dir.join(path));
            if target.is_dir() {
                // Un directorio no es un buffer, y tampoco va al abridor: un
                // `.app` es un directorio y abrirlo lo lanza.
                FollowPlan::Refused(target.to_string_lossy().into_owned())
            } else if links::is_text_path(&target) {
                FollowPlan::OpenBuffer(target)
            } else if !is_viewable(&target) {
                // Ni texto ni imagen/pdf (script, binario, `.command`...): el
                // abridor podria ejecutarlo.
                FollowPlan::Refused(target.to_string_lossy().into_owned())
            } else if target.exists() {
                FollowPlan::OpenExternal(external_arg(&target))
            } else {
                FollowPlan::Missing(target)
            }
        }
        LinkTarget::Wiki(name) => {
            // El directorio del documento, relativo al cwd como los candidatos.
            let doc_dir_rel = cwd
                .and_then(|cwd| doc_dir.strip_prefix(cwd).ok())
                .unwrap_or(doc_dir);
            match links::resolve_wikilink(&name, &candidates(), doc_dir_rel) {
                Some(found) => FollowPlan::OpenBuffer(found),
                None => {
                    // Nota nueva junto al documento actual. Si el nombre ya trae
                    // extension se respeta; si no, es una nota markdown.
                    let file = if Path::new(&name).extension().is_some() {
                        name
                    } else {
                        format!("{name}.md")
                    };
                    FollowPlan::OpenBuffer(links::normalize(&doc_dir.join(file)))
                }
            }
        }
    }
}

/// Una ruta como argumento para el abridor del sistema. Una relativa que
/// empieza con `-` se antepone con `./`, para que el abridor no la tome por una
/// opcion de linea de comandos.
fn external_arg(path: &Path) -> String {
    let arg = path.to_string_lossy().into_owned();
    if arg.starts_with('-') {
        format!("./{arg}")
    } else {
        arg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `plan` con el cursor sobre `needle`, sin cwd y sin candidatos.
    fn plan_at(doc_path: &str, text: &str, needle: &str) -> FollowPlan {
        plan_with(doc_path, text, needle, None, &[])
    }

    fn plan_with(
        doc_path: &str,
        text: &str,
        needle: &str,
        cwd: Option<&str>,
        candidates: &[&str],
    ) -> FollowPlan {
        let cursor = text.find(needle).expect("needle en el texto");
        plan(
            Path::new(doc_path),
            text,
            cursor,
            cwd.map(Path::new),
            || candidates.iter().map(PathBuf::from).collect(),
        )
    }

    fn buffer(path: &str) -> FollowPlan {
        FollowPlan::OpenBuffer(PathBuf::from(path))
    }

    #[test]
    fn sin_link_bajo_el_cursor() {
        assert_eq!(plan_at("a.md", "texto plano", "plano"), FollowPlan::NoLink);
    }

    #[test]
    fn la_ruta_se_resuelve_contra_el_directorio_del_documento_no_el_cwd() {
        let t = "ver [otra](otra.md) y [arriba](../indice.md)";
        assert_eq!(plan_at("notas/a.md", t, "otra"), buffer("notas/otra.md"));
        assert_eq!(plan_at("notas/a.md", t, "arriba"), buffer("indice.md"));
        // Un documento en el cwd: la ruta queda tal cual, sin `./`.
        assert_eq!(plan_at("a.md", "[x](./sub/b.md)", "x"), buffer("sub/b.md"));
        // Una ruta absoluta no se toca.
        assert_eq!(
            plan_at("notas/a.md", "[x](/tmp/z.md)", "x"),
            buffer("/tmp/z.md")
        );
    }

    #[test]
    fn fragmento_y_porcentajes_no_llegan_al_path() {
        let t = "[x](con%20espacio.md#seccion)";
        assert_eq!(plan_at("d/a.md", t, "x"), buffer("d/con espacio.md"));
    }

    #[test]
    fn un_archivo_de_texto_inexistente_abre_un_buffer_nuevo() {
        // Sin extension, .md, .markdown y .txt se editan, existan o no.
        for name in ["nueva.md", "nueva.markdown", "notas.txt", "LEEME"] {
            let t = format!("[x](typebar-no-existe/{name})");
            assert_eq!(
                plan_at("a.md", &t, "x"),
                buffer(&format!("typebar-no-existe/{name}"))
            );
        }
    }

    #[test]
    fn solo_http_https_y_mailto_van_al_abridor() {
        for url in [
            "https://example.com/a?b=1&c=2",
            "http://example.com",
            "mailto:a@b.co",
        ] {
            let t = format!("[x]({url})");
            assert_eq!(
                plan_at("a.md", &t, "x"),
                FollowPlan::OpenExternal(url.to_string())
            );
        }
        assert_eq!(
            plan_at("a.md", "mira <https://example.com>", "https"),
            FollowPlan::OpenExternal("https://example.com".to_string())
        );
    }

    #[test]
    fn cualquier_otro_esquema_se_rechaza() {
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://example.com/x",
            "vscode://abrir",
            "FILE:///etc/passwd",
        ] {
            let t = format!("[x]({url})");
            assert_eq!(
                plan_at("a.md", &t, "x"),
                FollowPlan::Refused(url.to_string()),
                "{url}"
            );
        }
    }

    #[test]
    fn un_link_a_una_seccion_no_abre_nada() {
        assert_eq!(plan_at("a.md", "[x](#seccion)", "x"), FollowPlan::Section);
    }

    #[test]
    fn un_archivo_no_editable_va_al_abridor_solo_si_existe() {
        let dir = std::env::temp_dir().join(format!("typebar-follow-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("img")).unwrap();
        std::fs::write(dir.join("img/foto.png"), b"png").unwrap();
        let doc = dir.join("a.md");
        let doc = doc.to_str().unwrap();

        let existe = plan_at(doc, "![alt](img/foto.png)", "alt");
        assert_eq!(
            existe,
            // `join` por componente: en Windows el separador es otro.
            FollowPlan::OpenExternal(
                dir.join("img")
                    .join("foto.png")
                    .to_string_lossy()
                    .into_owned()
            )
        );
        let falta = plan_at(doc, "[x](img/no-esta.pdf)", "x");
        assert_eq!(falta, FollowPlan::Missing(dir.join("img/no-esta.pdf")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lo_que_el_abridor_podria_ejecutar_se_rechaza() {
        // En macOS `open` ejecuta un `.command`, lanza un `.app` (un directorio)
        // y corre lo asociado a cualquier otra extension. Nada de eso se abre,
        // exista o no: solo texto (buffer) e imagenes/pdf (abridor).
        let dir = std::env::temp_dir().join(format!("typebar-follow-exec-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Cosa.app")).unwrap();
        std::fs::create_dir_all(dir.join("carpeta")).unwrap();
        std::fs::write(dir.join("instalar.command"), b"#!/bin/sh\n").unwrap();
        std::fs::write(dir.join("correr.sh"), b"#!/bin/sh\n").unwrap();
        let doc = dir.join("a.md");
        let doc = doc.to_str().unwrap();

        for destino in [
            "Cosa.app",
            "carpeta",
            "instalar.command",
            "correr.sh",
            "x.exe",
        ] {
            let text = format!("[click]({destino})");
            assert_eq!(
                plan_at(doc, &text, "click"),
                FollowPlan::Refused(dir.join(destino).to_string_lossy().into_owned()),
                "{destino} no deberia abrirse"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn una_ruta_externa_que_empieza_con_guion_no_parece_una_opcion() {
        assert_eq!(external_arg(Path::new("-rf.png")), "./-rf.png");
        assert_eq!(external_arg(Path::new("img/-x.png")), "img/-x.png");
        assert_eq!(external_arg(Path::new("/abs/-x.png")), "/abs/-x.png");
    }

    #[test]
    fn wikilink_abre_la_nota_existente() {
        let files = ["README.md", "notas/idea.md", "otras/idea.md"];
        // Desde notas/: gana la vecina.
        assert_eq!(
            plan_with("notas/a.md", "ver [[Idea]]", "Idea", None, &files),
            buffer("notas/idea.md")
        );
        // Con alias y seccion, la misma nota.
        assert_eq!(
            plan_with(
                "notas/a.md",
                "ver [[idea#parte|la idea]]",
                "la idea",
                None,
                &files
            ),
            buffer("notas/idea.md")
        );
    }

    #[test]
    fn wikilink_desempata_bien_aunque_el_documento_este_abierto_con_ruta_absoluta() {
        // Los candidatos son relativos al cwd; el documento se abrio con su ruta
        // absoluta. El directorio "vecino" tiene que reconocerse igual.
        let files = ["idea.md", "otras/idea.md"];
        assert_eq!(
            plan_with(
                "/proyecto/otras/a.md",
                "[[idea]]",
                "idea",
                Some("/proyecto"),
                &files
            ),
            buffer("otras/idea.md")
        );
    }

    #[test]
    fn wikilink_inexistente_crea_la_nota_junto_al_documento() {
        assert_eq!(
            plan_with("notas/a.md", "[[nota nueva]]", "nota", None, &["README.md"]),
            buffer("notas/nota nueva.md")
        );
        // Con extension propia, se respeta.
        assert_eq!(
            plan_with("notas/a.md", "[[lista.txt]]", "lista", None, &[]),
            buffer("notas/lista.txt")
        );
    }

    #[test]
    fn wikilink_dentro_de_codigo_no_se_sigue() {
        assert_eq!(
            plan_with("a.md", "usa `[[nota]]` asi", "nota", None, &["nota.md"]),
            FollowPlan::NoLink
        );
    }

    #[test]
    fn seguir_un_link_comun_no_recorre_el_proyecto() {
        // El closure de candidatos solo se llama para wikilinks.
        let text = "[x](otra.md)";
        let result = plan(Path::new("a.md"), text, 1, None, || {
            panic!("no deberia descubrir archivos para un link comun")
        });
        assert_eq!(result, buffer("otra.md"));
    }
}
