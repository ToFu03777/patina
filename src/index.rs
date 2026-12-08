//! Suchindex: Namen und Textinhalte aller Dateien unter ~ (ohne versteckte und übersprungene Ordner).
//! Ein Hintergrund-Thread mit niedriger Priorität gleicht ihn regelmäßig ab; Inhalte werden nur für
//! neue oder geänderte Dateien (anderes mtime/Größe) neu gelesen. Gespeichert in ~/.cache/patina/index.
use crate::{docs, search};
use ignore::{WalkBuilder, WalkState};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Write},
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc, Mutex, RwLock,
    },
    thread,
    time::{Duration, UNIX_EPOCH},
};

/// Klartext-Dateien größer als das werden nur mit Namen erfasst
const MAX_FILE: u64 = 4 << 20;
/// pro Datei höchstens so viel Text im Index
// shortcut: längere Texte werden abgeschnitten; Treffer weiter hinten findet nur die Live-Suche (Index aus)
const MAX_TEXT: usize = 1 << 20;
// shortcut: Abgleich alle 3 Minuten statt inotify; Dateien, die seitdem neu sind, fehlen bis zum nächsten Lauf
const RESCAN: Duration = Duration::from_secs(180);

pub struct Item {
    pub path: PathBuf,
    /// Name in Kleinbuchstaben
    pub name: String,
    mtime: u64,
    size: u64,
    /// Inhalt in Kleinbuchstaben (nur Text und Dokumente)
    pub text: Option<Arc<str>>,
}

pub struct Index {
    pub root: PathBuf,
    pub items: Vec<Item>,
}

impl Index {
    /// Liegt `dir` im erfassten Bereich (unter ~, nicht in versteckten oder übersprungenen Ordnern)?
    pub fn covers(&self, dir: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let same_fs = |p: &Path| fs::metadata(p).map(|m| m.dev());
        same_fs(dir).is_ok_and(|d| same_fs(&self.root).is_ok_and(|r| r == d)) // andere Laufwerke: live suchen
            && dir.strip_prefix(&self.root).is_ok_and(|rel| {
            rel.iter().all(|c| !c.as_bytes().starts_with(b".") && !search::SKIP.contains(&c.to_str().unwrap_or("")))
        })
    }
}

/// Aktueller Stand für Suchen; None, solange (noch) kein Index da oder er abgeschaltet ist
pub type Shared = Arc<RwLock<Option<Arc<Index>>>>;

pub fn spawn(enabled: Arc<AtomicBool>) -> Shared {
    let shared: Shared = Arc::default();
    let out = shared.clone();
    thread::spawn(move || {
        // niedrigste CPU-Priorität für diesen Thread (unter Linux gilt nice pro Thread)
        unsafe { libc::setpriority(libc::PRIO_PROCESS, libc::gettid() as libc::id_t, 19) };
        let Some(root) = dirs::home_dir() else { return };
        let dir = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("patina");
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("index");
        let mut cur: Option<Arc<Index>> = None;
        loop {
            if enabled.load(Relaxed) {
                if cur.is_none() {
                    cur = load(&file).ok().filter(|i| i.root == root).map(Arc::new);
                    *shared.write().unwrap() = cur.clone();
                }
                let next = Arc::new(scan(&root, cur.as_deref(), &enabled));
                if enabled.load(Relaxed) {
                    let _ = save(&file, &next);
                    *shared.write().unwrap() = Some(next.clone());
                    cur = Some(next);
                }
            } else if cur.take().is_some() || file.exists() {
                *shared.write().unwrap() = None;
                let _ = fs::remove_file(&file); // abgeschaltet: gespeicherte Inhalte nicht liegen lassen
            }
            thread::sleep(RESCAN);
        }
    });
    out
}

fn scan(root: &Path, old: Option<&Index>, enabled: &AtomicBool) -> Index {
    let prev: HashMap<&Path, &Item> = old.map(|o| o.items.iter().map(|i| (i.path.as_path(), i)).collect()).unwrap_or_default();
    let items = Mutex::new(Vec::new());
    WalkBuilder::new(root)
        .hidden(true)
        .ignore(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .parents(false)
        .threads(2)
        .same_file_system(true) // andere Laufwerke (Spiele, Sicherungen) bleiben draußen
        .filter_entry(|e| !search::SKIP.contains(&e.file_name().to_str().unwrap_or("")))
        .build_parallel()
        .run(|| {
            Box::new(|res| {
                if !enabled.load(Relaxed) {
                    return WalkState::Quit;
                }
                let Ok(e) = res else { return WalkState::Continue };
                let Ok(m) = e.metadata() else { return WalkState::Continue };
                if e.depth() == 0 {
                    return WalkState::Continue;
                }
                let mtime = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
                let path = e.into_path();
                let text = match prev.get(path.as_path()) {
                    Some(o) if o.mtime == mtime && o.size == m.len() => o.text.clone(), // Arc: kein Kopieren
                    _ if m.is_file() => content(&path, m.len()),
                    _ => None,
                };
                let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                items.lock().unwrap().push(Item { path, name, mtime, size: m.len(), text });
                WalkState::Continue
            })
        });
    Index { root: root.to_path_buf(), items: items.into_inner().unwrap() }
}

/// Inhalte nur von Dateien, die Menschen lesen und schreiben; Daten wie .xml/.json aus Programmen
/// und Spielen würden den Index aufblähen
const TEXT_EXT: &[&str] = &[
    "txt", "md", "markdown", "rst", "org", "tex", "csv", "tsv", "ini", "conf", "cfg", "toml", "yaml", "yml", "rs", "py", "js",
    "ts", "jsx", "tsx", "vue", "svelte", "html", "htm", "css", "scss", "sh", "bash", "zsh", "fish", "c", "h", "cpp", "hpp", "cc",
    "java", "kt", "go", "php", "rb", "sql", "lua", "gd", "cs", "swift", "dart", "ex", "exs", "pl", "r", "m", "eml", "vcf", "ics",
];

/// Text einer Datei in Kleinbuchstaben; None bei Binärdateien und Dateien ohne lesbaren Inhalt
fn content(p: &Path, len: u64) -> Option<Arc<str>> {
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let text = if docs::is_document(p) {
        docs::text_of(p)? // wird ohnehin zwischengespeichert
    } else {
        if len == 0 || len > MAX_FILE || !TEXT_EXT.contains(&ext.as_str()) {
            return None;
        }
        let mut buf = Vec::new();
        File::open(p).ok()?.take(MAX_FILE).read_to_end(&mut buf).ok()?;
        if buf[..buf.len().min(8192)].contains(&0) {
            return None;
        }
        String::from_utf8_lossy(&buf).into_owned()
    };
    let mut low = text.to_lowercase();
    if low.len() > MAX_TEXT {
        let mut cut = MAX_TEXT;
        while !low.is_char_boundary(cut) {
            cut -= 1;
        }
        low.truncate(cut);
    }
    Some(Arc::from(low)).filter(|t: &Arc<str>| !t.is_empty())
}

const MAGIC: &[u8; 4] = b"PIX1";

fn save(file: &Path, idx: &Index) -> io::Result<()> {
    let tmp = file.with_extension("tmp");
    let mut w = BufWriter::new(File::create(&tmp)?);
    let bytes = |w: &mut BufWriter<File>, b: &[u8]| -> io::Result<()> {
        w.write_all(&(b.len() as u32).to_le_bytes())?;
        w.write_all(b)
    };
    w.write_all(MAGIC)?;
    bytes(&mut w, idx.root.as_os_str().as_bytes())?;
    w.write_all(&(idx.items.len() as u64).to_le_bytes())?;
    for i in &idx.items {
        bytes(&mut w, i.path.as_os_str().as_bytes())?;
        w.write_all(&i.mtime.to_le_bytes())?;
        w.write_all(&i.size.to_le_bytes())?;
        match &i.text {
            Some(t) => bytes(&mut w, t.as_bytes())?,
            None => w.write_all(&u32::MAX.to_le_bytes())?,
        }
    }
    w.into_inner()?.sync_all()?;
    fs::rename(tmp, file)
}

fn load(file: &Path) -> io::Result<Index> {
    let mut r = BufReader::new(File::open(file)?);
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "index");
    let mut u32b = [0u8; 4];
    let mut u64b = [0u8; 8];
    r.read_exact(&mut u32b)?;
    if &u32b != MAGIC {
        return Err(bad());
    }
    let mut bytes = |r: &mut BufReader<File>| -> io::Result<Option<Vec<u8>>> {
        r.read_exact(&mut u32b)?;
        let n = u32::from_le_bytes(u32b);
        if n == u32::MAX {
            return Ok(None);
        }
        let mut v = vec![0; n as usize];
        r.read_exact(&mut v)?;
        Ok(Some(v))
    };
    let root = PathBuf::from(std::ffi::OsString::from_vec(bytes(&mut r)?.ok_or_else(bad)?));
    r.read_exact(&mut u64b)?;
    let n = u64::from_le_bytes(u64b) as usize;
    let mut items = Vec::with_capacity(n.min(10_000_000));
    for _ in 0..n {
        let path = PathBuf::from(std::ffi::OsString::from_vec(bytes(&mut r)?.ok_or_else(bad)?));
        r.read_exact(&mut u64b)?;
        let mtime = u64::from_le_bytes(u64b);
        r.read_exact(&mut u64b)?;
        let size = u64::from_le_bytes(u64b);
        let text = bytes(&mut r)?.map(|b| String::from_utf8(b).map_err(|_| bad())).transpose()?.map(Arc::from);
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        items.push(Item { path, name, mtime, size, text });
    }
    Ok(Index { root, items })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_reuses_and_roundtrips() {
        let d = std::env::temp_dir().join(format!("patina-index-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("sub")).unwrap();
        fs::create_dir_all(d.join(".hidden")).unwrap();
        fs::write(d.join("sub/Rechnung.txt"), "Betrag 42 EUR").unwrap();
        fs::write(d.join(".hidden/geheim.txt"), "nicht erfassen").unwrap();
        fs::write(d.join("bin.dat"), b"a\0b").unwrap();
        let on = AtomicBool::new(true);
        let idx = scan(&d, None, &on);
        let find = |i: &Index, n: &str| i.items.iter().find(|x| x.name == n).map(|x| x.text.clone());
        assert_eq!(find(&idx, "rechnung.txt"), Some(Some("betrag 42 eur".into())));
        assert_eq!(find(&idx, "bin.dat"), Some(None));
        assert_eq!(find(&idx, "geheim.txt"), None);
        assert!(idx.covers(&d.join("sub")) && !idx.covers(&d.join(".hidden")));
        // Suche über den Index: Inhaltstreffer mit Fundstelle, versteckte Ordner bleiben draußen
        let _g = crate::i18n::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set("de");
        let idx = Arc::new(idx);
        let s = search::start(d.clone(), "betrag", false, Some(idx.clone()), eframe::egui::Context::default());
        while !s.done() {
            thread::sleep(Duration::from_millis(5));
        }
        let hits: Vec<_> = s.rx.try_iter().map(|e| (e.path, e.extra)).collect();
        assert_eq!(hits, [(d.join("sub/Rechnung.txt"), Some("Z. 1: Betrag 42 EUR".into()))]);
        let f = d.join("idx");
        save(&f, &idx).unwrap();
        let back = load(&f).unwrap();
        assert_eq!(back.items.len(), idx.items.len());
        assert_eq!(find(&back, "rechnung.txt"), Some(Some("betrag 42 eur".into())));
        fs::remove_dir_all(&d).unwrap();
    }
}
