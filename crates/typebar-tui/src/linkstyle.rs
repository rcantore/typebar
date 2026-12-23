//! Coloreo de links: que links del documento "funcionan" y cuales no.
//!
//! Un link se pinta como VALIDO exactamente cuando seguirlo con `Ctrl-L` abriria
//! algo que ya existe: un archivo que esta en disco, un wikilink que resuelve a
//! una nota del proyecto, o una URL con un esquema permitido. La decision es la
//! misma de `follow::plan_target`, asi el color nunca promete algo que seguir
//! el link no cumple. Un link a una nota que todavia NO existe (seguirlo la
//! crearia) va atenuado, estilo Obsidian. Los rotos (esquema rechazado, imagen
//! inexistente, link a una seccion) no llevan estilo: se leen como texto comun.
//!
//! Saber si un link funciona exige mirar el disco, y el render corre en cada
//! tecla. Por eso `LinkCache` guarda, por `FS_TTL`, el veredicto de cada destino
//! ya consultado y la lista de archivos del proyecto. Tipear en un documento
//! lleno de links no toca el disco: solo lo hace un destino nuevo, o el
//! vencimiento del TTL.
//!
//! Los links en si no se cachean ni se buscan aca: los junta el render en la
//! misma pasada del arbol que ya hace para los estilos (`links::LinkCollector`).
//! Una pasada propia costaba ~0.25 ms por frame con un documento de 11 KB.
//!
//! El costo de esa cache es que el color puede atrasarse hasta `FS_TTL` respecto
//! de un cambio hecho por FUERA del editor. Lo que se hace desde adentro no
//! espera: una nota nueva se guarda desde su propio buffer, y volver al
//! documento que la linkea es un cambio de documento, que descarta lo cacheado.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use typebar_core::files;
use typebar_core::links::{LinkSpan, LinkTarget};

use crate::follow::{self, FollowPlan};

/// Cuanto vale lo que se sabe del disco antes de volver a preguntar.
const FS_TTL: Duration = Duration::from_secs(10);

/// Como se pinta un link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    /// Seguirlo abre algo que existe.
    Valid,
    /// Apunta a una nota que todavia no existe: seguirlo la crearia.
    New,
}

/// Veredicto de un destino: como se pinta, o `None` si no se pinta (roto).
/// Mira el disco (`exists`), por eso se cachea.
fn classify(
    target: &LinkTarget,
    doc_path: &Path,
    cwd: Option<&Path>,
    candidates: impl FnOnce() -> Vec<PathBuf>,
) -> Option<LinkKind> {
    match follow::plan_target(target.clone(), doc_path, cwd, candidates) {
        FollowPlan::OpenExternal(_) => Some(LinkKind::Valid),
        FollowPlan::OpenBuffer(path) if path.is_file() => Some(LinkKind::Valid),
        FollowPlan::OpenBuffer(_) => Some(LinkKind::New),
        FollowPlan::NoLink
        | FollowPlan::Refused(_)
        | FollowPlan::Missing(_)
        | FollowPlan::Section => None,
    }
}

/// Cache de lo que se sabe del disco para pintar links. Ver el doc del modulo.
#[derive(Default)]
pub struct LinkCache {
    /// Veredicto por destino, para el documento de `verdicts_for`.
    verdicts: HashMap<LinkTarget, Option<LinkKind>>,
    /// Path del documento al que corresponden `verdicts` (una ruta relativa
    /// resuelve distinto desde otro documento).
    verdicts_for: PathBuf,
    /// Archivos del proyecto (para wikilinks). Se listan recien cuando aparece
    /// el primer wikilink: un documento sin ellos nunca recorre el disco.
    candidates: Option<Vec<PathBuf>>,
    /// Cuando se empezo a juntar lo que se sabe del disco (`None` = nada aun).
    fs_seen: Option<Instant>,
    /// Veces que se listaron los archivos del proyecto. Solo para tests.
    #[cfg(test)]
    discoveries: usize,
}

impl LinkCache {
    /// De los links `found` del documento en `doc_path`, los pintables: el
    /// rango (en bytes) de su parte visible y como se pinta cada uno.
    pub fn paintable(
        &mut self,
        found: Vec<LinkSpan>,
        doc_path: &Path,
    ) -> Vec<(Range<usize>, LinkKind)> {
        self.paintable_at(found, doc_path, Instant::now())
    }

    /// `paintable` con el reloj inyectado (los tests vencen el TTL sin dormir).
    fn paintable_at(
        &mut self,
        found: Vec<LinkSpan>,
        doc_path: &Path,
        now: Instant,
    ) -> Vec<(Range<usize>, LinkKind)> {
        if found.is_empty() {
            return Vec::new();
        }
        // Lo que se sabe del disco vence, y no vale para otro documento.
        let expired = self
            .fs_seen
            .is_some_and(|seen| now.duration_since(seen) >= FS_TTL);
        if expired || self.verdicts_for != doc_path {
            self.verdicts.clear();
            self.candidates = None;
            self.fs_seen = None;
            self.verdicts_for = doc_path.to_path_buf();
        }
        let mut cwd: Option<Option<PathBuf>> = None;
        let mut out = Vec::with_capacity(found.len());
        for link in found {
            let kind = match self.verdicts.get(&link.target) {
                Some(kind) => *kind,
                None => {
                    // Primer dato del disco de esta ventana: arranca el TTL.
                    self.fs_seen.get_or_insert(now);
                    let cwd = cwd.get_or_insert_with(|| std::env::current_dir().ok());
                    let candidates = &mut self.candidates;
                    #[cfg(test)]
                    let discoveries = &mut self.discoveries;
                    let kind = classify(&link.target, doc_path, cwd.as_deref(), || {
                        candidates
                            .get_or_insert_with(|| {
                                #[cfg(test)]
                                {
                                    *discoveries += 1;
                                }
                                files::discover(".")
                            })
                            .clone()
                    });
                    self.verdicts.insert(link.target, kind);
                    kind
                }
            };
            if let Some(kind) = kind {
                out.push((link.text, kind));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tree_sitter_md::MarkdownParser;
    use typebar_core::links;

    fn links_of(text: &str) -> Vec<LinkSpan> {
        let tree = MarkdownParser::default()
            .parse(text.as_bytes(), None)
            .unwrap();
        links::links_in_tree(&tree, text)
    }

    /// Los spans de `text` como pares (texto visible, tipo).
    fn kinds<'a>(
        cache: &mut LinkCache,
        text: &'a str,
        doc: &Path,
        now: Instant,
    ) -> Vec<(&'a str, LinkKind)> {
        cache
            .paintable_at(links_of(text), doc, now)
            .into_iter()
            .map(|(range, kind)| (&text[range], kind))
            .collect()
    }

    /// Directorio temporal propio del test, con `existe.md` y `foto.png`.
    fn fixture(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("typebar-linkstyle-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("existe.md"), "x").unwrap();
        std::fs::write(dir.join("foto.png"), "x").unwrap();
        dir
    }

    #[test]
    fn valido_es_lo_que_seguir_el_link_abriria() {
        let dir = fixture("validos");
        let doc = dir.join("a.md");
        let text = "[si](existe.md) [nueva](no-existe.md) [web](https://x.com) \
                    [img](foto.png) [rota](falta.png) [mal](file:///etc/hosts) \
                    [sec](#titulo) [script](x.sh)";
        let mut cache = LinkCache::default();
        assert_eq!(
            kinds(&mut cache, text, &doc, Instant::now()),
            vec![
                ("si", LinkKind::Valid),
                // Una nota que no existe: seguirla la crea. Atenuada, no rota.
                ("nueva", LinkKind::New),
                ("web", LinkKind::Valid),
                ("img", LinkKind::Valid),
                // Imagen inexistente, esquema rechazado, seccion y script: sin
                // estilo (no aparecen).
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tipear_no_vuelve_a_mirar_el_disco_hasta_que_vence_el_ttl() {
        let dir = fixture("ttl");
        let doc = dir.join("a.md");
        let t0 = Instant::now();
        let mut cache = LinkCache::default();
        assert_eq!(
            kinds(&mut cache, "ir a [x](nueva.md)", &doc, t0),
            vec![("x", LinkKind::New)]
        );

        // La nota aparece en disco. Dentro del TTL el veredicto cacheado se
        // mantiene aunque el texto cambie (se sigue tipeando).
        std::fs::write(dir.join("nueva.md"), "x").unwrap();
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(
            kinds(&mut cache, "ir a [x](nueva.md) y mas", &doc, t1),
            vec![("x", LinkKind::New)]
        );
        // Vencido el TTL se vuelve a mirar, con el MISMO texto: ahora existe.
        let t2 = t0 + FS_TTL;
        assert_eq!(
            kinds(&mut cache, "ir a [x](nueva.md) y mas", &doc, t2),
            vec![("x", LinkKind::Valid)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn el_proyecto_solo_se_lista_si_hay_wikilinks_y_una_vez_por_ventana() {
        let dir = fixture("discover");
        let doc = dir.join("a.md");
        let t0 = Instant::now();
        let mut cache = LinkCache::default();
        // Sin wikilinks: no se recorre el proyecto.
        kinds(&mut cache, "[x](existe.md) y texto", &doc, t0);
        assert_eq!(cache.discoveries, 0);
        // Varios wikilinks y varias ediciones dentro de la ventana: una sola vez.
        kinds(&mut cache, "[[uno]] [[dos]]", &doc, t0);
        kinds(&mut cache, "[[uno]] [[dos]] [[tres]]", &doc, t0);
        assert_eq!(cache.discoveries, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cambiar_de_documento_recalcula_las_rutas_relativas() {
        let dir = fixture("docs");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let text = "[x](existe.md)";
        let now = Instant::now();
        let mut cache = LinkCache::default();
        assert_eq!(
            kinds(&mut cache, text, &dir.join("a.md"), now),
            vec![("x", LinkKind::Valid)]
        );
        // El mismo texto en un documento de otra carpeta: ahi `existe.md` no
        // esta, y seguir el link crearia una nota nueva.
        assert_eq!(
            kinds(&mut cache, text, &dir.join("sub/b.md"), now),
            vec![("x", LinkKind::New)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
