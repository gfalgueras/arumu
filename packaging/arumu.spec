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
install -Dm755 %{_sourcedir}/arumu %{buildroot}%{_prefix}/libexec/arumu/arumu
mkdir -p %{buildroot}%{_bindir}
ln -s ../libexec/arumu/arumu %{buildroot}%{_bindir}/arumu
install -Dm644 %{_sourcedir}/arumu.desktop %{buildroot}%{_datadir}/applications/arumu.desktop
install -Dm644 %{_sourcedir}/icon-256.png \
    %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/arumu.png

# The Electron packages (1.0.x) delete /usr/bin/arumu when uninstalled, also on
# an upgrade, and that runs after the new files are in place. This runs last.
%posttrans
if command -v update-alternatives >/dev/null 2>&1; then
    update-alternatives --remove arumu /opt/Arumu/arumu >/dev/null 2>&1 || :
fi
ln -sfn ../libexec/arumu/arumu %{_bindir}/arumu

%files
%{_bindir}/arumu
%{_prefix}/libexec/arumu
%{_datadir}/applications/arumu.desktop
%{_datadir}/icons/hicolor/256x256/apps/arumu.png
