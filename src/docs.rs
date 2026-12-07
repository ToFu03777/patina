//! Durchsuchbarer Text aus Dateien: Text, PDF, Office (docx/xlsx/pptx), OpenDocument, EPUB, RTF, alte .doc/.xls/.ppt.
//! Extrahierter Text von Dokumenten wird in ~/.cache/patina/text zwischengespeichert.
use crate::{fsops, store};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

const MAX_TEXT_FILE: u64 = 32 << 20;
const MAX_DOC: u64 = 256 << 20;
const MAX_UNZIPPED: u64 = 64 << 20; // Schutz gegen Zip-Bomben

enum Kind {
    Pdf,
    Zipped,
    Rtf,
    Ole,
}

/// Dokumentformat, dessen Text erst extrahiert werden muss (alles andere ist Klartext)
pub fn is_document(p: &Path) -> bool {
    let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    kind(&name).is_some()
}

fn kind(name: &str) -> Option<Kind> {
    Some(match name.rsplit_once('.').map_or("", |(_, e)| e) {
        "pdf" => Kind::Pdf,
        "docx" | "docm" | "dotx" | "xlsx" | "xlsm" | "pptx" | "pptm" | "odt" | "ods" | "odp" | "odg" | "ott" | "epub" => {
            Kind::Zipped
        }
        "rtf" => Kind::Rtf,
        "doc" | "xls" | "ppt" => Kind::Ole,
        _ => return None,
    })
}

pub fn text_of(p: &Path) -> Option<String> {
    let m = fs::metadata(p).ok()?;
    if m.len() == 0 {
        return None;
    }
    let name = p.file_name()?.to_string_lossy().to_lowercase();
    let Some(kind) = kind(&name) else { return plain(p, m.len()) };
    if m.len() > MAX_DOC {
        return None;
    }
    let cache = store::cache_path("text", p, &m, "txt");
    if let Ok(t) = fs::read_to_string(&cache) {
        return Some(t);
    }
    let t = match kind {
        Kind::Pdf => pdf(p, &cache)?,
        Kind::Zipped => zipped(p).unwrap_or_default(),
        Kind::Rtf => rtf(&fs::read(p).ok()?),
        Kind::Ole => strings(&fs::read(p).ok()?),
    };
    let _ = fs::write(&cache, &t);
    Some(t)
}

fn plain(p: &Path, len: u64) -> Option<String> {
    if len > MAX_TEXT_FILE {
        return None;
    }
    let b = fs::read(p).ok()?;
    if let Some(rest) = b.strip_prefix(&[0xFF, 0xFE]) {
        let u: Vec<u16> = rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return Some(String::from_utf16_lossy(&u));
    }
    if b[..b.len().min(8192)].contains(&0) {
        return None; // Binärdatei
    }
    Some(String::from_utf8_lossy(&b).into_owned())
}

fn pdf(p: &Path, cache: &Path) -> Option<String> {
    let tmp = cache.with_extension("tmp");
    let dir = tmp.parent()?;
    let r = fsops::run_timeout(fsops::sandboxed("pdftotext", p, dir).args(["-q", "-enc", "UTF-8"]).arg(p).arg(&tmp), 60);
    let t = fs::read_to_string(&tmp).unwrap_or_default();
    let _ = fs::remove_file(&tmp);
    match r {
        Err(e) if e.kind() == io::ErrorKind::NotFound => None, // pdftotext fehlt: nichts cachen
        _ => Some(t),
    }
}

fn is_text_part(n: &str) -> bool {
    const PARTS: [&str; 11] = [
        "word/document",
        "word/header",
        "word/footer",
        "word/footnotes",
        "word/endnotes",
        "word/comments",
        "xl/sharedstrings",
        "xl/worksheets/sheet",
        "ppt/slides/slide",
        "ppt/notesslides/",
        "content.xml",
    ];
    (n.ends_with(".xml") && PARTS.iter().any(|x| n.contains(x)))
        || n.ends_with(".xhtml")
        || n.ends_with(".html")
        || n.ends_with(".htm")
}

fn zipped(p: &Path) -> Option<String> {
    let mut z = zip::ZipArchive::new(fs::File::open(p).ok()?).ok()?;
    let mut out = String::new();
    let mut budget = MAX_UNZIPPED;
    for i in 0..z.len() {
        let Ok(mut f) = z.by_index(i) else { continue };
        if !f.name().is_ok_and(|n| is_text_part(&n.to_lowercase())) {
            continue;
        }
        let mut s = String::new();
        if (&mut f).take(budget).read_to_string(&mut s).is_err() {
            continue;
        }
        budget = budget.saturating_sub(s.len() as u64);
        out.push_str(&strip_xml(&s));
        out.push('\n');
        if budget == 0 {
            break;
        }
    }
    Some(out)
}

pub fn strip_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len() / 2);
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        out.push_str(&unescape(&rest[..i]));
        let Some(j) = rest[i..].find('>') else {
            rest = "";
            break;
        };
        let tag = rest[i + 1..i + j].trim_start_matches('/');
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let local = name.rsplit(':').next().unwrap_or(name).to_ascii_lowercase();
        match local.as_str() {
            "p" | "h" | "br" | "tr" | "row" | "si" | "li" | "div" | "title" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            | "line-break" | "table-row" => out.push('\n'),
            "tab" | "c" | "td" | "th" | "table-cell" | "s" => out.push(' '),
            _ => {}
        }
        rest = &rest[i + j + 1..];
    }
    out.push_str(&unescape(rest));
    out
}

fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.find(';').filter(|&e| e <= 10);
        let ent = end.map(|e| &rest[1..e]);
        let c = match ent {
            Some("lt") => Some('<'),
            Some("gt") => Some('>'),
            Some("amp") => Some('&'),
            Some("quot") => Some('"'),
            Some("apos") => Some('\''),
            Some(n) if n.starts_with("#x") || n.starts_with("#X") => {
                u32::from_str_radix(&n[2..], 16).ok().and_then(char::from_u32)
            }
            Some(n) if n.starts_with('#') => n[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match (c, end) {
            (Some(c), Some(e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn rtf(b: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' => {
                i += 1;
                let Some(&c) = b.get(i) else { break };
                match c {
                    b'\\' | b'{' | b'}' => {
                        out.push(c as char);
                        i += 1;
                    }
                    b'\'' => {
                        let h = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
                        if let Some(v) = h.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                            out.push(v as char); // cp1252 ≈ latin1 für Umlaute
                        }
                        i += 3;
                    }
                    c if c.is_ascii_alphabetic() => {
                        let s = i;
                        while i < b.len() && b[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        let word = &b[s..i];
                        let ns = i;
                        if i < b.len() && (b[i] == b'-' || b[i].is_ascii_digit()) {
                            i += 1;
                            while i < b.len() && b[i].is_ascii_digit() {
                                i += 1;
                            }
                        }
                        let num: i32 = std::str::from_utf8(&b[ns..i]).ok().and_then(|n| n.parse().ok()).unwrap_or(0);
                        if b.get(i) == Some(&b' ') {
                            i += 1;
                        }
                        match word {
                            b"par" | b"line" => out.push('\n'),
                            b"tab" => out.push(' '),
                            b"u" => {
                                if let Some(ch) = char::from_u32(num.rem_euclid(65536) as u32) {
                                    out.push(ch);
                                }
                                // Ersatzzeichen nach \uN überspringen
                                if b[i..].starts_with(b"\\'") {
                                    i += 4;
                                } else if i < b.len() && !matches!(b[i], b'\\' | b'{' | b'}') {
                                    i += 1;
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => i += 1,
                }
            }
            b'{' | b'}' | b'\r' | b'\n' => i += 1,
            c => {
                out.push(c as char);
                i += 1;
            }
        }
    }
    out
}

/// Alte Binärformate: lesbare Zeichenketten (8-Bit und UTF-16LE) heraussuchen.
fn strings(b: &[u8]) -> String {
    fn flush(run: &mut String, out: &mut String) {
        if run.chars().count() >= 4 {
            out.push_str(run);
            out.push('\n');
        }
        run.clear();
    }
    let mut out = String::new();
    let mut run = String::new();
    for &c in b {
        if (0x20..0x7f).contains(&c) || c >= 0xa0 || c == b'\t' {
            run.push(c as char);
        } else {
            flush(&mut run, &mut out);
        }
    }
    flush(&mut run, &mut out);
    for ch in b.chunks_exact(2) {
        match char::from_u32(u16::from_le_bytes([ch[0], ch[1]]) as u32) {
            Some(c) if (c as u32) >= 0x20 && (c as u32) < 0x2000 && c != '\u{7f}' => run.push(c),
            _ => flush(&mut run, &mut out),
        }
    }
    flush(&mut run, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn xml_runs_join_and_paragraphs_split() {
        let x = r#"<?xml version="1.0"?><w:body><w:p><w:r><w:t>Rech</w:t></w:r><w:r><w:t>nung &amp; Co</w:t></w:r></w:p><w:p><w:t>Gr&#246;&#xDF;e</w:t></w:p></w:body>"#;
        let t = strip_xml(x);
        assert!(t.contains("Rechnung & Co"), "{t}");
        assert!(t.contains("Größe"));
    }

    #[test]
    fn rtf_umlauts_and_unicode() {
        let t = rtf(br"{\rtf1\ansi{\fonttbl{\f0 Arial;}}\f0 Stra\'dfe\par \u8364?uro}");
        assert!(t.contains("Straße"), "{t}");
        assert!(t.contains("€uro"), "{t}");
    }

    #[test]
    fn ole_strings_both_encodings() {
        let mut b = vec![0u8, 1, 2];
        b.extend_from_slice(b"Angebot Nr");
        b.extend([0, 0, 0]);
        for c in "Müller".encode_utf16() {
            b.extend(c.to_le_bytes());
        }
        let t = strings(&b);
        assert!(t.contains("Angebot Nr") && t.contains("Müller"), "{t}");
    }

    #[test]
    fn docx_text() {
        let d = std::env::temp_dir().join(format!("dm-docx-{}", std::process::id()));
        let _ = fs::create_dir_all(&d);
        let p = d.join("brief.docx");
        let mut z = zip::ZipWriter::new(fs::File::create(&p).unwrap());
        z.start_file("word/document.xml", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all("<w:document><w:p><w:t>Vertrag Kündigung</w:t></w:p></w:document>".as_bytes()).unwrap();
        z.start_file("docProps/core.xml", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(b"<x>Metadaten</x>").unwrap();
        z.finish().unwrap();
        let t = text_of(&p).unwrap();
        assert!(t.contains("Vertrag Kündigung") && !t.contains("Metadaten"), "{t}");
    }

    #[test]
    fn pdf_text_if_pdftotext_installed() {
        if std::process::Command::new("pdftotext").arg("-v").output().is_err() {
            return;
        }
        // minimales gültiges PDF mit dem Wort "Zahnarzt"
        let pdf = "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>endobj\n4 0 obj<</Length 41>>stream\nBT /F1 12 Tf 20 100 Td (Zahnarzt) Tj ET\nendstream endobj\n5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF";
        let p = std::env::temp_dir().join(format!("dm-{}.pdf", std::process::id()));
        fs::write(&p, pdf).unwrap();
        assert!(text_of(&p).unwrap().contains("Zahnarzt"));
    }
}
