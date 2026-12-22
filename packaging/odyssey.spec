Name: odyssey
Version: %{odyssey_version}
Release: 1%{?dist}
Summary: Native GTK file manager
License: GPL-3.0-only
URL: https://github.com/Kochi-Labs/odyssey
Recommends: gvfs
Recommends: gvfs-smb
%global debug_package %{nil}

%description
Browse folders and network shares, search files and manage transfers.

%install
cp -a "%{odyssey_stage}/usr" "%{buildroot}/"

%files
%{_bindir}/odyssey
%{_datadir}/applications/io.github.kochi_labs.Odyssey.desktop
%{_datadir}/dbus-1/services/io.github.kochi_labs.Odyssey.service
%{_datadir}/icons/hicolor/scalable/apps/io.github.kochi_labs.Odyssey.svg
%{_datadir}/metainfo/io.github.kochi_labs.Odyssey.metainfo.xml
%{_datadir}/xfce4/helpers/odyssey.desktop
%license %{_datadir}/doc/odyssey/copyright
