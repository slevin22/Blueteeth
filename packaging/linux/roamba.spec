# Roamba .rpm (docs/packaging.md). Built by build-packages.sh from files it
# has already compiled and laid out (roamba_stage), so this spec only
# packages them: rpmbuild -bb with the roamba_* macros defined.
%global debug_package %{nil}

Name:           roamba
Version:        %{roamba_version}
Release:        1%{?dist}
Summary:        %{roamba_summary}
License:        MIT
ExclusiveArch:  x86_64
Requires:       systemd
Requires:       polkit
Requires:       usbip
Requires:       kmod
Recommends:     libnotify
Recommends:     xdg-utils

%description
Roamba presents Bluetooth controllers and other devices, connected through
small Roamba nodes around the home, as if they were plugged into this
computer, and hands them between nodes as you move. This package holds the
service (a systemd user service), the tray icon and the firmware for the
nodes.

%install
cp -a %{roamba_stage}/. %{buildroot}/

%post
# The service runs as each user, from their own systemd manager.
systemctl --global enable roamba.service >/dev/null 2>&1 || :
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || :
fi
udevadm control --reload-rules >/dev/null 2>&1 || :
udevadm trigger --subsystem-match=usb --attr-match=idVendor=1209 >/dev/null 2>&1 || :
modprobe vhci-hcd >/dev/null 2>&1 || :

%preun
if [ $1 -eq 0 ]; then
    if [ -d /run/systemd/system ]; then
        systemctl stop 'roamba-usbip@*.service' >/dev/null 2>&1 || :
    fi
    systemctl --global disable roamba.service >/dev/null 2>&1 || :
fi

%postun
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || :
fi
udevadm control --reload-rules >/dev/null 2>&1 || :

%files -f %{roamba_filelist}
