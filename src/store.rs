//! Persistente Daten: Tags, Einstellungen und Automatisierungsregeln (JSON in ~/.config/patina).
use eframe::egui::Color32;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};

/// Ein Tag ist sein Name; Farbe und Reihenfolge stehen in `Tags::defs`.
pub type Tag = String;

/// Farben zur Auswahl (Mac-Palette)
pub const COLORS: [[u8; 3]; 7] =
    [[255, 69, 58], [255, 159, 10], [255, 214, 10], [48, 209, 88], [10, 132, 255], [191, 90, 242], [152, 152, 157]];

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct TagDef {
    pub name: Tag,
    pub color: [u8; 3],
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Tags {
    pub defs: Vec<TagDef>,
    pub files: HashMap<PathBuf, Vec<Tag>>,
    /// altes Format (vor eigenen Tags): Pfad → Farbnamen auf oberster Ebene
    #[serde(flatten, skip_serializing)]
    legacy: HashMap<PathBuf, Vec<Tag>>,
}

impl Default for Tags {
    fn default() -> Self {
        let names = ["Rot", "Orange", "Gelb", "Grün", "Blau", "Lila", "Grau"];
        let defs = names.iter().zip(COLORS).map(|(n, color)| TagDef { name: n.to_string(), color }).collect();
        Tags { defs, files: HashMap::new(), legacy: HashMap::new() }
    }
}

impl Tags {
    /// Nach dem Laden: altes Format übernehmen und unbekannte Tag-Namen anlegen.
    pub fn normalize(&mut self) {
        for (p, v) in std::mem::take(&mut self.legacy) {
            for t in v {
                self.add(&p, if t == "Gruen" { "Grün".into() } else { t });
            }
        }
        let used: Vec<Tag> = self.files.values().flatten().cloned().collect();
        for t in used {
            self.define(&t);
        }
    }
    pub fn color(&self, t: &str) -> Color32 {
        let c = self.defs.iter().find(|d| d.name == t).map_or(COLORS[6], |d| d.color);
        Color32::from_rgb(c[0], c[1], c[2])
    }
    /// Tag anlegen, falls es ihn noch nicht gibt (grau)
    pub fn define(&mut self, t: &str) {
        if !self.defs.iter().any(|d| d.name == t) {
            self.defs.push(TagDef { name: t.to_string(), color: COLORS[6] });
        }
    }
    pub fn rename_tag(&mut self, from: &str, to: &str) {
        if let Some(d) = self.defs.iter_mut().find(|d| d.name == from) {
            d.name = to.to_string();
        }
        for v in self.files.values_mut() {
            for t in v.iter_mut().filter(|t| *t == from) {
                *t = to.to_string();
            }
        }
    }
    pub fn delete_tag(&mut self, t: &str) {
        self.defs.retain(|d| d.name != t);
        self.files.retain(|_, v| {
            v.retain(|x| x != t);
            !v.is_empty()
        });
    }
    pub fn get(&self, p: &Path) -> &[Tag] {
        self.files.get(p).map_or(&[], |v| v.as_slice())
    }
    /// true, wenn der Tag neu war
    pub fn add(&mut self, p: &Path, t: Tag) -> bool {
        self.define(&t);
        let v = self.files.entry(p.to_path_buf()).or_default();
        if v.contains(&t) {
            return false;
        }
        v.push(t);
        let order = |t: &Tag| self.defs.iter().position(|d| &d.name == t);
        v.sort_by_key(order);
        true
    }
    pub fn remove(&mut self, p: &Path, t: &str) {
        if let Some(v) = self.files.get_mut(p) {
            v.retain(|x| x != t);
            if v.is_empty() {
                self.files.remove(p);
            }
        }
    }
    /// Pfad (und alles darunter) wurde gelöscht
    pub fn forget(&mut self, p: &Path) {
        self.files.retain(|k, _| !k.starts_with(p));
    }
    /// Pfad (und alles darunter) wurde verschoben/umbenannt – Tags wandern mit
    pub fn rename(&mut self, from: &Path, to: &Path) {
        let keys: Vec<PathBuf> = self.files.keys().filter(|k| k.starts_with(from)).cloned().collect();
        for k in keys {
            if let Some(v) = self.files.remove(&k) {
                let rest = k.strip_prefix(from).unwrap_or(Path::new(""));
                let nk = if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) };
                self.files.insert(nk, v);
            }
        }
    }
    pub fn with(&self, t: &str) -> Vec<PathBuf> {
        self.files.iter().filter(|(_, v)| v.iter().any(|x| x == t)).map(|(k, _)| k.clone()).collect()
    }
    /// Anzahl je Tag in einem Durchlauf (für die Seitenleiste, jedes Frame)
    pub fn counts(&self) -> HashMap<&str, usize> {
        let mut m = HashMap::new();
        for t in self.files.values().flatten() {
            *m.entry(t.as_str()).or_default() += 1;
        }
        m
    }
    pub fn count(&self, t: &str) -> usize {
        self.files.values().filter(|v| v.iter().any(|x| x == t)).count()
    }
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum View {
    #[default]
    Details,
    Liste,
    Kacheln,
    /// Miller-Spalten: übergeordnete Ordner links, Inhalt des markierten Ordners rechts
    Spalten,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum SortKey {
    #[default]
    Name,
    Groesse,
    Geaendert,
    Typ,
}

/// Ansicht und Sortierung, je Ordner gemerkt
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct DirView {
    pub view: View,
    pub sort: SortKey,
    pub asc: bool,
}

/// Eigener Eintrag im Rechtsklick-Menü: Shell-Befehl, %f = ausgewählte Dateien
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct UserAction {
    pub name: String,
    pub command: String,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum Action {
    #[default]
    Verschieben,
    Kopieren,
    Markieren,
}

impl Action {
    pub const ALL: [Action; 3] = [Action::Verschieben, Action::Kopieren, Action::Markieren];
    pub fn label(self) -> &'static str {
        match self {
            Action::Verschieben => tr!("Verschieben nach", "Move to"),
            Action::Kopieren => tr!("Kopieren nach", "Copy to"),
            Action::Markieren => tr!("Tag setzen", "Set tag"),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub name: String,
    pub enabled: bool,
    pub source: String,
    /// z.B. "pdf, jpg" – leer = alle
    pub extensions: String,
    pub name_contains: String,
    pub action: Action,
    pub target: String,
    pub tag: Tag,
}

impl Default for Rule {
    fn default() -> Self {
        Rule {
            name: "Neue Regel".into(),
            enabled: false,
            source: "~/Downloads".into(),
            extensions: String::new(),
            name_contains: String::new(),
            action: Action::Verschieben,
            target: String::new(),
            tag: "Blau".into(),
        }
    }
}

impl Rule {
    pub fn matches(&self, file_name: &str) -> bool {
        let n = file_name.to_lowercase();
        let exts: Vec<String> = self
            .extensions
            .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
            .map(|e| e.trim().trim_start_matches('*').trim_start_matches('.').to_lowercase())
            .filter(|e| !e.is_empty())
            .collect();
        (exts.is_empty() || exts.iter().any(|e| n.ends_with(&format!(".{e}"))))
            && n.contains(&self.name_contains.trim().to_lowercase())
    }
}

/// Farben der Oberfläche
#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    /// Dateiliste
    pub bg: Color32,
    /// Kopfleiste
    pub bar: Color32,
    /// Seitenleiste und Statusleiste
    pub side: Color32,
    /// Fenster/Menüs
    pub window: Color32,
    /// Eingabefelder
    pub field: Color32,
    pub widget: Color32,
    pub hover: Color32,
    pub line: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub accent: Color32,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Default, Debug)]
pub enum Theme {
    #[default]
    Graphit,
    Patina,
    Nord,
    Dracula,
    Mitternacht,
    Wald,
    Hell,
    Papier,
}

const fn c(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// Bedeutungsfarben: in allen Themes gleich gemeint, je nach Hell/Dunkel lesbar
impl Palette {
    pub fn danger(&self) -> Color32 {
        if self.dark { Color32::from_rgb(240, 100, 90) } else { Color32::from_rgb(196, 43, 28) }
    }
    pub fn success(&self) -> Color32 {
        if self.dark { Color32::from_rgb(80, 200, 120) } else { Color32::from_rgb(30, 135, 60) }
    }
    pub fn warning(&self) -> Color32 {
        if self.dark { Color32::from_rgb(240, 170, 60) } else { Color32::from_rgb(180, 110, 0) }
    }
}

impl Theme {
    pub const ALL: [Theme; 8] =
        [Theme::Graphit, Theme::Patina, Theme::Nord, Theme::Dracula, Theme::Mitternacht, Theme::Wald, Theme::Hell, Theme::Papier];
    pub fn name(self) -> &'static str {
        match self {
            Theme::Graphit => "Graphit",
            Theme::Patina => "Patina",
            Theme::Nord => "Nord",
            Theme::Dracula => "Dracula",
            Theme::Mitternacht => tr!("Mitternacht", "Midnight"),
            Theme::Wald => tr!("Wald", "Forest"),
            Theme::Hell => tr!("Hell", "Light"),
            Theme::Papier => tr!("Papier", "Paper"),
        }
    }
    pub fn palette(self) -> Palette {
        // bg, bar, side, window, field, widget, hover, line, text, dim, accent
        let (dark, v) = match self {
            Theme::Graphit => (true, [0x1c1d22, 0x212228, 0x18191d, 0x24252c, 0x131418, 0x2a2b33, 0x363842, 0x2d2f37, 0xe1e3e8, 0x8c909b, 0x5882ff]),
            Theme::Patina => (true, [0x1b201f, 0x202625, 0x171b1a, 0x242b29, 0x121615, 0x2a3331, 0x35403d, 0x2c3533, 0xe6e2da, 0x8f9a96, 0xc8693e]),
            Theme::Nord => (true, [0x2e3440, 0x333a47, 0x292e39, 0x3b4252, 0x242933, 0x3b4252, 0x434c5e, 0x434c5e, 0xeceff4, 0x9aa3b5, 0x88c0d0]),
            Theme::Dracula => (true, [0x282a36, 0x2d2f3d, 0x21222c, 0x343746, 0x1e1f29, 0x383a4a, 0x44475a, 0x3a3c4e, 0xf8f8f2, 0x9ea3c0, 0xbd93f9]),
            Theme::Mitternacht => (true, [0x0d1117, 0x121821, 0x090c11, 0x161b22, 0x06080b, 0x1b222c, 0x262f3b, 0x21262d, 0xe6edf3, 0x7d8590, 0x2f81f7]),
            Theme::Wald => (true, [0x1e231d, 0x232a22, 0x191d18, 0x283026, 0x141813, 0x2e372c, 0x3a4537, 0x323b30, 0xe3e8dc, 0x95a08e, 0x8fbf5a]),
            Theme::Hell => (false, [0xffffff, 0xf3f4f6, 0xeceef1, 0xffffff, 0xffffff, 0xe4e6ea, 0xd6d9df, 0xdfe2e7, 0x1d2027, 0x6b7280, 0x2563eb]),
            Theme::Papier => (false, [0xfbf7ef, 0xf2ece0, 0xebe4d6, 0xfbf7ef, 0xfffdf8, 0xe4dccb, 0xd8ceb9, 0xddd4c2, 0x2f2a22, 0x7a7062, 0xb5562e]),
        };
        let [bg, bar, side, window, field, widget, hover, line, text, dim, accent] = v.map(c);
        Palette { dark, bg, bar, side, window, field, widget, hover, line, text, dim, accent }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub view: View,
    pub sort: SortKey,
    pub sort_asc: bool,
    pub show_hidden: bool,
    pub auto_rules: bool,
    pub rules: Vec<Rule>,
    pub theme: Theme,
    /// eigene Akzentfarbe statt der des Farbschemas
    pub accent: Option<[u8; 3]>,
    /// Vergrößerung der ganzen Oberfläche
    pub zoom: f32,
    pub compact: bool,
    pub thumbnails: bool,
    pub confirm_trash: bool,
    /// Vorschau-Leiste rechts (F11)
    pub preview: bool,
    /// Lesezeichen in der Seitenleiste
    pub bookmarks: Vec<String>,
    /// Ansicht je Ordner (Pfad → Ansicht); andere Ordner nehmen view/sort/sort_asc
    // shortcut: wächst mit jedem Ordner, in dem die Ansicht geändert wurde; bei Bedarf alte Einträge kappen
    pub views: HashMap<String, DirView>,
    pub actions: Vec<UserAction>,
    /// Startordner; leer = persönlicher Ordner
    pub start_dir: String,
    /// Terminal-Programm; leer = automatisch
    pub terminal: String,
    /// zuletzt verbundene Netzwerk-Adressen (smb://…, sftp://…)
    pub servers: Vec<String>,
    /// Sprache: "de", "en" oder leer = Systemsprache
    pub lang: String,
    /// Suchindex unter ~ führen
    pub search_index: bool,
}

impl Config {
    pub fn palette(&self) -> Palette {
        let mut p = self.theme.palette();
        if let Some([r, g, b]) = self.accent {
            p.accent = Color32::from_rgb(r, g, b);
        }
        p
    }
}

impl Default for Config {
    fn default() -> Self {
        let docs = dirs::document_dir().map(|d| d.join("PDF").to_string_lossy().into_owned());
        Config {
            view: View::Details,
            sort: SortKey::Name,
            sort_asc: true,
            show_hidden: false,
            auto_rules: false,
            theme: Theme::Graphit,
            accent: None,
            zoom: 1.0,
            compact: false,
            thumbnails: true,
            confirm_trash: true,
            preview: false,
            bookmarks: vec![],
            views: HashMap::new(),
            actions: vec![UserAction { name: "Größe der Auswahl (du)".into(), command: "konsole --hold -e du -sh %f".into() }],
            start_dir: String::new(),
            terminal: String::new(),
            lang: String::new(),
            search_index: true,
            servers: vec![],
            rules: vec![Rule {
                name: "PDFs aus Downloads einsortieren".into(),
                extensions: "pdf".into(),
                target: docs.unwrap_or_else(|| "~/Dokumente/PDF".into()),
                ..Rule::default()
            }],
        }
    }
}

pub fn expand(s: &str) -> PathBuf {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('~') {
        if let Some(h) = dirs::home_dir() {
            return h.join(rest.trim_start_matches('/'));
        }
    }
    PathBuf::from(s)
}

/// Cache-Datei pro (Pfad, Größe, Änderungszeit) – ändert sich die Datei, entsteht ein neuer Eintrag.
// shortcut: der Cache wird nie aufgeräumt; bei Bedarf ~/.cache/patina löschen
pub fn cache_path(kind: &str, p: &Path, m: &fs::Metadata, ext: &str) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    p.hash(&mut h);
    m.len().hash(&mut h);
    m.modified().ok().hash(&mut h);
    let d = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("patina").join(kind);
    let _ = private_dir(&d);
    d.join(format!("{:016x}.{ext}", h.finish()))
}

fn dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("patina")
}

/// Einmalig: Daten aus der Zeit vor der Umbenennung (»dateimanager«) übernehmen.
pub fn migrate() {
    use std::os::unix::fs::PermissionsExt;
    for base in [dirs::config_dir(), dirs::cache_dir()].into_iter().flatten() {
        let (old, new) = (base.join("dateimanager"), base.join("patina"));
        if old.is_dir() && !new.exists() {
            let _ = fs::rename(old, &new);
        }
        // Cache enthält Text und Vorschauen privater Dateien → nur für den Nutzer lesbar
        if new.is_dir() {
            let _ = fs::set_permissions(&new, fs::Permissions::from_mode(0o700));
        }
    }
}

/// Ordner anlegen, neu angelegte nur für den Nutzer zugänglich (0700)
fn private_dir(d: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(d)
}

pub fn load<T: DeserializeOwned + Default>(name: &str) -> T {
    let p = dir().join(name);
    match fs::read(&p) {
        Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
            // kaputte Datei nicht überschreiben, sondern beiseitelegen
            eprintln!("{}: {e} – wird als .defekt gesichert", p.display());
            let _ = fs::rename(&p, p.with_extension("json.defekt"));
            T::default()
        }),
        Err(_) => T::default(),
    }
}

pub fn save<T: Serialize>(name: &str, v: &T) -> io::Result<()> {
    let d = dir();
    private_dir(&d)?;
    let tmp = d.join(format!("{name}.tmp"));
    fs::write(&tmp, serde_json::to_vec_pretty(v)?)?;
    fs::rename(tmp, d.join(name)) // atomar: nie halb geschriebene Datei
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_matching() {
        let r = Rule { extensions: "PDF, *.jpg .tar.gz".into(), ..Rule::default() };
        assert!(r.matches("Rechnung.pdf"));
        assert!(r.matches("foto.JPG"));
        assert!(r.matches("a.tar.gz"));
        assert!(!r.matches("notiz.txt"));
        let r = Rule { name_contains: "rechnung".into(), ..Rule::default() };
        assert!(r.matches("Rechnung_2026.docx"));
        assert!(!r.matches("brief.docx"));
    }

    #[test]
    fn tags_follow_rename() {
        let mut t = Tags::default();
        t.add(Path::new("/a/b/c.txt"), "Rot".into());
        t.add(Path::new("/a/b"), "Blau".into());
        t.add(Path::new("/a/bc"), "Gelb".into());
        t.rename(Path::new("/a/b"), Path::new("/x/y"));
        assert_eq!(t.get(Path::new("/x/y/c.txt")), ["Rot"]);
        assert_eq!(t.get(Path::new("/x/y")), ["Blau"]);
        assert_eq!(t.get(Path::new("/a/bc")), ["Gelb"]); // nur echte Pfad-Präfixe
        t.forget(Path::new("/x"));
        assert!(t.get(Path::new("/x/y")).is_empty());
    }

    #[test]
    fn tags_legacy_format_and_roundtrip() {
        let mut t: Tags = serde_json::from_str(r#"{"/a": ["Gruen", "Rot"], "/b": ["Blau"]}"#).unwrap();
        t.normalize();
        assert_eq!(t.get(Path::new("/a")), ["Rot", "Grün"]); // Reihenfolge wie in defs
        assert_eq!(t.defs.len(), 7);
        t.add(Path::new("/b"), "Steuer 2026".into());
        t.rename_tag("Steuer 2026", "Steuer");
        assert_eq!(t.color("Steuer"), Color32::from_rgb(152, 152, 157));
        let mut back: Tags = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        back.normalize();
        assert_eq!(back.get(Path::new("/b")), ["Blau", "Steuer"]);
        assert_eq!(back.defs, t.defs);
        back.delete_tag("Blau");
        assert_eq!(back.get(Path::new("/b")), ["Steuer"]);
        assert_eq!(back.count("Blau"), 0);
    }
}
