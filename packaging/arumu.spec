# Packages an already built binary; see `scripts/dev package`.
%global debug_package %{nil}
%global __strip /bin/true

Name:           arumu
Version:        %{arumu_version}
Release:        1%{?dist}
Summary:        SQL manager for MySQL, MariaDB, PostgreSQL and SQLite
License:        ISC
# Loaded at run time, so not found by the automatic dependencies.
Requires:       fontconfig
Requires:       libwayland-client
Requires:       libxkbcommon
Requires:       libxkbcommon-x11
Requires:       libxcb
Requires:       vulkan-loader

%description
Arumu is a desktop SQL manager for MySQL, MariaDB, PostgreSQL and SQLite.

%install
install -Dm755 %{_sourcedir}/arumu %{buildroot}%{_bindir}/arumu
install -Dm644 %{_sourcedir}/arumu.desktop %{buildroot}%{_datadir}/applications/arumu.desktop
install -Dm644 %{_sourcedir}/icon-256.png \
    %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/arumu.png

%files
%{_bindir}/arumu
%{_datadir}/applications/arumu.desktop
%{_datadir}/icons/hicolor/256x256/apps/arumu.png
