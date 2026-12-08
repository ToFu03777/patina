//! "Öffnen mit": Programme aus den .desktop-Dateien, die den MIME-Typ einer Datei angeben.
use crate::fsops;
use std::{
    collections::HashSet,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone)]
pub struct DesktopApp {
    pub name: String,
    pub exec: String,
}

pub fn mime_of(p: &Path) -> Option<String> {
    let out = fsops::run_output(Command::new("xdg-mime").args(["query", "filetype"]).arg(p), 5).ok()?;
    Some(out.trim().to_string()).filter(|m| !m.is_empty())
}

/// Programme für `mime`, nach Name sortiert; Einträge des Nutzers verdecken gleichnamige des Systems
pub fn for_mime(mime: &str) -> Vec<DesktopApp> {
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    let dirs = dirs::data_dir().into_iter().chain(std::env::split_paths(&sys));
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for d in dirs {
        for e in fs::read_dir(d.join("applications")).into_iter().flatten().flatten() {
            let id = e.file_name();
            if !id.to_string_lossy().ends_with(".desktop") || !seen.insert(id) {
                continue;
            }
            if let Some(a) = fs::read_to_string(e.path()).ok().and_then(|t| parse(&t, mime)) {
                out.push(a);
            }
        }
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out.dedup_by(|a, b| a.name == b.name && a.exec == b.exec);
    out
}

/// [Desktop Entry] lesen; nur Programme, die `mime` öffnen können
fn parse(text: &str, mime: &str) -> Option<DesktopApp> {
    let (mut name, mut name_de, mut exec, mut ok) = (None, None, None, false);
    let mut in_entry = false;
    for l in text.lines() {
        let l = l.trim();
        if l.starts_with('[') {
            in_entry = l == "[Desktop Entry]";
            continue;
        }
        let Some((k, v)) = l.split_once('=').filter(|_| in_entry) else { continue };
        match k.trim() {
            "Name" => name = Some(v.trim().to_string()),
            "Name[de]" if !crate::i18n::en() => name_de = Some(v.trim().to_string()),
            "Exec" => exec = Some(v.trim().to_string()),
            "MimeType" => ok = v.split(';').any(|m| m.trim() == mime),
            "Hidden" if v.trim() == "true" => return None,
            "Type" if v.trim() != "Application" => return None,
            _ => {}
        }
    }
    Some(DesktopApp { name: name_de.or(name)?, exec: exec? }).filter(|_| ok)
}

/// Exec-Zeile in Wörter zerlegen (Anführungszeichen und \-Escapes wie in der Desktop-Entry-Spezifikation)
fn split(s: &str) -> Vec<String> {
    let (mut v, mut cur, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            '\\' if quoted => cur.extend(chars.next()),
            c if c.is_whitespace() && !quoted => {
                if any || !cur.is_empty() {
                    v.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        v.push(cur);
    }
    v
}

/// Programm mit den Dateien starten (%f/%u: ein Aufruf je Datei, %F/%U: alle auf einmal)
pub fn launch(exec: &str, files: &[PathBuf]) -> io::Result<()> {
    let words = split(exec);
    if files.len() > 1 && words.iter().any(|w| w == "%f" || w == "%u") {
        return files.iter().try_for_each(|f| launch(exec, std::slice::from_ref(f)));
    }
    let mut args: Vec<OsString> = Vec::new();
    let mut used = false;
    for w in words {
        match w.as_str() {
            "%f" | "%u" | "%F" | "%U" => {
                args.extend(files.iter().map(|f| f.clone().into_os_string()));
                used = true;
            }
            "%i" | "%c" | "%k" => {}
            _ => args.push(w.replace("%%", "%").into()),
        }
    }
    if !used {
        args.extend(files.iter().map(|f| f.clone().into_os_string()));
    }
    let (prog, rest) = args.split_first().ok_or_else(|| io::Error::other(tr!("leere Exec-Zeile", "empty Exec line")))?;
    fsops::spawn_detached(Command::new(prog).args(rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_and_desktop_parsing() {
        assert_eq!(split(r#"okular "a b"  %U"#), ["okular", "a b", "%U"]);
        assert_eq!(split(r#"sh -c "echo \"hi\"""#), ["sh", "-c", "echo \"hi\""]);
        let t = "[Desktop Entry]\nType=Application\nName=Kate\nName[de]=Kate DE\nExec=kate -b %U\nMimeType=text/plain;\n[Desktop Action new]\nName=X\n";
        let a = parse(t, "text/plain").unwrap();
        assert_eq!((a.name.as_str(), a.exec.as_str()), ("Kate DE", "kate -b %U"));
        assert!(parse(t, "image/png").is_none());
    }
}
