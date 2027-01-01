#!/usr/bin/env bash
# Sourced by the KDE checks: real input, screenshots and the popup's geometry (TASK-5.2.2).
# Needs KDE_INPUT, the built tests/support/kde-input binary.

# KWin offers fake input and screenshots only to an executable a .desktop file names. Waits until it does.
kde_input_allow() {
    mkdir -p "$XDG_DATA_HOME/applications"
    printf '%s\n' '[Desktop Entry]' 'Type=Application' 'Name=kde-input' "Exec=$KDE_INPUT" 'NoDisplay=true' \
        'X-KDE-Wayland-Interfaces=org_kde_kwin_fake_input' 'X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2' \
        >"$XDG_DATA_HOME/applications/kde-input.desktop"
    local _
    for _ in $(seq 1 50); do
        "$KDE_INPUT" do move 5 5 2>/dev/null && return 0
        sleep 0.2
    done
    echo "KWin never offered fake input to $KDE_INPUT" >&2
    return 1
}

# kde_watch <log>: appends the popup's geometry and window activations to <log>; sets WATCH_PID.
kde_watch() {
    local support
    support="$(dirname "$(realpath "${BASH_SOURCE[0]}")")"
    "$KDE_INPUT" watch >"$1" 2>/dev/null &
    WATCH_PID=$!
    gdbus wait --session --timeout 5 org.example.CoppyWatch
    gdbus call --session --dest org.kde.KWin --object-path /Scripting \
        --method org.kde.kwin.Scripting.loadScript "$support/kde-watch.js" coppy-watch >/dev/null
    gdbus call --session --dest org.kde.KWin --object-path /Scripting --method org.kde.kwin.Scripting.start >/dev/null
}
