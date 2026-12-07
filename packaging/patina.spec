Name:           patina
Version:        @VER@
Release:        1
Summary:        @DESC@
License:        MIT
BuildArch:      x86_64
AutoReqProv:    no
# Sonames statt Paketnamen: gilt für Fedora, RHEL-Klone und openSUSE gleichermaßen
Requires:       libc.so.6(GLIBC_2.30)(64bit), libgcc_s.so.1()(64bit)
Requires:       libGL.so.1()(64bit), libEGL.so.1()(64bit), libwayland-client.so.0()(64bit)
Requires:       libxkbcommon.so.0()(64bit), libxkbcommon-x11.so.0()(64bit)
Requires:       libX11.so.6()(64bit), libX11-xcb.so.1()(64bit), libXcursor.so.1()(64bit), libXrandr.so.2()(64bit), libXi.so.6()(64bit)
Recommends:     /usr/bin/bsdtar, /usr/bin/pdftotext, /usr/bin/pdftoppm, /usr/bin/ffmpegthumbnailer, /usr/bin/rsvg-convert, /usr/bin/bwrap
Recommends:     /usr/bin/udisksctl, /usr/bin/avahi-browse, /usr/bin/xdg-open

%description
Tabs, Drag & Drop, Farb-Tags, Echtzeitsuche in Namen und Inhalten
(auch PDF und Office), Vorschaubilder, Packen/Entpacken, Geräte und
Netzwerk, Automatisierungen und Farbschemata.

%install
cp -a %{stage}/usr %{buildroot}/

%files
/usr/bin/patina
/usr/share/applications/patina.desktop
/usr/share/icons/hicolor/*/apps/patina.*
/usr/share/doc/patina
/usr/share/licenses/patina
