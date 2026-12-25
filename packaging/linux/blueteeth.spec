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
# libusb, for the software node, is found by rpmbuild.
# The tray loads these by name when it starts, which rpmbuild can't see.
Requires:       libX11
Requires:       libX11-xcb
Requires:       libXcursor
Requires:       libXi
Requires:       libxkbcommon-x11
Recommends:     libnotify
# Automations: which programs have a window, and which is in full screen.
Recommends:     xprop
Recommends:     xdg-utils

%description
Blueteeth presents Bluetooth controllers and other devices, connected through
small Blueteeth nodes around the home, as if they were plugged into this
computer, and hands them between nodes as you move. This package holds the
service (a systemd system service, started at boot), the tray icon and the firmware for the
nodes.

%install
cp -a %{blueteeth_stage}/. %{buildroot}/

%post
# The service is a system service, as its own user, started at boot: set up
# so when it's installed, and left as the owner has it on an upgrade.
# Before 0.3.1 it was a user service enabled for everyone: no longer, so
# coming from there counts as an install.
first=no
if [ $1 -eq 1 ] || [ -L /etc/systemd/user/default.target.wants/blueteeth.service ]; then
    first=yes
fi
systemctl --global disable blueteeth.service >/dev/null 2>&1 || :
rm -f /etc/systemd/user/default.target.wants/blueteeth.service
systemd-sysusers blueteeth.conf >/dev/null 2>&1 || :
udevadm control --reload-rules >/dev/null 2>&1 || :
for vendor in 1209 2c0a 14b0 0bda 2357 0b05 7392 2b89 2550 6655; do # as in the udev rules
    udevadm trigger --subsystem-match=usb --attr-match=idVendor=$vendor >/dev/null 2>&1 || :
done
modprobe vhci-hcd >/dev/null 2>&1 || :
if [ $first = yes ]; then
    systemctl enable blueteeth.service >/dev/null 2>&1 || :
fi
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || :
    # Started now, or if it's running, restarted on the new version.
    if [ $first = yes ]; then
        systemctl restart blueteeth.service >/dev/null 2>&1 || :
    else
        systemctl try-restart blueteeth.service >/dev/null 2>&1 || :
    fi
fi

%preun
if [ $1 -eq 0 ]; then
    systemctl disable blueteeth.service >/dev/null 2>&1 || :
    if [ -d /run/systemd/system ]; then
        systemctl stop blueteeth.service >/dev/null 2>&1 || :
        systemctl stop 'blueteeth-usbip@*.service' 'blueteeth-wifi-quiet@*.service' >/dev/null 2>&1 || :
    fi
fi

%postun
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || :
fi
udevadm control --reload-rules >/dev/null 2>&1 || :

%files -f %{blueteeth_filelist}
