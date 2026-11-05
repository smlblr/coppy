# Live sitting — the loop steps a headless shell cannot run (TASK-2.4.1, TASK-2.4.2)

A headless GNOME Shell delivers no keyvals and no clipboard offers to a client, so these steps run once on the live GNOME 50 session. A session drives them with the user's `live-drive-desktop` skill (its "Live drive" top-bar item pauses and stops it; the user's decision, 2026-11-05), not with `tests/e2e/live-drive.js`, which offers no pause and only GNOME's ■ to stop. `live-drive.js` stays for the scripted runs that call it (`scripts/measure-popup.sh --live-paste`). It holds `~/.cache/live-drive.lock` while it runs, the lock other screen drivers on this desktop take, and refuses (exit 75, naming the holder) when another driver has the screen. Evidence goes to `verification-archive/<date>_Phase-2.4/`.

## P0 — the installed parts are the repo's

1. `diff -rq ~/.local/share/gnome-shell/extensions/coppy@smlblr.github.io gnome-extension/coppy@smlblr.github.io` lists only `schemas/gschemas.compiled`.
2. The session was logged into after the last `scripts/install-extension.sh` (an extension reloads only at login).
3. The app runs from this checkout on a throwaway store: `XDG_DATA_HOME=$(mktemp -d) RUST_LOG=coppy=debug,info target/debug/coppy`.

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

`scripts/measure-popup.sh --live-paste` with `COPPY_DEBUG_TIMING=1`: 100 × (Alt+V → Alt+Return) into a gedit window the script starts and later stops by its PID; the app's `timing paste` lines give the spans.

## TASK-2.3.4-R6 — the list keeps its width while the preview opens, closes and changes item

Run the popup with items of every kind (short and 120-line text, an image, a long path, a hex colour). With the pointer near the left edge (the pane opens right) and again near the right edge (it opens left), drive: `rec <dir> 340`, Alt+V, wait for the automatic preview, Down through every row, Ctrl+Space (close), Ctrl+Space (open), Ctrl+Space and Ctrl+Space again within 150 ms, Ctrl+Space; close with Alt+V, never Escape (focus may be on another app). Then `gjs -m tests/e2e/row-extent.js <dir> 205 68 20 | uniq -f1 -c` (the selected row's accent colour on Ubuntu's orange): every line shows the same width and the same list edge (the right edge for a right pane, the left edge for a left pane). Measured 2026-10-29: 444 px in every frame, edges 797 and 1324; before the fix 844, 1357 and 919 px. An occasional line starting at x=4 is the dock's orange icon on the same row, not the list.
