# Live sitting — the loop steps a headless shell cannot run (TASK-2.4.1, TASK-2.4.2)

A headless GNOME Shell delivers no keyvals and no clipboard offers to a client, so these steps run once on the live GNOME 50 session. A session may drive them through `org.gnome.Mutter.RemoteDesktop` (keys) and `org.gnome.Mutter.ScreenCast` (screenshots) with `tests/e2e/live-drive.js`; the top-bar indicator's ■ stops it at any time. Evidence goes to `verification-archive/<date>_Phase-2.4/`.

## P0 — the installed parts are the repo's

1. `diff -rq ~/.local/share/gnome-shell/extensions/linuxxy@smlblr.github.io gnome-extension/linuxxy@smlblr.github.io` lists only `schemas/gschemas.compiled`.
2. The session was logged into after the last `scripts/install-extension.sh` (an extension reloads only at login).
3. The app runs from this checkout on a throwaway store: `XDG_DATA_HOME=$(mktemp -d) RUST_LOG=linuxxy=debug,info target/debug/linuxxy`.

## E6 — paste into every installed matrix app (PROJECT-PLAN §17.3, C-031)

For each app: open a fresh window, copy the row's canary with `wl-copy`, focus the app, Alt+V, type the canary's first word, Alt+Return. Record in `e6-matrix.md`: app, app id / WM class (the app log's `shortcut event received` line), combo (`write-back offered` / paste line), the `ReturnFocusAndPaste` result, and a screenshot showing the canary in the window the popup came from.

| App | Expected combo |
|---|---|
| GNOME Text Editor | `shift-insert` |
| gedit (GTK 3) | `shift-insert` |
| Firefox | `shift-insert` |
| Google Chrome (stands in for Chromium) | `shift-insert` |
| VS Code (Electron) | `shift-insert` |
| LibreOffice Writer | `shift-insert` |
| Ptyxis | `ctrl-shift-insert` |
| GNOME Terminal | `ctrl-shift-insert` |
| xterm (XWayland; `XTerm*selectToClipboard: true`, MC-06) | `ctrl-shift-insert` |
| Files (a copied file pasted into another folder) | `shift-insert` |

kitty, Telegram Desktop and Chromium proper are not installed and stay unverified (C-031).

## The live steps of E2, E3, E4, E7

- **E2:** copy a bold word in Firefox, then in Google Chrome; Alt+V → Alt+Shift+Return into Ptyxis: the terminal shows the plain text.
- **E3:** Print Screen → copy the screenshot to the clipboard; Alt+V: the first row shows a thumbnail and `Image · W×H`.
- **E4:** copy two files in Files; Alt+V → Return; open another folder in Files, Ctrl+V: both files appear.
- **E7:** Alt+P on a row: it moves to the pins with a letter; Ctrl+⟨letter⟩ then Ctrl+V in Text Editor pastes it; Alt+⟨letter⟩ pastes it directly; Alt+1 pastes the first unpinned row.

## R-01 and §15 items 7, 19

- **R-01 (MC-20 step 2):** Alt+V, release Alt, Alt+V again → the popup closes. Hold Alt, press V twice → the selection moves to the second row; release Alt → it is selected.
- **§15 item 7:** open the popup from a Text Editor window, close that window (its token now names nothing), Alt+Return → the notification "Copied — press Ctrl+V to paste"; Ctrl+V elsewhere pastes the item.
- **§15 item 19 (MC-15):** lock the screen, press Alt+V: nothing opens. Only the user unlocks; a session never types a password.

## TASK-2.3.3-R4 — MC-21's footer step again

With the preview open automatically, move the pointer down over *Clear*, *Preferences…*, *About*, *Quit* and back, then type a letter: the selection never sits on a disabled row, the window returns to the list width, and the letter appears in the search field. The app's debug lines (`footer hover`, `preview opening`, `preview closed`) carry the widths and the focus widget.

## TASK-2.4.2 — Return → paste delivered, 100 runs

`scripts/measure-popup.sh --live-paste` with `LINUXXY_DEBUG_TIMING=1`: 100 × (Alt+V → Alt+Return) into a gedit window the script starts and later stops by its PID; the app's `timing paste` lines give the spans.
