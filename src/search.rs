//! Rekursive Echtzeit-Suche (Name und Inhalt zugleich) auf allen CPU-Kernen, Treffer werden gestreamt.
use crate::{docs, fsops::Entry};
use eframe::egui;
use ignore::{WalkBuilder, WalkState};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        mpsc::{self, Receiver},
        Arc,
    },
    thread,
};

const SKIP: &[&str] = &[".git", "node_modules", "target", "__pycache__"];
/// virtuelle Dateisysteme: Lesen kann blockieren oder ist sinnlos (Suche ab "/")
const VIRTUAL: &[&str] = &["/proc", "/sys", "/dev"];
const MAX_HITS: usize = 5000;

pub struct Search {
    pub rx: Receiver<Entry>,
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
}

impl Search {
    pub fn done(&self) -> bool {
        self.done.load(Relaxed)
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed); // neue Eingabe bricht alte Suche ab
    }
}

pub fn start(root: PathBuf, query: &str, hidden: bool, ctx: egui::Context) -> Search {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let terms: Arc<Vec<String>> = Arc::new(query.to_lowercase().split_whitespace().map(String::from).collect());
    let (c2, d2) = (cancel.clone(), done.clone());
    thread::spawn(move || {
        let hits = AtomicUsize::new(0);
        WalkBuilder::new(&root)
            .hidden(!hidden)
            .ignore(false)
            .git_ignore(false)
            .git_global(false)
            .git_exclude(false)
            .parents(false)
            .filter_entry(|e| {
                !SKIP.contains(&e.file_name().to_str().unwrap_or(""))
                    && !(e.depth() > 0 && VIRTUAL.iter().any(|v| e.path() == Path::new(v)))
            })
            .build_parallel()
            .run(|| {
                let (tx, cancel, terms, root, ctx, hits) = (tx.clone(), c2.clone(), terms.clone(), &root, ctx.clone(), &hits);
                Box::new(move |res| {
                    if cancel.load(Relaxed) {
                        return WalkState::Quit;
                    }
                    let Ok(e) = res else { return WalkState::Continue };
                    if e.depth() == 0 {
                        return WalkState::Continue;
                    }
                    let path = e.path();
                    let n = e.file_name().to_string_lossy().to_lowercase();
                    // Name-Treffer zuerst (billig), sonst bei Dateien im Inhalt suchen
                    let extra = if terms.iter().all(|t| n.contains(t.as_str())) {
                        path.parent()
                            .and_then(|p| p.strip_prefix(root).ok())
                            .filter(|p| !p.as_os_str().is_empty())
                            .map(|p| format!("in {}", p.display()))
                            .unwrap_or_default()
                    } else if e.file_type().is_some_and(|t| t.is_file()) {
                        match grep(path, &terms) {
                            Some(s) => s,
                            None => return WalkState::Continue,
                        }
                    } else {
                        return WalkState::Continue;
                    };
                    let mut en = Entry::from_path(path.to_path_buf());
                    en.extra = Some(extra).filter(|s| !s.is_empty());
                    if tx.send(en).is_err() || hits.fetch_add(1, Relaxed) + 1 >= MAX_HITS {
                        return WalkState::Quit;
                    }
                    ctx.request_repaint();
                    WalkState::Continue
                })
            });
        d2.store(true, Relaxed);
        ctx.request_repaint();
    });
    Search { rx, cancel, done }
}

/// Treffer im Inhalt (alle Begriffe müssen vorkommen); liefert die Fundstelle.
fn grep(path: &Path, terms: &[String]) -> Option<String> {
    if !docs::is_document(path) {
        return grep_plain(path, terms);
    }
    grep_text(&docs::text_of(path)?, terms)
}

fn grep_text(text: &str, terms: &[String]) -> Option<String> {
    let first = terms.first()?;
    let lower = text.to_lowercase();
    if !terms.iter().all(|t| lower.contains(t.as_str())) {
        return None;
    }
    let (n, line) = text.lines().enumerate().find(|(_, l)| l.to_lowercase().contains(first.as_str()))?;
    let line: String = line.trim().chars().take(140).collect();
    Some(format!("Z. {}: {line}", n + 1))
}

/// Klartext zeilenweise durchsuchen: wenig Speicher pro Thread, Abbruch sobald alles gefunden ist.
// shortcut: Zeilen über 64 KB werden in Stücken gelesen; ein Begriff genau auf der Stückgrenze wird dann übersehen
fn grep_plain(path: &Path, terms: &[String]) -> Option<String> {
    const MAX_FILE: u64 = 256 << 20;
    let first = terms.first()?;
    let f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len == 0 || len > MAX_FILE {
        return None;
    }
    let mut r = BufReader::with_capacity(64 << 10, f);
    let head = r.fill_buf().ok()?;
    if head.starts_with(&[0xFF, 0xFE]) {
        // UTF-16: selten, über den Gesamt-Leser (bis 32 MB)
        return grep_text(&docs::text_of(path)?, terms);
    }
    if head[..head.len().min(8192)].contains(&0) {
        return None; // Binärdatei
    }
    let mut found = vec![false; terms.len()];
    let mut hit: Option<(usize, String)> = None;
    let mut line = Vec::new();
    for n in 1.. {
        line.clear();
        if (&mut r).take(64 << 10).read_until(b'\n', &mut line).ok()? == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let low = text.to_lowercase();
        for (f, t) in found.iter_mut().zip(terms) {
            *f |= low.contains(t.as_str());
        }
        if hit.is_none() && low.contains(first.as_str()) {
            hit = Some((n, text.trim().chars().take(140).collect()));
        }
        if hit.is_some() && found.iter().all(|f| *f) {
            break;
        }
    }
    let (n, l) = hit.filter(|_| found.iter().all(|f| *f))?;
    Some(format!("Z. {n}: {l}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_streaming_matches_all_terms() {
        let d = std::env::temp_dir().join(format!("patina-grep-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("a.txt");
        std::fs::write(&p, "erste Zeile\nRechnung Nr. 5\nBetrag 2026\n").unwrap();
        let t = |q: &str| q.split_whitespace().map(str::to_lowercase).collect::<Vec<_>>();
        assert_eq!(grep(&p, &t("rechnung 2026")).as_deref(), Some("Z. 2: Rechnung Nr. 5"));
        assert_eq!(grep(&p, &t("rechnung fehlt")), None);
        std::fs::write(d.join("b.bin"), b"ab\0cd rechnung").unwrap();
        assert_eq!(grep(&d.join("b.bin"), &t("rechnung")), None);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
