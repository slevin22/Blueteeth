# Blueteeth .rpm (docs/packaging.md). Built by build-packages.sh from files it
# has already compiled and laid out (blueteeth_stage), so this spec only
# packages them: rpmbuild -bb with the blueteeth_* macros defined.
%global debug_package %{nil}

Name:           blueteeth
Version:        %{blueteeth_version}
Release:        1%{?dist}
Summary:        %{blueteeth_summary}
License:        GPL-3.0-only
URL:            https://github.com/slevin22/Blueteeth
# The package was called roambt, and roamba before that (docs/rename.md):
# this one replaces them on upgrade.
Obsoletes:      roambt <= %{blueteeth_version}
Provides:       roambt = %{blueteeth_version}
Obsoletes:      roamba < %{blueteeth_version}
Provides:       roamba = %{blueteeth_version}
ExclusiveArch:  x86_64
Requires:       systemd
Requires:       polkit
Requires:       usbip
Requires:       kmod
Recommends:     libnotify
Recommends:     xdg-utils

%description
Blueteeth presents Bluetooth controllers and other devices, connected through
small Blueteeth nodes around the home, as if they were plugged into this
computer, and hands them between nodes as you move. This package holds the
service (a systemd user service), the tray icon and the firmware for the
nodes.

%install
cp -a %{blueteeth_stage}/. %{buildroot}/

%post
# The service runs as each user, from their own systemd manager.
systemctl --global enable blueteeth.service >/dev/null 2>&1 || :
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || :
fi
udevadm control --reload-rules >/dev/null 2>&1 || :
udevadm trigger --subsystem-match=usb --attr-match=idVendor=1209 >/dev/null 2>&1 || :
modprobe vhci-hcd >/dev/null 2>&1 || :

%preun
if [ $1 -eq 0 ]; then
    if [ -d /run/systemd/system ]; then
        systemctl stop 'blueteeth-usbip@*.service' >/dev/null 2>&1 || :
    fi
    systemctl --global disable blueteeth.service >/dev/null 2>&1 || :
fi

%postun
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || :
fi
udevadm control --reload-rules >/dev/null 2>&1 || :

%files -f %{blueteeth_filelist}
