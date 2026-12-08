# Patina – Dateimanager (Rust / egui)

Ein schneller Dateimanager für Linux mit Tabs, geteilter Ansicht, Tags, Vorschau, Archiven als Ordner, Ordnervergleich und Automatisierungen.

![Patina](docs/screenshot.png)

## Installieren

Unter [Releases](https://github.com/ToFu03777/patina/releases) oder selbst bauen: `./packaging/build.sh` legt Pakete für Arch (`.pkg.tar.zst`), Debian/Ubuntu (`.deb`), Fedora (`.rpm`) und ein allgemeines `.tar.gz` in `dist/` ab.

## Bauen

Ohne lokales Rust (über Docker):

```sh
docker run --rm -u $(id -u):$(id -g) -e CARGO_HOME=/cargo -v ~/.cache/dm-cargo:/cargo \
  -v "$PWD":/app -w /app rust:1 cargo build --release
./target/release/patina [ordner]
```

Mit lokalem Rust: `cargo build --release`, Tests: `cargo test`.

## Bedienung

| Taste | Aktion |
|---|---|
| Doppelklick / Enter | Öffnen |
| Backspace, Alt+↑ | Übergeordneter Ordner |
| Alt+← / Alt+→, Maustasten 4/5 | Zurück / Vor |
| Strg+C / X / V | Kopieren / Ausschneiden / Einfügen (auch mit Dolphin & Co.) |
| Strg+Z | Rückgängig: Verschieben, Umbenennen, Papierkorb, Kopieren, Neuer Ordner |
| Leertaste | Schnellansicht (Pfeiltasten blättern, Esc schließt) |
| F11 | Vorschau-Leiste rechts |
| F3 | Geteilte Ansicht (zwei Ordner nebeneinander) |
| Buchstaben tippen | Zur passenden Datei springen |
| Strg+I | Filterleiste (nur dieser Ordner) |
| F2 bei mehreren | Massen-Umbenennen (Suchen/Ersetzen, Muster mit {name} und {n}) |
| Alt+Enter | Eigenschaften: Größe, Speicherbelegung, Rechte, Besitzer, SHA-256 |
| Entf | In den Papierkorb (mit Rückfrage) |
| Umschalt+Entf | Endgültig löschen (mit Rückfrage) |
| F2 | Umbenennen |
| Strg+Umschalt+N | Neuer Ordner |
| Strg+F | Suche in Namen und Inhalten (rekursiv ab aktuellem Ordner) |
| Strg+H | Versteckte Dateien |
| Strg+, | Einstellungen |
| Strg+A, Umschalt/Strg+Klick | Auswahl |
| Strg+T / Strg+W / Strg+Tab | Neuer Tab / Tab schließen / nächster Tab |
| Mittelklick auf Ordner | In neuem Tab öffnen |
| Ziehen auf Ordner, Tab oder Ort | Verschieben (mit Strg: kopieren) |

Über das Rechtsklick-Menü kannst du ein Terminal im Ordner öffnen, mit sudo öffnen (Ordner: Root-Shell, Datei: `sudoedit`), packen (ZIP, tar.gz, 7z, tar.xz, tar.zst), entpacken (zusätzlich .rar, .7z, .tar.bz2, .iso, …) und Tags setzen.
Tags haben frei wählbare Namen und Farben: neu anlegen über Rechtsklick → Tags → „Neuer Tag“ oder „＋ Neuer Tag“ in der Seitenleiste; umbenennen, umfärben und löschen per Rechtsklick auf den Tag in der Seitenleiste.
Dateien, die du aus anderen Programmen hineinziehst, werden in den aktuellen Ordner kopiert.
Gibt es beim Einfügen schon Dateien mit gleichem Namen, fragt Patina: beide behalten, ersetzen (das Alte kommt in den Papierkorb) oder überspringen. Lange Kopien zeigen unten einen Fortschrittsbalken und lassen sich abbrechen.
Doppelklick auf ein Archiv (zip, tar.*, 7z, rar …) zeigt den Inhalt wie einen Ordner (entpackt nach `~/.cache/patina/archive`). Änderungen darin schreibt das Disketten-Symbol neben dem Pfad zurück ins Archiv; die alte Fassung kommt in den Papierkorb (rar/iso nur lesen).

**Geteilte Ansicht (F3):** Klick in die andere Hälfte macht sie aktiv. Dateien zwischen den Hälften ziehen oder per Rechtsklick „In andere Hälfte kopieren/verschieben“. Rechtsklick auf die freie Fläche → **Mit anderer Hälfte vergleichen** listet fehlende und neuere Dateien (rekursiv, nach Größe und Änderungszeit) und gleicht die angehakten ab – gelöscht wird dabei nichts.
Rechtsklick auf eine Datei: **Öffnen mit** (alle passenden Programme), **Senden an** (E-Mail, KDE-Connect-Geräte), **⚡ Aktionen** (eigene Befehle aus den Einstellungen, `%f` = ausgewählte Dateien). Rechtsklick auf einen Ordner oder die freie Fläche: **Als Lesezeichen** (erscheint in der Seitenleiste, Rechtsklick dort entfernt es), **Duplikate suchen** (gleicher Inhalt, rekursiv; markierte in den Papierkorb).
**Zuletzt benutzt** in der Seitenleiste zeigt die Dateien aus `~/.local/share/recently-used.xbel` (von KDE- und GTK-Programmen gefüllt).
**Spaltenansicht** (Miller-Spalten wie im Finder): links die Ordner auf dem Weg, in der Mitte der aktuelle Ordner, rechts der Inhalt des markierten Unterordners; ← und → wandern durch die Ebenen. **Ablage** in der Seitenleiste: Dateien hineinziehen, weiterstöbern und später in einen Ordner oder ein anderes Programm ziehen. **Speicherbelegung** (Rechtsklick auf die freie Fläche oder Hauptmenü): Einträge nach belegtem Platz mit Balken, Ordner anklicken zum Hineinschauen, Papierkorb-Knopf je Zeile.

Die Kopfleiste folgt Dolphin: Zurück/Vor/Hoch, Pfad (Klick auf die freie Fläche = Pfad eintippen), Ansichtsmodus, **Filter** (Art der Dateien, Tags, Namensfilter), **Ansicht** (Sortierung, versteckte Dateien, Vorschau-Leiste, geteilte Ansicht), Suche und Hauptmenü ☰ (neuer Tab, Automatisierungen, Einstellungen). Die Tableiste erscheint erst ab zwei Tabs. Ansicht und Sortierung merkt sich Patina je Ordner; Ordner ohne eigene Einstellung nehmen die zuletzt gewählte.
In Git-Repositories steht hinter geänderten Dateien ein Kürzel (M geändert, ? neu, A hinzugefügt, D gelöscht, ● Änderungen im Unterordner).
Der **Papierkorb** steht unter Orte: Rechtsklick → Wiederherstellen, Entf löscht dort endgültig, Rechtsklick auf freie Fläche → Papierkorb leeren.

In der Seitenleiste stehen unter **Geräte** alle Laufwerke mit freiem Platz. Nicht eingehängte Laufwerke sind ausgegraut und werden per Klick eingehängt (`udisksctl`, fragt bei Bedarf nach dem Passwort). Per Rechtsklick kannst du sie aushängen.
Unter **Netzwerk** stehen eingehängte Freigaben (SMB, NFS, SSHFS …) und im Netz gefundene Server (avahi). „Mit Server verbinden“ bindet `smb://`, `sftp://`, `ftp://`, `webdav://` oder `nfs://` über KDEs kio-fuse als Ordner ein. Anmeldedaten fragt KDE ab.

**Sprache:** Deutsch oder Englisch, standardmäßig nach der Systemsprache; umstellen unter Einstellungen → Sprache. / *Patina speaks German and English; it follows the system language by default (Settings → Language).*

In den **Einstellungen** (Hauptmenü ☰ oben rechts oder Strg+,) wählst du eines von 8 Farbschemata (Graphit, Patina, Nord, Dracula, Mitternacht, Wald, Hell, Papier), eine eigene Akzentfarbe, die Größe der Oberfläche, kompakte Zeilen, Vorschaubilder an/aus, die Rückfrage beim Papierkorb, den Startordner und das Terminal. Dort lässt sich auch der Cache leeren. Strg+Plus/Minus ändert die Größe ebenfalls und wird gespeichert.

Externe Werkzeuge (unter Arch/KDE vorhanden): `lsblk`/`udisksctl` (Geräte), `avahi-browse` und kio-fuse (Netzwerk), `bsdtar` (alle Formate außer ZIP/tar.gz), `pdftotext`/`pdftoppm` (PDF-Suche und
-Vorschau), `ffmpegthumbnailer` (Video-Vorschau). Fehlt ein Werkzeug, gibt es für diese Funktion eine Fehlermeldung bzw. keine Vorschau.
Werkzeuge, die fremde Dateien lesen (pdftotext, pdftoppm, ffmpegthumbnailer, bsdtar beim Entpacken), laufen mit `bwrap` (bubblewrap) abgeschirmt: ohne Netzwerk, ohne Zugriff auf Sockets unter `/run`, mit schreibgeschütztem System. Schreiben dürfen sie nur in ihren Zielordner. Ohne bwrap laufen sie normal.

Die Inhaltssuche findet Text in Textdateien, PDF, docx/xlsx/pptx, odt/ods/odp, EPUB, RTF und alten .doc/.xls/.ppt.
Ausgelesener Text und Vorschaubilder liegen in `~/.cache/patina/` (darf jederzeit gelöscht werden).
Das erste Durchsuchen vieler PDFs dauert länger, danach kommen die Treffer aus dem Cache.

**Suchindex:** Patina erfasst im Hintergrund (niedrige Priorität, Abgleich alle 3 Minuten) Dateinamen unter `~` sowie die Inhalte von Dokumenten und Text-/Code-Dateien, gespeichert in `~/.cache/patina/index`. Suchen dort antworten dann sofort. Versteckte Ordner, andere Laufwerke und Suchen mit eingeblendeten versteckten Dateien laufen weiter live. Abschaltbar unter Einstellungen → Suchindex (der gespeicherte Index wird dann gelöscht).

Das Programm läuft unter XWayland, weil winit unter Wayland keine Dateien von außen annimmt.
Mit `PATINA_WAYLAND=1` startet es nativ unter Wayland, dann aber ohne Ablegen von außen.

Die Daten liegen in `~/.config/patina/`: `config.json` enthält Einstellungen und Regeln, `tags.json` die Tags.

## Pakete bauen und installieren

`./packaging/build.sh` baut nach `dist/` (benötigt docker, für das Arch-Paket makepkg):

| System | Datei | Installieren |
|---|---|---|
| Arch, CachyOS, Manjaro, EndeavourOS | `patina-<ver>-1-x86_64.pkg.tar.zst` | `sudo pacman -U patina-*.pkg.tar.zst` |
| Debian 11+, Ubuntu 20.04+, Mint, Pop!_OS | `patina_<ver>_amd64.deb` | `sudo apt install ./patina_*.deb` |
| Fedora, RHEL/Alma/Rocky 9, openSUSE | `patina-<ver>-1.x86_64.rpm` | `sudo dnf install ./patina-*.rpm` bzw. `sudo zypper install ./patina-*.rpm` |
| alle anderen (glibc ≥ 2.30) | `patina-<ver>-x86_64-linux.tar.gz` | entpacken, `./install.sh` (oder `./install.sh --user`) |

Das Programm wird unter Debian 11 gebaut und läuft deshalb auch auf älteren Systemen. Die optionalen Werkzeuge (bsdtar, poppler, ffmpegthumbnailer, bubblewrap, udisks2, avahi, kio-fuse) sind in den Paketen als empfohlen bzw. optional eingetragen.

Symbole: [Phosphor Icons](https://phosphoricons.com) (MIT, `assets/fonts/LICENSE-phosphor.txt`).

## Lizenz

MIT – siehe [LICENSE](LICENSE).
