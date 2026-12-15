#!/bin/sh
# Run only from the checkout after the unprivileged build and tests.
set -eu
PATH=/usr/bin:/bin:/usr/sbin:/sbin
export PATH
label=local.orbit.lid
bin=/Library/PrivilegedHelperTools/$label
plist=/Library/LaunchDaemons/$label.plist
case "${2:-}" in ''|0|*[!0-9]*) exit 2;; esac
[ "$(id -u)" = 0 ] && [ "$2" = "$SUDO_UID" ] || exit 2
case "$1" in install|uninstall) ;; *) exit 2;; esac
if [ -e /var/db/orbit-lid.active ]; then
    echo 'Turn off closed-lid mode and verify normal sleep before changing the service.' >&2
    exit 1
fi
if launchctl print "system/$label" >/dev/null 2>&1; then
    launchctl bootout "system/$label"
fi
if [ -e /var/db/orbit-lid.active ]; then
    launchctl bootstrap system "$plist"
    echo 'A session just started. Restoring sleep. Retry after checking My Mac.' >&2
    exit 1
fi
if [ "$1" = uninstall ]; then
    rm -f "$plist" "$bin" /var/run/orbit-lid.sock
    exit 0
fi
install -o root -g wheel -m 755 target/orbit-lid "$bin"
umask 022
cat > "$plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>Label</key><string>$label</string>
<key>ProgramArguments</key><array><string>$bin</string><string>$2</string></array>
<key>KeepAlive</key><true/>
<key>ThrottleInterval</key><integer>3</integer>
<key>ExitTimeOut</key><integer>25</integer>
</dict></plist>
PLIST
plutil -lint "$plist"
launchctl bootstrap system "$plist"
for n in 1 2 3 4 5; do
    if [ -S /var/run/orbit-lid.sock ]; then echo 'Orbit lid helper installed. Mode is off.'; exit 0; fi
    sleep 1
done
echo 'Helper unavailable. Check sudo launchctl print system/local.orbit.lid' >&2
exit 1
