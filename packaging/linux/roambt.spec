# Roam BT .rpm (docs/packaging.md). Built by build-packages.sh from files it
# has already compiled and laid out (roambt_stage), so this spec only
# packages them: rpmbuild -bb with the roambt_* macros defined.
%global debug_package %{nil}

Name:           roambt
Version:        %{roambt_version}
Release:        1%{?dist}
Summary:        %{roambt_summary}
License:        MIT
URL:            https://github.com/slevin22/Roam-BT
# The package was called roamba before the rename (docs/rename.md): this one
# replaces it on upgrade.
Obsoletes:      roamba < %{roambt_version}
Provides:       roamba = %{roambt_version}
ExclusiveArch:  x86_64
Requires:       systemd
Requires:       polkit
Requires:       usbip
Requires:       kmod
Recommends:     libnotify
Recommends:     xdg-utils

%description
Roam BT presents Bluetooth controllers and other devices, connected through
small Roam BT nodes around the home, as if they were plugged into this
computer, and hands them between nodes as you move. This package holds the
service (a systemd user service), the tray icon and the firmware for the
nodes.

%install
cp -a %{roambt_stage}/. %{buildroot}/

%post
# The service runs as each user, from their own systemd manager.
systemctl --global enable roambt.service >/dev/null 2>&1 || :
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || :
fi
udevadm control --reload-rules >/dev/null 2>&1 || :
udevadm trigger --subsystem-match=usb --attr-match=idVendor=1209 >/dev/null 2>&1 || :
modprobe vhci-hcd >/dev/null 2>&1 || :

%preun
if [ $1 -eq 0 ]; then
    if [ -d /run/systemd/system ]; then
        systemctl stop 'roambt-usbip@*.service' >/dev/null 2>&1 || :
    fi
    systemctl --global disable roambt.service >/dev/null 2>&1 || :
fi

%postun
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || :
fi
udevadm control --reload-rules >/dev/null 2>&1 || :

%files -f %{roambt_filelist}
