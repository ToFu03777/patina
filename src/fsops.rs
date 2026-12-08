//! Dateisystem-Operationen: Auflisten, Kopieren/Verschieben, Packen/Entpacken, Regeln.
use crate::store::{expand, Action, Rule, Tag};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    time::{Duration, Instant, SystemTime},
};

/// Externes Werkzeug mit Zeitlimit ausführen (Ausgabe geht in Dateien, nicht in Pipes).
pub fn run_timeout(cmd: &mut Command, secs: u64) -> io::Result<()> {
    let mut ch = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    let t = Instant::now();
    loop {
        if let Some(s) = ch.try_wait()? {
            return if s.success() { Ok(()) } else { Err(io::Error::other(format!("Exit {s}"))) };
        }
        if t.elapsed() > Duration::from_secs(secs) {
            let _ = ch.kill();
            let _ = ch.wait();
            return Err(io::Error::new(io::ErrorKind::TimedOut, tr!("Zeitüberschreitung", "timed out")));
        }
        thread::sleep(Duration::from_millis(15));
    }
}

/// Werkzeug mit Zeitlimit ausführen und stdout zurückgeben; Fehler = letzte stderr-Zeile.
pub fn run_output(cmd: &mut Command, secs: u64) -> Result<String, String> {
    use std::io::Read;
    let name = cmd.get_program().to_string_lossy().into_owned();
    let mut ch = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            trf!("{name} ist nicht installiert", "{name} is not installed")
        } else {
            format!("{name}: {e}")
        }
    })?;
    // Pipes in eigenen Threads leeren, sonst blockiert das Programm bei voller Pipe
    let read = |r: Box<dyn Read + Send>| {
        thread::spawn(move || {
            let mut b = Vec::new();
            let _ = r.take(16 << 20).read_to_end(&mut b);
            String::from_utf8_lossy(&b).into_owned()
        })
    };
    let (out, err) = (read(Box::new(ch.stdout.take().unwrap())), read(Box::new(ch.stderr.take().unwrap())));
    let t = Instant::now();
    let status = loop {
        match ch.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if t.elapsed() > Duration::from_secs(secs) => {
                let _ = ch.kill();
                let _ = ch.wait();
                return Err(trf!("{name}: Zeitüberschreitung", "{name}: timed out"));
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("{name}: {e}")),
        }
    };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    if status.success() {
        Ok(out)
    } else {
        Err(err.trim().lines().last().map_or(format!("{name}: {status}"), str::to_string))
    }
}

fn in_path(prog: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(prog).is_file()))
}

/// Externes Werkzeug für nicht vertrauenswürdige Dateien (PDF, Video, Archive) abgeschirmt starten:
/// mit bubblewrap ohne Netz, ohne Sockets aus /run, System schreibgeschützt; schreibbar ist nur `writable`.
/// Fehlt bwrap oder ist es nicht nutzbar, läuft das Werkzeug normal.
pub fn sandboxed(prog: &str, input: &Path, writable: &Path) -> Command {
    static USABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let usable = *USABLE.get_or_init(|| {
        Command::new("bwrap")
            .args(["--ro-bind", "/", "/", "--unshare-all", "--die-with-parent", "--", "true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    });
    // fehlt das Werkzeug selbst, soll der Aufrufer "nicht installiert" (NotFound) sehen, nicht einen bwrap-Fehler
    if !usable || !in_path(prog) {
        return Command::new(prog);
    }
    let mut c = Command::new("bwrap");
    c.args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/run"])
        .args(["--unshare-all", "--die-with-parent", "--new-session"])
        .arg("--ro-bind").arg(input).arg(input)
        .arg("--bind").arg(writable).arg(writable)
        .arg("--")
        .arg(prog);
    c
}

/// bsdtar (libarchive) ausführen; Fehlermeldung aus stderr übernehmen.
fn bsdtar(mut c: Command) -> io::Result<()> {
    let o = c.stdin(Stdio::null()).output().map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            io::Error::other(tr!("bsdtar ist nicht installiert (Paket libarchive)", "bsdtar is not installed (package libarchive)"))
        } else {
            e
        }
    })?;
    if o.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&o.stderr);
    Err(io::Error::other(err.trim().lines().last().unwrap_or("bsdtar-Fehler").to_string()))
}

#[derive(Clone)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub lname: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Zusatztext (Suchtreffer: Fundstelle bzw. Ordner)
    pub extra: Option<String>,
}

impl Entry {
    pub fn from_path(path: PathBuf) -> Entry {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let m = fs::metadata(&path).or_else(|_| fs::symlink_metadata(&path)).ok();
        Entry {
            lname: name.to_lowercase(),
            name,
            is_dir: m.as_ref().is_some_and(|m| m.is_dir()),
            size: m.as_ref().map_or(0, |m| m.len()),
            modified: m.and_then(|m| m.modified().ok()),
            extra: None,
            path,
        }
    }
    pub fn ext(&self) -> &str {
        if self.is_dir {
            return "";
        }
        self.lname.rsplit_once('.').map_or("", |(_, e)| e)
    }
}

pub fn list_dir(dir: &Path, hidden: bool) -> io::Result<Vec<Entry>> {
    let mut v = Vec::new();
    for e in fs::read_dir(dir)?.flatten() {
        if !hidden && e.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        v.push(Entry::from_path(e.path()));
    }
    Ok(v)
}

/// Ergebnis einer Hintergrund-Operation
#[derive(Default)]
pub struct Done {
    pub msg: String,
    pub moved: Vec<(PathBuf, PathBuf)>,
    pub removed: Vec<PathBuf>,
    pub undo: Option<Undo>,
}

/// Was sich mit Strg+Z zurücknehmen lässt
pub enum Undo {
    /// verschoben oder umbenannt: (vorher, nachher)
    Moved(Vec<(PathBuf, PathBuf)>),
    /// neu angelegt (Kopien, neue Ordner) → zurück heißt: in den Papierkorb
    Created(Vec<PathBuf>),
    /// in den Papierkorb gelegt (ursprüngliche Pfade)
    Trashed(Vec<PathBuf>),
}

/// Fortschritt einer laufenden Kopie; `cancel` bricht nach der aktuellen Datei ab.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    /// 0 = unbekannt (Verschieben)
    pub total: AtomicU64,
    pub cancel: AtomicBool,
}

/// Was beim Einfügen mit Namen passiert, die es im Ziel schon gibt
#[derive(Clone, Copy, PartialEq)]
pub enum OnConflict {
    /// "datei (2).txt"
    Rename,
    /// Vorhandenes in den Papierkorb, dann einfügen
    Replace,
    Skip,
}

fn size_of(p: &Path) -> u64 {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => fs::read_dir(p).into_iter().flatten().flatten().map(|e| size_of(&e.path())).sum(),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

fn summary(n: usize, verb: &str, errs: &[String]) -> String {
    match errs.first() {
        None => trf!("{n} Element(e) {verb}", "{n} item(s) {verb}"),
        Some(e) => trf!("⚠ {n} {verb}, {} Fehler – {e}", "⚠ {n} {verb}, {} errors – {e}", errs.len()),
    }
}

/// Freier Name im Zielordner: "datei (2).txt"
pub fn unique_dest(dir: &Path, name: &OsStr) -> PathBuf {
    let p = dir.join(name);
    if p.symlink_metadata().is_err() {
        return p;
    }
    let path = Path::new(name);
    let stem = path.file_stem().unwrap_or(name).to_string_lossy();
    let ext = path.extension().map(|e| e.to_string_lossy());
    (2..)
        .map(|i| match &ext {
            Some(e) => dir.join(format!("{stem} ({i}).{e}")),
            None => dir.join(format!("{stem} ({i})")),
        })
        .find(|c| c.symlink_metadata().is_err())
        .expect("unendlicher Iterator")
}

// shortcut: Fortschritt/Abbruch nur zwischen Dateien (fs::copy bleibt schnell, Reflinks auf btrfs); bei Bedarf blockweise kopieren
pub fn copy_recursive(src: &Path, dst: &Path, pr: &Progress) -> io::Result<()> {
    if pr.cancel.load(Relaxed) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, tr!("abgebrochen", "cancelled")));
    }
    let m = fs::symlink_metadata(src)?;
    if m.file_type().is_symlink() {
        copy_link(src, dst)
    } else if m.is_dir() {
        fs::create_dir(dst)?;
        for e in fs::read_dir(src)? {
            let e = e?;
            copy_recursive(&e.path(), &dst.join(e.file_name()), pr)?;
        }
        Ok(())
    } else {
        let n = fs::copy(src, dst)?;
        pr.done.fetch_add(n, Relaxed);
        // Änderungszeit mitnehmen wie cp -p/Dolphin; sonst sieht jede Kopie "neuer" aus (Ordnervergleich)
        if let Ok(t) = m.modified() {
            let _ = File::options().write(true).open(dst).and_then(|f| f.set_modified(t));
        }
        Ok(())
    }
}

#[cfg(unix)]
fn copy_link(src: &Path, dst: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(src)?, dst)
}
#[cfg(not(unix))]
fn copy_link(src: &Path, dst: &Path) -> io::Result<()> {
    fs::copy(src, dst).map(|_| ())
}

pub fn move_path(src: &Path, dst: &Path, pr: &Progress) -> io::Result<()> {
    match fs::rename(src, dst) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            copy_recursive(src, dst, pr)?;
            if fs::symlink_metadata(src)?.is_dir() {
                fs::remove_dir_all(src)
            } else {
                fs::remove_file(src)
            }
        }
        r => r,
    }
}

pub fn paste(srcs: Vec<PathBuf>, dir: PathBuf, cut: bool, mode: OnConflict, pr: &Progress) -> Done {
    let mut d = Done::default();
    let mut errs = Vec::new();
    let (mut n, mut skipped) = (0, 0);
    let mut created = Vec::new();
    if !cut {
        pr.total.store(srcs.iter().map(|s| size_of(s)).sum(), Relaxed);
    }
    for s in &srcs {
        let Some(name) = s.file_name() else { continue };
        let same = s.parent() == Some(dir.as_path());
        if cut && same {
            continue; // in denselben Ordner verschieben = nichts tun
        }
        if dir.starts_with(s) {
            errs.push(trf!("{}: Ziel liegt im Quellordner", "{}: target is inside the source folder", name.to_string_lossy()));
            continue;
        }
        let mut dst = dir.join(name);
        if dst.symlink_metadata().is_ok() {
            match mode {
                // Kopie in denselben Ordner bekommt immer einen neuen Namen
                _ if same => dst = unique_dest(&dir, name),
                OnConflict::Rename => dst = unique_dest(&dir, name),
                OnConflict::Skip => {
                    skipped += 1;
                    continue;
                }
                OnConflict::Replace if s.starts_with(&dst) => {
                    errs.push(trf!("{}: Quelle liegt im zu ersetzenden Ordner", "{}: source is inside the folder to be replaced", name.to_string_lossy()));
                    continue;
                }
                OnConflict::Replace => {
                    if let Err(e) = trash::delete(&dst) {
                        errs.push(format!("{}: {e}", name.to_string_lossy()));
                        continue;
                    }
                }
            }
        }
        let r = if cut { move_path(s, &dst, pr) } else { copy_recursive(s, &dst, pr) };
        match r {
            Ok(()) => {
                n += 1;
                if cut {
                    d.moved.push((s.clone(), dst));
                } else {
                    created.push(dst);
                }
            }
            Err(_) if pr.cancel.load(Relaxed) => {
                // halbe Kopie wegräumen; `dst` war frei, gehört also uns (die Quelle bleibt unberührt)
                let _ = if dst.is_dir() { fs::remove_dir_all(&dst) } else { fs::remove_file(&dst) };
                errs.push(tr!("abgebrochen", "cancelled").into());
                break;
            }
            Err(e) => errs.push(format!("{}: {e}", name.to_string_lossy())),
        }
    }
    d.msg = summary(n, if cut { tr!("verschoben", "moved") } else { tr!("kopiert", "copied") }, &errs);
    if skipped > 0 {
        d.msg += &trf!(", {skipped} übersprungen", ", {skipped} skipped");
    }
    d.undo = Some(if cut { Undo::Moved(d.moved.clone()) } else { Undo::Created(created) });
    d
}

/// Programm losgelöst starten: nativ unter Wayland (Patina selbst läuft unter XWayland),
/// ohne Zombie-Prozess (ein Thread wartet auf das Ende).
pub fn spawn_detached(c: &mut Command) -> io::Result<()> {
    if let Some(w) = std::env::var_os("PATINA_WAYLAND_DISPLAY") {
        c.env("WAYLAND_DISPLAY", w);
    }
    let mut ch = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    thread::spawn(move || ch.wait());
    Ok(())
}

/// Datei mit dem Standardprogramm öffnen (xdg-open & Co.)
pub fn open_path(p: &Path) -> io::Result<()> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, tr!("kein Programm zum Öffnen gefunden (xdg-open)", "no program found to open it (xdg-open)"));
    for mut c in open::commands(p) {
        match spawn_detached(&mut c) {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Öffnet ein Terminal in `dir`; ist `run` nicht leer, läuft darin dieser Befehl.
pub fn terminal(dir: &Path, run: &[&OsStr], preferred: &str) -> Result<(), String> {
    // (Programm, Schalter vor dem Befehl); Einstellung, dann $TERMINAL haben Vorrang
    const KNOWN: &[(&str, &str)] = &[
        ("konsole", "-e"), ("gnome-terminal", "--"), ("kgx", "--"), ("xfce4-terminal", "-x"),
        ("alacritty", "-e"), ("kitty", ""), ("foot", ""), ("wezterm", "start --"), ("xterm", "-e"),
    ];
    let env = std::env::var("TERMINAL").ok();
    let own: Vec<&str> = [preferred, env.as_deref().unwrap_or("")].into_iter().map(str::trim).filter(|t| !t.is_empty()).collect();
    // bekannte Terminals behalten ihren Schalter, unbekannte bekommen -e
    let flag = |t: &str| KNOWN.iter().find(|(k, _)| *k == t).map_or("-e", |(_, f)| f);
    let cands = own.into_iter().map(|t| (t, flag(t))).chain(KNOWN.iter().copied());
    for (bin, flag) in cands {
        let mut c = Command::new(bin);
        c.current_dir(dir);
        if bin == "konsole" {
            c.arg("--workdir").arg(dir);
        }
        if !run.is_empty() {
            c.args(flag.split_whitespace()).args(run);
        }
        if std::env::var_os("SUDO_EDITOR").or(std::env::var_os("VISUAL")).or(std::env::var_os("EDITOR")).is_none() {
            c.env("SUDO_EDITOR", "nano"); // sudo nimmt sonst vi, das hier oft fehlt
        }
        match spawn_detached(&mut c) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{bin}: {e}")),
        }
    }
    Err(tr!("Kein Terminal gefunden (TERMINAL setzen)", "No terminal found (set TERMINAL)").into())
}

/// Endgültig löschen (ohne Papierkorb). Symlinks werden entfernt, nicht ihr Ziel.
pub fn delete(paths: Vec<PathBuf>) -> Done {
    let mut removed = vec![];
    for p in paths {
        let dir = p.symlink_metadata().is_ok_and(|m| m.is_dir());
        let r = if dir { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
        if let Err(e) = r {
            let msg = trf!("⚠ {}: {e} ({} gelöscht)", "⚠ {}: {e} ({} deleted)", p.display(), removed.len());
            return Done { msg, removed, ..Done::default() };
        }
        // im Papierkorb auch die zugehörige .trashinfo entfernen
        if let (Some(t), Some(n)) = (trash_dir(), p.file_name()) {
            if p.parent() == Some(t.as_path()) {
                let mut info = n.to_os_string();
                info.push(".trashinfo");
                let _ = fs::remove_file(t.with_file_name("info").join(info));
            }
        }
        removed.push(p);
    }
    Done { msg: trf!("{} Element(e) endgültig gelöscht", "{} item(s) permanently deleted", removed.len()), removed, ..Done::default() }
}

pub fn trash(paths: Vec<PathBuf>) -> Done {
    match trash::delete_all(&paths) {
        Ok(()) => Done {
            msg: trf!("{} Element(e) in den Papierkorb", "{} item(s) moved to trash", paths.len()),
            undo: Some(Undo::Trashed(paths.clone())),
            removed: paths,
            ..Done::default()
        },
        Err(e) => Done { msg: format!("⚠ Papierkorb: {e}"), ..Done::default() },
    }
}

/// Ordner mit den Dateien im Papierkorb des Nutzers (~/.local/share/Trash/files)
pub fn trash_dir() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("Trash").join("files"))
}

/// Papierkorb-Einträge an ihren alten Ort zurücklegen; `pick` wählt aus der Liste aller Einträge.
fn restore_where(pick: impl Fn(&trash::TrashItem) -> bool) -> Result<usize, String> {
    let items: Vec<_> = trash::os_limited::list().map_err(|e| e.to_string())?.into_iter().filter(|i| pick(i)).collect();
    let n = items.len();
    trash::os_limited::restore_all(items).map_err(|e| match e {
        trash::Error::RestoreCollision { path, .. } => trf!("„{}“ existiert schon", "“{}” already exists", path.display()),
        e => e.to_string(),
    })?;
    Ok(n)
}

/// Ausgewählte Dateien aus dem Papierkorb-Ordner wiederherstellen
pub fn restore(paths: Vec<PathBuf>) -> Done {
    let names: Vec<_> = paths.iter().filter_map(|p| p.file_name()).collect();
    // die .trashinfo heißt wie die Datei plus ".trashinfo"
    let r = restore_where(|i| Path::new(&i.id).file_stem().is_some_and(|s| names.contains(&s)));
    match r {
        Ok(n) => Done { msg: format!("{n} Element(e) wiederhergestellt"), ..Done::default() },
        Err(e) => Done { msg: format!("⚠ Wiederherstellen: {e}"), ..Done::default() },
    }
}

/// Letzte Aktion zurücknehmen
pub fn undo(u: Undo) -> Done {
    let pr = Progress::default();
    let mut d = Done::default();
    match u {
        Undo::Moved(v) => {
            let mut errs = vec![];
            for (a, b) in v.into_iter().rev() {
                let r = if a.symlink_metadata().is_ok() {
                    Err(io::Error::other(trf!("{} existiert schon", "{} already exists", a.display())))
                } else {
                    move_path(&b, &a, &pr)
                };
                match r {
                    Ok(()) => d.moved.push((b, a)),
                    Err(e) => errs.push(e.to_string()),
                }
            }
            d.msg = summary(d.moved.len(), tr!("zurückverschoben", "moved back"), &errs);
        }
        Undo::Created(v) => {
            d = trash(v);
            d.undo = None;
            d.msg = trf!("Rückgängig: {}", "Undone: {}", d.msg);
        }
        Undo::Trashed(v) => {
            // je Pfad nur den zuletzt gelöschten Eintrag (gleichnamige ältere bleiben im Papierkorb)
            let all = trash::os_limited::list().unwrap_or_default();
            let latest: Vec<OsString> = v
                .iter()
                .filter_map(|p| all.iter().filter(|i| &i.original_path() == p).max_by_key(|i| i.time_deleted))
                .map(|i| i.id.clone())
                .collect();
            d.msg = match restore_where(|i| latest.contains(&i.id)) {
                Ok(n) => format!("{n} Element(e) wiederhergestellt"),
                Err(e) => format!("⚠ Wiederherstellen: {e}"),
            };
        }
    }
    d
}

// ---------- Zuletzt benutzt, eigene Aktionen ----------

/// "%C3%A4" → "ä" (für file://-Adressen)
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        match (b[i], b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Zuletzt benutzte Dateien und Ordner aus ~/.local/share/recently-used.xbel (KDE- und GTK-Programme), neueste zuerst
pub fn recent() -> Vec<Entry> {
    let Some(f) = dirs::data_dir().map(|d| d.join("recently-used.xbel")) else { return vec![] };
    let xml = fs::read_to_string(f).unwrap_or_default();
    let attr = |tag: &str, name: &str| {
        let k = format!(" {name}=\"");
        tag.find(&k).and_then(|i| tag[i + k.len()..].split('"').next()).map(str::to_string)
    };
    let mut v: Vec<(String, PathBuf)> = xml
        .split("<bookmark ")
        .skip(1)
        .filter_map(|t| {
            let tag = format!(" {}", t.split('>').next()?); // " href=" findet so auch das erste Attribut
            let path = attr(&tag, "href")?.strip_prefix("file://").map(percent_decode)?;
            Some((attr(&tag, "modified").unwrap_or_default(), PathBuf::from(path.replace("&amp;", "&"))))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0)); // ISO-Zeitstempel sortieren sich als Text richtig
    let mut seen = std::collections::HashSet::new();
    v.into_iter().filter(|(_, p)| seen.insert(p.clone()) && p.exists()).take(200).map(|(_, p)| Entry::from_path(p)).collect()
}

/// Eigene Aktion starten: `sh -c BEFEHL patina DATEIEN…`, %f steht für die Dateien
pub fn run_action(command: &str, dir: &Path, files: &[PathBuf]) -> io::Result<()> {
    let mut c = Command::new("sh");
    c.arg("-c").arg(command.replace("%f", "\"$@\"")).arg("patina").args(files).current_dir(dir);
    spawn_detached(&mut c)
}

// ---------- Eigenschaften, Prüfsumme, Duplikate, Git ----------

/// Größe und Dateianzahl eines Ordners samt Größe jedes direkten Eintrags (absteigend)
pub fn usage(dir: &Path) -> (u64, u64, Vec<(String, u64)>) {
    fn walk(p: &Path, files: &mut u64) -> u64 {
        match fs::symlink_metadata(p) {
            Ok(m) if m.is_dir() => fs::read_dir(p).into_iter().flatten().flatten().map(|e| walk(&e.path(), files)).sum(),
            Ok(m) => {
                *files += 1;
                m.len()
            }
            Err(_) => 0,
        }
    }
    let mut files = 0;
    let mut parts: Vec<(String, u64)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), walk(&e.path(), &mut files)))
        .collect();
    parts.sort_by(|a, b| b.1.cmp(&a.1));
    (parts.iter().map(|p| p.1).sum(), files, parts)
}

/// Name zu einer Benutzer- bzw. Gruppennummer aus /etc/passwd bzw. /etc/group, sonst die Nummer
fn id_name(file: &str, id: u32) -> String {
    let t = fs::read_to_string(file).unwrap_or_default();
    t.lines()
        .map(|l| l.split(':').collect::<Vec<_>>())
        .find(|f| f.len() > 2 && f[2] == id.to_string())
        .map_or(id.to_string(), |f| f[0].to_string())
}
pub fn user_name(uid: u32) -> String {
    id_name("/etc/passwd", uid)
}
pub fn group_name(gid: u32) -> String {
    id_name("/etc/group", gid)
}

pub fn sha256(p: &Path) -> Result<String, String> {
    let out = run_output(Command::new("sha256sum").arg("--").arg(p), 600)?;
    out.split_whitespace().next().map(str::to_string).ok_or_else(|| tr!("sha256sum: keine Ausgabe", "sha256sum: no output").into())
}

/// Gruppen gleicher Dateien unter `dir` (gleiche Größe, dann gleicher Inhalt); leere Dateien zählen nicht
/// Belegter Platz je Eintrag von `dir` (rekursiv, nur dieses Laufwerk, auch versteckte), größte zuerst.
/// (Pfad, Bytes auf der Platte, ist Ordner)
// shortcut: Hardlinks zählen mehrfach (wie `du -l`); für die Frage "was ist groß" reicht das
pub fn disk_usage(dir: &Path, cancel: &AtomicBool) -> Vec<(PathBuf, u64, bool)> {
    use std::{collections::HashMap, os::unix::fs::MetadataExt, sync::Mutex};
    let totals: Mutex<HashMap<PathBuf, u64>> = Mutex::default();
    /// Summen pro Walker-Thread, beim Ende des Threads zusammengeführt (kein Lock pro Datei)
    struct Local<'a>(HashMap<PathBuf, u64>, &'a Mutex<HashMap<PathBuf, u64>>);
    impl Drop for Local<'_> {
        fn drop(&mut self) {
            let mut t = self.1.lock().unwrap();
            for (k, v) in self.0.drain() {
                *t.entry(k).or_default() += v;
            }
        }
    }
    ignore::WalkBuilder::new(dir)
        .standard_filters(false)
        .same_file_system(true)
        .build_parallel()
        .run(|| {
            let mut local = Local(HashMap::new(), &totals);
            Box::new(move |res| {
                if cancel.load(Relaxed) {
                    return ignore::WalkState::Quit;
                }
                let Ok(e) = res else { return ignore::WalkState::Continue };
                let (Some(top), Ok(m)) = (e.path().strip_prefix(dir).ok().and_then(|r| r.iter().next()), e.metadata()) else {
                    return ignore::WalkState::Continue;
                };
                *local.0.entry(dir.join(top)).or_default() += m.blocks() * 512;
                ignore::WalkState::Continue
            })
        });
    let totals = totals.into_inner().unwrap();
    let mut v: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| {
            let p = e.path();
            let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
            (totals.get(&p).copied().unwrap_or(0), p, is_dir)
        })
        .map(|(n, p, d)| (p, n, d))
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v
}

pub fn duplicates(dir: &Path, hidden: bool) -> Vec<Vec<PathBuf>> {
    use std::{collections::HashMap, hash::Hasher, io::Read};
    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    for e in ignore::WalkBuilder::new(dir).hidden(!hidden).git_ignore(false).build().flatten() {
        if let Ok(m) = e.metadata() {
            if m.is_file() && m.len() > 0 {
                by_size.entry(m.len()).or_default().push(e.into_path());
            }
        }
    }
    // shortcut: SipHash-128 statt kryptografischer Prüfsumme – Kollisionen praktisch ausgeschlossen, Angreifer nicht bedacht
    let digest = |p: &Path| -> Option<u128> {
        let mut f = File::open(p).ok()?;
        let (mut a, mut b) = (std::hash::DefaultHasher::new(), std::hash::DefaultHasher::new());
        b.write_u8(1);
        let mut buf = vec![0u8; 1 << 16];
        loop {
            let n = f.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            a.write(&buf[..n]);
            b.write(&buf[..n]);
        }
        Some((a.finish() as u128) << 64 | b.finish() as u128)
    };
    let mut groups: Vec<Vec<PathBuf>> = by_size
        .into_values()
        .filter(|v| v.len() > 1)
        .flat_map(|v| {
            let mut by_hash: HashMap<u128, Vec<PathBuf>> = HashMap::new();
            for p in v {
                if let Some(h) = digest(&p) {
                    by_hash.entry(h).or_default().push(p);
                }
            }
            by_hash.into_values().filter(|g| g.len() > 1)
        })
        .collect();
    for g in &mut groups {
        g.sort();
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g[0].metadata().map_or(0, |m| m.len())));
    groups
}

/// Git-Status der Einträge in `dir` (Name → Kürzel wie "M", "?", "A"); Ordner zeigen "●", wenn darin etwas geändert ist.
/// Leer, wenn `dir` nicht in einem Git-Repository liegt.
pub fn git_status(dir: &Path) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    let Ok(top) = run_output(Command::new("git").arg("-C").arg(dir).args(["rev-parse", "--show-toplevel"]), 5) else {
        return map;
    };
    let top = PathBuf::from(top.trim());
    let Ok(out) = run_output(Command::new("git").arg("-C").arg(dir).args(["status", "--porcelain=v1", "-z", "--untracked-files=normal", "."]), 10)
    else {
        return map;
    };
    let mut it = out.split('\0');
    while let Some(rec) = it.next() {
        if rec.len() < 4 {
            continue;
        }
        let (code, path) = (rec[..2].trim().to_string(), &rec[3..]);
        if code.starts_with('R') || code.starts_with('C') {
            it.next(); // alter Name
        }
        let Ok(rel) = top.join(path).strip_prefix(dir).map(Path::to_path_buf) else { continue };
        let mut parts = rel.components();
        let Some(first) = parts.next() else { continue };
        let name = first.as_os_str().to_string_lossy().into_owned();
        let code = if code == "??" { "?".to_string() } else { code };
        // Unterordner mit Änderungen: Punkt; ganz neue Ordner meldet git als "dir/" → "?"
        let is_deeper = parts.next().is_some();
        map.insert(name, if is_deeper { "●".into() } else { code });
    }
    map
}

/// Mehrere Elemente umbenennen (vorher, nachher). Zweistufig über Zwischennamen, damit Tauschen und Ketten gehen.
pub fn rename_all(pairs: Vec<(PathBuf, PathBuf)>) -> Done {
    let mut errs = Vec::new();
    let mut parked = Vec::new();
    for (i, (a, _)) in pairs.iter().enumerate() {
        let t = a.with_file_name(format!(".patina-umbenennen-{}-{i}", std::process::id()));
        match fs::rename(a, &t) {
            Ok(()) => parked.push((i, t)),
            Err(e) => errs.push(format!("{}: {e}", a.display())),
        }
    }
    let mut moved = Vec::new();
    for (i, t) in parked {
        let (a, b) = &pairs[i];
        let r = if b.symlink_metadata().is_ok() {
            Err(io::Error::other(trf!("„{}“ existiert schon", "“{}” already exists", b.display())))
        } else {
            fs::rename(&t, b)
        };
        match r {
            Ok(()) => moved.push((a.clone(), b.clone())),
            Err(e) => {
                let _ = fs::rename(&t, a); // Zwischenname nicht liegen lassen
                errs.push(e.to_string());
            }
        }
    }
    Done { msg: summary(moved.len(), tr!("umbenannt", "renamed"), &errs), undo: Some(Undo::Moved(moved.clone())), moved, ..Done::default() }
}

/// Neuer Name beim Massen-Umbenennen: Suchen/Ersetzen im Namen ohne Endung, dann Muster mit {name} und {n}
pub fn bulk_name(old: &str, find: &str, replace: &str, pattern: &str, n: usize, width: usize) -> String {
    let (stem, ext) = match old.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, Some(e)),
        _ => (old, None),
    };
    let stem = if find.is_empty() { stem.to_string() } else { stem.replace(find, replace) };
    let pat = if pattern.trim().is_empty() { "{name}" } else { pattern };
    let base = pat.replace("{name}", &stem).replace("{n}", &format!("{n:0width$}"));
    match ext {
        Some(e) => format!("{base}.{e}"),
        None => base,
    }
}

// ---------- Archive ----------

/// Endungen, die entpackt werden können (zip/tar/tar.gz nativ, der Rest über bsdtar)
const ARCHIVES: [&str; 16] = [
    ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2", ".tbz2", ".tar.zst", ".tzst", ".tar", ".zip", ".7z", ".rar",
    ".iso", ".cab", ".jar", ".cpio",
];

pub fn is_archive(name: &str) -> bool {
    let n = name.to_lowercase();
    ARCHIVES.iter().any(|s| n.ends_with(s))
}

/// Packformate fürs Kontextmenü: (Beschriftung, Endung)
pub const PACK_FORMATS: [(&str, &str); 5] =
    [("ZIP", "zip"), ("tar.gz", "tar.gz"), ("7z", "7z"), ("tar.xz", "tar.xz"), ("tar.zst", "tar.zst")];

pub fn pack(paths: Vec<PathBuf>, dest: PathBuf, ext: &str) -> Done {
    let r = match ext {
        "zip" => pack_zip(&paths, &dest),
        "tar.gz" => pack_targz(&paths, &dest),
        _ => pack_bsdtar(&paths, &dest),
    };
    match r {
        Ok(()) => Done { msg: trf!("Archiv erstellt: {}", "Archive created: {}", dest.display()), ..Done::default() },
        Err(e) => {
            let _ = fs::remove_file(&dest); // kein halbes Archiv liegen lassen
            Done { msg: trf!("⚠ Packen fehlgeschlagen: {e}", "⚠ Packing failed: {e}"), ..Done::default() }
        }
    }
}

fn pack_zip(paths: &[PathBuf], dest: &Path) -> io::Result<()> {
    let mut zw = zip::ZipWriter::new(File::create_new(dest)?);
    for p in paths {
        let base = p.parent().unwrap_or(Path::new(""));
        add_zip(&mut zw, p, base)?;
    }
    zw.finish().map_err(io::Error::other)?;
    Ok(())
}

fn add_zip(zw: &mut zip::ZipWriter<File>, p: &Path, base: &Path) -> io::Result<()> {
    let name = p.strip_prefix(base).unwrap_or(p).to_string_lossy().replace('\\', "/");
    let m = fs::symlink_metadata(p)?;
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(m.len() >= u32::MAX as u64);
    if m.is_dir() {
        zw.add_directory(format!("{name}/"), opts).map_err(io::Error::other)?;
        for e in fs::read_dir(p)? {
            add_zip(zw, &e?.path(), base)?;
        }
    } else if m.is_file() {
        zw.start_file(name, opts).map_err(io::Error::other)?;
        io::copy(&mut File::open(p)?, zw)?;
    } // shortcut: Symlinks werden beim ZIP-Packen übersprungen
    Ok(())
}

fn pack_bsdtar(paths: &[PathBuf], dest: &Path) -> io::Result<()> {
    let mut c = Command::new("bsdtar");
    c.arg("-acf").arg(dest); // -a: Format aus der Endung (.7z, .tar.xz, …)
    for p in paths {
        let (Some(parent), Some(name)) = (p.parent(), p.file_name()) else { continue };
        let mut n = OsString::new();
        if name.to_string_lossy().starts_with('-') {
            n.push("./"); // nicht als Option deuten
        }
        n.push(name);
        c.arg("-C").arg(parent).arg(n);
    }
    bsdtar(c)
}

fn pack_targz(paths: &[PathBuf], dest: &Path) -> io::Result<()> {
    let enc = flate2::write::GzEncoder::new(File::create_new(dest)?, flate2::Compression::default());
    let mut tb = tar::Builder::new(enc);
    tb.follow_symlinks(false);
    for p in paths {
        let Some(name) = p.file_name() else { continue };
        if p.is_dir() {
            tb.append_dir_all(name, p)?;
        } else {
            tb.append_path_with_name(p, name)?;
        }
    }
    tb.into_inner()?.finish()?;
    Ok(())
}

pub fn unpack(archive: PathBuf) -> Done {
    let dir = archive.parent().unwrap_or(Path::new(".")).to_path_buf();
    let name = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let lname = name.to_lowercase();
    let cut = ARCHIVES.iter().find(|s| lname.ends_with(*s)).map_or(0, |s| s.len());
    let stem = &name[..name.len() - cut];
    let dest = unique_dest(&dir, OsStr::new(if stem.is_empty() { tr!("entpackt", "extracted") } else { stem }));
    let r = fs::create_dir(&dest).and_then(|_| extract(&archive, &dest));
    match r {
        Ok(()) => Done { msg: trf!("Entpackt nach {}", "Extracted to {}", dest.display()), ..Done::default() },
        Err(e) => {
            let _ = fs::remove_dir_all(&dest); // nur unser eben angelegter Ordner
            Done { msg: trf!("⚠ Entpacken fehlgeschlagen: {e}", "⚠ Extracting failed: {e}"), ..Done::default() }
        }
    }
}

/// Archiv nach `dest` (vorhandener, leerer Ordner) entpacken.
fn extract(archive: &Path, dest: &Path) -> io::Result<()> {
    let lname = archive.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let f = File::open(archive)?;
    if lname.ends_with(".zip") {
        // extract() verwirft Pfade mit ".." oder absolute Pfade
        zip::ZipArchive::new(f).and_then(|mut z| z.extract(dest)).map_err(io::Error::other)
    } else if lname.ends_with(".tar") {
        tar::Archive::new(f).unpack(dest)
    } else if lname.ends_with(".tar.gz") || lname.ends_with(".tgz") {
        tar::Archive::new(flate2::read::GzDecoder::new(f)).unpack(dest)
    } else {
        // bsdtar verweigert ohne -P absolute Pfade und ".."
        let mut c = sandboxed("bsdtar", archive, dest);
        c.arg("-xf").arg(archive).arg("-C").arg(dest);
        bsdtar(c)
    }
}

/// Archiv zum Ansehen in den Cache entpacken (einmal je Archivstand) und den Ordner mit dem Inhalt liefern.
/// Änderungen dort landen nicht im Archiv.
pub fn browse(archive: &Path) -> io::Result<PathBuf> {
    let base = crate::store::cache_path("archive", archive, &fs::metadata(archive)?, "d");
    let dir = base.join(archive.file_name().unwrap_or(OsStr::new("Archiv")));
    if dir.is_dir() {
        return Ok(dir);
    }
    // Ansichten, die älter als einen Tag sind, wegräumen (nur in unserem Cache-Ordner) –
    // außer darin wurde etwas geändert; die bleiben 30 Tage
    let now = SystemTime::now();
    let age = |d: u64| now - Duration::from_secs(86400 * d);
    for e in base.parent().and_then(|d| fs::read_dir(d).ok()).into_iter().flatten().flatten() {
        let Ok(m) = e.metadata() else { continue };
        let t = m.modified().unwrap_or(now);
        if t < age(30) || (t < age(1) && !changed_after(&e.path(), ctime(&m))) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
    let tmp = base.with_extension("tmp");
    let _ = fs::remove_dir_all(&tmp);
    let inner = tmp.join(dir.file_name().unwrap_or_default());
    let r = fs::create_dir_all(&inner).and_then(|_| extract(archive, &inner)).and_then(|_| fs::rename(&tmp, &base));
    if r.is_err() {
        let _ = fs::remove_dir_all(&tmp);
    }
    r.map(|_| dir)
}

/// Geöffnetes Archiv aus dem Ansichtsordner neu packen. Erst ein neues Archiv daneben bauen,
/// dann das alte in den Papierkorb und das neue an seinen Platz – geht etwas schief, bleibt das alte heil.
pub fn repack(dir: &Path, archive: &Path) -> Done {
    let fail = |m: String| Done { msg: trf!("⚠ Archiv nicht geschrieben: {m}", "⚠ Archive not written: {m}"), ..Done::default() };
    let Some(name) = archive.file_name().map(|n| n.to_string_lossy().into_owned()) else { return fail(tr!("kein Dateiname", "no file name").into()) };
    let l = name.to_lowercase();
    if [".rar", ".iso"].iter().any(|e| l.ends_with(e)) {
        return fail(tr!("dieses Format kann Patina nur lesen", "Patina can only read this format").into());
    }
    let ext = if l.ends_with(".zip") {
        "zip"
    } else if l.ends_with(".tar.gz") || l.ends_with(".tgz") {
        "tar.gz"
    } else {
        "" // bsdtar erkennt das Format an der Endung, deshalb behält der Zwischenname sie
    };
    let tmp = archive.with_file_name(format!(".patina-{}-{name}", std::process::id()));
    let paths: Vec<PathBuf> = match fs::read_dir(dir) {
        Ok(rd) => rd.flatten().map(|e| e.path()).collect(),
        Err(e) => return fail(e.to_string()),
    };
    let _ = fs::remove_file(&tmp);
    let r = match ext {
        "zip" => pack_zip(&paths, &tmp),
        "tar.gz" => pack_targz(&paths, &tmp),
        _ => pack_bsdtar(&paths, &tmp),
    };
    if let Err(e) = r.and_then(|_| trash::delete(archive).map_err(io::Error::other)) {
        let _ = fs::remove_file(&tmp);
        return fail(e.to_string());
    }
    match fs::rename(&tmp, archive) {
        Ok(()) => Done { msg: trf!("{name} gespeichert (alte Fassung liegt im Papierkorb)", "{name} saved (old version is in the trash)"), ..Done::default() },
        Err(e) => fail(trf!("{e} – das neue Archiv liegt unter {}", "{e} – the new archive is at {}", tmp.display())),
    }
}

fn ctime(m: &fs::Metadata) -> SystemTime {
    use std::os::unix::fs::MetadataExt;
    SystemTime::UNIX_EPOCH + Duration::new(m.ctime().max(0) as u64, m.ctime_nsec().clamp(0, 999_999_999) as u32)
}

/// Hat sich unter `p` (einschließlich) nach `t` etwas geändert? ctime, weil Kopien die mtime behalten.
fn changed_after(p: &Path, t: SystemTime) -> bool {
    let Ok(m) = fs::symlink_metadata(p) else { return false };
    ctime(&m) > t || (m.is_dir() && fs::read_dir(p).into_iter().flatten().flatten().any(|e| changed_after(&e.path(), t)))
}

/// Wurde in der Ansicht eines Archivs seit dem Entpacken bzw. letzten Zurückschreiben etwas geändert?
/// Das Entpacken endet mit dem Umbenennen des Cache-Ordners (`view`s Elternordner) – dessen ctime ist der Stand.
pub fn archive_changed(view: &Path, archive: &Path) -> bool {
    let Some(base) = view.parent().and_then(|b| fs::symlink_metadata(b).ok()) else { return false };
    let saved = fs::metadata(archive).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
    let since = ctime(&base).max(saved);
    fs::read_dir(view).into_iter().flatten().flatten().any(|e| changed_after(&e.path(), since))
        || fs::symlink_metadata(view).is_ok_and(|m| ctime(&m) > since)
}

// ---------- Ordner vergleichen ----------

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Side {
    NurLinks,
    NurRechts,
    LinksNeuer,
    RechtsNeuer,
    /// Datei auf der einen, Ordner auf der anderen Seite
    Verschieden,
}

#[derive(Clone, Debug)]
pub struct Diff {
    /// Pfad relativ zu beiden Ordnern
    pub rel: PathBuf,
    pub side: Side,
    pub is_dir: bool,
}

/// Unterschiede zwischen zwei Ordnern (rekursiv). Gleich = gleiche Größe und Änderungszeit (±2 s wegen FAT).
pub fn compare(a: &Path, b: &Path) -> Vec<Diff> {
    let mut out = Vec::new();
    compare_in(a, b, Path::new(""), &mut out);
    out
}

fn compare_in(a: &Path, b: &Path, rel: &Path, out: &mut Vec<Diff>) {
    let names = |d: &Path| -> std::collections::BTreeSet<OsString> {
        fs::read_dir(d.join(rel)).into_iter().flatten().flatten().map(|e| e.file_name()).collect()
    };
    let (na, nb) = (names(a), names(b));
    for n in na.union(&nb) {
        let r = rel.join(n);
        let (ma, mb) = (fs::symlink_metadata(a.join(&r)).ok(), fs::symlink_metadata(b.join(&r)).ok());
        let side = match (&ma, &mb) {
            (Some(m), None) => Some((Side::NurLinks, m.is_dir())),
            (None, Some(m)) => Some((Side::NurRechts, m.is_dir())),
            (Some(x), Some(y)) if x.is_dir() && y.is_dir() => {
                compare_in(a, b, &r, out);
                None
            }
            (Some(x), Some(y)) if x.is_dir() != y.is_dir() => Some((Side::Verschieden, false)),
            (Some(x), Some(y)) => {
                let (tx, ty) = (x.modified().ok(), y.modified().ok());
                let gap = match (tx, ty) {
                    (Some(p), Some(q)) => p.duration_since(q).or_else(|e| Ok::<_, ()>(e.duration())).unwrap_or_default(),
                    _ => Duration::ZERO,
                };
                if x.len() == y.len() && gap <= Duration::from_secs(2) {
                    None
                } else if tx >= ty {
                    Some((Side::LinksNeuer, false))
                } else {
                    Some((Side::RechtsNeuer, false))
                }
            }
            (None, None) => None,
        };
        if let Some((side, is_dir)) = side {
            out.push(Diff { rel: r, side, is_dir });
        }
    }
}

/// Abgleichen: jedes (Quelle, Ziel) kopieren; ein vorhandenes Ziel kommt vorher in den Papierkorb.
pub fn sync(pairs: Vec<(PathBuf, PathBuf)>, pr: &Progress) -> Done {
    pr.total.store(pairs.iter().map(|(s, _)| size_of(s)).sum(), Relaxed);
    let (mut n, mut errs, mut created) = (0, Vec::new(), Vec::new());
    for (s, d) in pairs {
        let name = d.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let prep = d
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|_| if d.symlink_metadata().is_ok() { trash::delete(&d).map_err(io::Error::other) } else { Ok(()) });
        if let Err(e) = prep {
            errs.push(format!("{name}: {e}"));
            continue;
        }
        match copy_recursive(&s, &d, pr) {
            Ok(()) => {
                n += 1;
                created.push(d);
            }
            Err(_) if pr.cancel.load(Relaxed) => {
                // `d` war frei (oder ist jetzt im Papierkorb), was dort liegt, ist unsere halbe Kopie
                let _ = if d.is_dir() { fs::remove_dir_all(&d) } else { fs::remove_file(&d) };
                errs.push(tr!("abgebrochen", "cancelled").into());
                break;
            }
            Err(e) => errs.push(format!("{name}: {e}")),
        }
    }
    Done { msg: summary(n, tr!("abgeglichen", "synced"), &errs), undo: Some(Undo::Created(created)), ..Done::default() }
}

// ---------- Automatisierung ----------

#[derive(Default)]
pub struct RuleOutcome {
    pub moved: Vec<(PathBuf, PathBuf)>,
    pub tagged: Vec<(PathBuf, Tag)>,
    pub copied: usize,
    pub errors: Vec<String>,
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

fn is_partial(n: &str) -> bool {
    let n = n.to_lowercase();
    [".part", ".crdownload", ".tmp", ".download", ".partial"].iter().any(|s| n.ends_with(s))
}

pub fn run_rules(rules: &[Rule]) -> RuleOutcome {
    let mut o = RuleOutcome::default();
    for r in rules.iter().filter(|r| r.enabled) {
        let src = expand(&r.source);
        let dst = expand(&r.target);
        if r.action != Action::Markieren && (r.target.trim().is_empty() || same_dir(&src, &dst)) {
            o.errors.push(trf!("{}: Zielordner fehlt oder ist gleich Quelle", "{}: target folder missing or same as source", r.name));
            continue;
        }
        let Ok(rd) = fs::read_dir(&src) else {
            o.errors.push(trf!("{}: Quellordner nicht lesbar", "{}: source folder not readable", r.name));
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name();
            let ns = name.to_string_lossy();
            let Ok(m) = e.metadata() else { continue };
            // nur fertige, sichtbare Dateien; laufende Downloads nicht anfassen
            let fresh = m.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d < Duration::from_secs(5));
            if !m.is_file() || ns.starts_with('.') || is_partial(&ns) || fresh || !r.matches(&ns) {
                continue;
            }
            let p = e.path();
            let res = match r.action {
                Action::Markieren => {
                    o.tagged.push((p, r.tag.clone()));
                    continue;
                }
                Action::Verschieben => fs::create_dir_all(&dst).and_then(|_| {
                    let t = unique_dest(&dst, &name);
                    move_path(&p, &t, &Progress::default()).map(|_| o.moved.push((p.clone(), t)))
                }),
                Action::Kopieren => {
                    let t = dst.join(&name);
                    if t.symlink_metadata().is_ok() {
                        continue; // schon kopiert – sonst entstünden bei jedem Lauf Duplikate
                    }
                    fs::create_dir_all(&dst).and_then(|_| fs::copy(&p, &t).map(|_| o.copied += 1))
                }
            };
            if let Err(err) = res {
                o.errors.push(format!("{}: {ns}: {err}", r.name));
            }
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dm-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn unique_names() {
        let d = tmp("uniq");
        fs::write(d.join("a.txt"), "x").unwrap();
        assert_eq!(unique_dest(&d, OsStr::new("a.txt")), d.join("a (2).txt"));
        assert_eq!(unique_dest(&d, OsStr::new("b.txt")), d.join("b.txt"));
    }

    #[test]
    fn paste_into_itself_is_refused() {
        let _g = crate::i18n::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set("de");
        let d = tmp("self");
        fs::create_dir(d.join("sub")).unwrap();
        let r = paste(vec![d.clone()], d.join("sub"), false, OnConflict::Rename, &Progress::default());
        assert!(r.msg.contains("Ziel liegt im Quellordner"));
    }

    #[test]
    fn helpers() {
        assert_eq!(percent_decode("/a%20b/%C3%A4"), "/a b/ä");
        assert_eq!(bulk_name("Foto.JPG", "Foto", "Urlaub", "{name} {n}", 7, 3), "Urlaub 007.JPG");
        assert_eq!(bulk_name("liesmich", "", "", "", 1, 1), "liesmich");
        assert_eq!(bulk_name(".bashrc", "bash", "zsh", "{name}", 1, 1), ".zshrc");
        let d = tmp("dups");
        fs::write(d.join("a"), "gleich").unwrap();
        fs::write(d.join("b"), "gleich").unwrap();
        fs::write(d.join("c"), "anders").unwrap();
        fs::write(d.join("e"), "").unwrap();
        assert_eq!(duplicates(&d, false), vec![vec![d.join("a"), d.join("b")]]);
        // Tauschen per Massen-Umbenennen
        let r = rename_all(vec![(d.join("a"), d.join("c")), (d.join("c"), d.join("a"))]);
        assert!(!r.msg.starts_with('⚠'), "{}", r.msg);
        assert_eq!(fs::read_to_string(d.join("a")).unwrap(), "anders");
        let (total, files, parts) = usage(&d);
        assert_eq!((total, files, parts.len()), (18, 4, 4));
    }

    #[test]
    fn paste_conflicts_and_undo() {
        let _g = crate::i18n::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set("de");
        let d = tmp("conflict");
        let (a, b) = (d.join("a"), d.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("x.txt"), "neu").unwrap();
        fs::write(b.join("x.txt"), "alt").unwrap();
        let pr = Progress::default();
        let src = vec![a.join("x.txt")];
        paste(src.clone(), b.clone(), false, OnConflict::Skip, &pr);
        assert_eq!(fs::read_to_string(b.join("x.txt")).unwrap(), "alt");
        let r = paste(src.clone(), b.clone(), false, OnConflict::Rename, &pr);
        assert_eq!(fs::read_to_string(b.join("x (2).txt")).unwrap(), "neu");
        assert_eq!(pr.total.load(Relaxed), 3);
        // Kopie zurücknehmen = Kopie in den Papierkorb
        let Some(Undo::Created(c)) = r.undo else { panic!("kein Undo") };
        assert_eq!(c, vec![b.join("x (2).txt")]);
        // Verschieben und zurück
        let r = paste(src.clone(), d.clone(), true, OnConflict::Rename, &pr);
        assert!(d.join("x.txt").exists() && !a.join("x.txt").exists());
        let u = undo(r.undo.unwrap());
        assert!(a.join("x.txt").exists() && !d.join("x.txt").exists(), "{}", u.msg);
        // Abbrechen: nichts kopiert
        pr.cancel.store(true, Relaxed);
        let r = paste(src, d.clone(), false, OnConflict::Rename, &pr);
        assert!(r.msg.contains("abgebrochen") && !d.join("x.txt").exists(), "{}", r.msg);
    }

    #[test]
    fn zip_and_targz_roundtrip() {
        let d = tmp("arch");
        fs::create_dir_all(d.join("ordner/tief")).unwrap();
        fs::write(d.join("ordner/tief/x.txt"), "hallo").unwrap();
        for (file, ext) in [("o.zip", "zip"), ("o.tar.gz", "tar.gz")] {
            let a = d.join(file);
            assert!(!pack(vec![d.join("ordner")], a.clone(), ext).msg.starts_with('⚠'));
            let r = unpack(a);
            assert!(!r.msg.starts_with('⚠'), "{}", r.msg);
        }
        assert_eq!(fs::read_to_string(d.join("o/ordner/tief/x.txt")).unwrap(), "hallo");
        assert_eq!(fs::read_to_string(d.join("o (2)/ordner/tief/x.txt")).unwrap(), "hallo");
        // Ansehen: Inhalt im Cache, Ordner heißt wie das Archiv, zweiter Aufruf nutzt ihn wieder
        let v = browse(&d.join("o.zip")).unwrap();
        assert_eq!(v.file_name().unwrap(), "o.zip");
        assert_eq!(fs::read_to_string(v.join("ordner/tief/x.txt")).unwrap(), "hallo");
        assert_eq!(browse(&d.join("o.zip")).unwrap(), v);
    }

    #[test]
    fn bsdtar_formats_roundtrip() {
        if Command::new("bsdtar").arg("--version").output().is_err() {
            return; // nicht installiert (z.B. im Build-Container)
        }
        let d = tmp("bsd");
        fs::create_dir_all(d.join("-ordner")).unwrap();
        fs::write(d.join("-ordner/x.txt"), "hallo").unwrap();
        for ext in ["7z", "tar.xz", "tar.zst"] {
            let a = d.join(format!("o.{ext}"));
            let r = pack(vec![d.join("-ordner")], a.clone(), ext);
            assert!(!r.msg.starts_with('⚠'), "{ext}: {}", r.msg);
            let r = unpack(a);
            assert!(!r.msg.starts_with('⚠'), "{ext}: {}", r.msg);
        }
        for dir in ["o", "o (2)", "o (3)"] {
            assert_eq!(fs::read_to_string(d.join(dir).join("-ordner/x.txt")).unwrap(), "hallo", "{dir}");
        }
    }

    #[test]
    fn delete_keeps_symlink_target() {
        let d = tmp("delete");
        fs::create_dir_all(d.join("ziel")).unwrap();
        fs::write(d.join("ziel/x.txt"), "x").unwrap();
        std::os::unix::fs::symlink(d.join("ziel"), d.join("link")).unwrap();
        fs::create_dir_all(d.join("weg/sub")).unwrap();
        let r = delete(vec![d.join("link"), d.join("weg")]);
        assert_eq!(r.removed.len(), 2, "{}", r.msg);
        assert!(d.join("ziel/x.txt").exists() && !d.join("weg").exists());
    }

    #[test]
    fn rules_move_and_copy_once() {
        let d = tmp("rules");
        let (src, dst) = (d.join("in"), d.join("out"));
        fs::create_dir(&src).unwrap();
        fs::write(src.join("r.pdf"), "x").unwrap();
        fs::write(src.join("n.txt"), "x").unwrap();
        fs::write(src.join("l.pdf.part"), "x").unwrap();
        // mtime in die Vergangenheit, sonst gilt die Datei als "gerade geschrieben"
        let old = SystemTime::now() - Duration::from_secs(60);
        for f in ["r.pdf", "n.txt", "l.pdf.part"] {
            File::options().write(true).open(src.join(f)).unwrap().set_modified(old).unwrap();
        }
        let mut rule = Rule {
            enabled: true,
            source: src.to_string_lossy().into(),
            target: dst.to_string_lossy().into(),
            extensions: "txt".into(),
            action: Action::Kopieren,
            ..Rule::default()
        };
        assert_eq!(run_rules(std::slice::from_ref(&rule)).copied, 1);
        assert_eq!(run_rules(std::slice::from_ref(&rule)).copied, 0); // keine Duplikate
        rule.extensions = "pdf".into();
        rule.action = Action::Verschieben;
        let o = run_rules(&[rule]);
        assert_eq!(o.moved.len(), 1);
        assert!(dst.join("r.pdf").exists() && src.join("l.pdf.part").exists());
    }

    #[test]
    fn usage_sums_subtrees() {
        let d = tmp("usage");
        fs::create_dir_all(d.join("big/sub")).unwrap();
        fs::write(d.join("big/sub/a"), vec![1u8; 200_000]).unwrap();
        fs::write(d.join("small"), vec![1u8; 10]).unwrap();
        let u = disk_usage(&d, &AtomicBool::new(false));
        assert_eq!(u.iter().map(|x| x.0.file_name().unwrap().to_str().unwrap()).collect::<Vec<_>>(), ["big", "small"]);
        assert!(u[0].1 >= 200_000 && u[0].2 && !u[1].2);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn compare_sync_repack() {
        let t = std::env::temp_dir().join(format!("patina-cmp-{}", std::process::id()));
        let (a, b) = (t.join("a"), t.join("b"));
        let _ = fs::remove_dir_all(&t);
        for d in [&a, &b] {
            fs::create_dir_all(d.join("sub")).unwrap();
            fs::write(d.join("same.txt"), "x").unwrap();
        }
        let pr = Progress::default();
        // gleiche Datei per Kopie: Zeitstempel bleibt, also kein Unterschied
        fs::remove_file(b.join("same.txt")).unwrap();
        copy_recursive(&a.join("same.txt"), &b.join("same.txt"), &pr).unwrap();
        fs::write(a.join("sub/nur-a.txt"), "1").unwrap();
        fs::create_dir(b.join("nur-b")).unwrap();
        fs::write(b.join("neu.txt"), "alt").unwrap();
        fs::write(a.join("neu.txt"), "neuer").unwrap();
        let old = SystemTime::now() - Duration::from_secs(3600);
        File::options().write(true).open(b.join("neu.txt")).unwrap().set_modified(old).unwrap();
        let mut d: Vec<_> = compare(&a, &b).into_iter().map(|d| (d.rel.to_string_lossy().into_owned(), d.side)).collect();
        d.sort_by(|x, y| x.0.cmp(&y.0));
        assert_eq!(
            d,
            [("neu.txt".into(), Side::LinksNeuer), ("nur-b".into(), Side::NurRechts), ("sub/nur-a.txt".into(), Side::NurLinks)]
        );
        let pairs = vec![(a.join("neu.txt"), b.join("neu.txt")), (a.join("sub/nur-a.txt"), b.join("sub/nur-a.txt")), (b.join("nur-b"), a.join("nur-b"))];
        let r = sync(pairs, &pr);
        assert!(!r.msg.starts_with('⚠'), "{}", r.msg);
        assert!(compare(&a, &b).is_empty());

        // Archiv ansehen, ändern, zurückschreiben
        let z = t.join("x.zip");
        pack_zip(&[a.join("same.txt")], &z).unwrap();
        let v = browse(&z).unwrap();
        assert!(!archive_changed(&v, &z));
        thread::sleep(Duration::from_millis(50)); // Dateizeiten laufen im Takt des Kernels (einige ms)
        fs::write(v.join("dazu.txt"), "neu").unwrap();
        assert!(archive_changed(&v, &z));
        thread::sleep(Duration::from_millis(50));
        let r = repack(&v, &z);
        assert!(!r.msg.starts_with('⚠'), "{}", r.msg);
        assert!(!archive_changed(&v, &z));
        let back = t.join("zurück");
        fs::create_dir(&back).unwrap();
        extract(&z, &back).unwrap();
        assert_eq!(fs::read_to_string(back.join("dazu.txt")).unwrap(), "neu");
        assert!(back.join("same.txt").exists());
        let _ = fs::remove_dir_all(&t);
    }
}
