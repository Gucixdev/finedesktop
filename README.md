# finedesktop-rs

Minimal, keyboard-first Wayland desktop in Rust on [smithay](https://github.com/Smithay/smithay).
Smithay is vendored in `vendor/smithay` on purpose: the whole stack stays readable and patchable.

## Run (nested in a window, for development)

    cargo run -- -c foot          # FD_MOD=alt cargo run  when the host compositor eats Super

## Install

    ./install            # build, then replace ~/.local/bin/finedesktop; the previous one stays as finedesktop.old
    ./install rollback   # put the previous one back (from a text console, if the new one does not come up)

Nothing is restarted: the new binary is used from the next login. A failed build changes nothing. The status bar is the
exception, see below.

## Console login instead of SDDM

`finedesktop qlogin` is the login panel on a text console (`src/components/qlogin.rs`): `log`, `pwd`, `wrong!` in red.
PAM's `login` service checks the password and opens the session, so logind or elogind registers it as for any console
login. Then it runs a session from `/usr/share/wayland-sessions`, or the shell.

    cargo build --release --offline --locked -p finedesktop   # as yourself
    su -c './install qlogin try'    # on tty4 only (Ctrl+Alt+F4); SDDM is not touched
    su -c './install qlogin use'    # from the next boot: SDDM off, the console login on tty1
    su -c './install qlogin undo'   # from the next boot: SDDM back

`contrib/finedesktop-qlogin@.service` is its systemd unit, one instance per tty; `./install qlogin` copies it to
`/etc/systemd/system`. It runs as root from `/usr/local/bin/finedesktop-qlogin`, a copy only root can write; after a new build, run `try` or
`use` again to update it. Keys: Tab moves between `log` and `pwd`, Ctrl+U clears the field, Ctrl+C clears both, Ctrl+D
with both empty leaves, Ctrl+S asks for the session after the password. Without Ctrl+S it starts the last one used,
else `finedesktop`. The last name and session are kept in `/var/lib/finedesktop-qlogin/last`.

In a first trial from a running desktop, pick `shell` with Ctrl+S (two desktops of one user share the control socket
and the saved session), then check `loginctl session-status` shows `seat0` and `tty4`.

Not there, unlike a display manager or the C `qlogin`: X11 sessions, entries in utmp, wtmp and lastlog (only what PAM
records itself), custom sessions from `~/.config`.

If the screen stays empty after `use`: another console (Ctrl+Alt+F2), log in, `su -c './install qlogin undo'`, reboot.

Checks that need no root: `tests/install-qlogin.sh` (the installer, against a scratch folder and a fake `systemctl`)
and `python3 -I tests/qlogin-pty.py target/release/finedesktop` (the built login on a pseudo terminal, with a made-up
PAM stack).

## Layouts

Pure geometry in `src/components/engine/layout_engine.rs` (unit-tested, no smithay types):
`tile` `float` `monocle` `list` `grid` `stack` `tab` `spiral` (Fibonacci; `mfact 0.62` is the golden one). New layout = one enum variant + one `match` arm.
`list` was `deck` (the old name still works in configs and ctl): the master on the left, one window of the rest on the right.

On a Steam Deck (DMI product Jupiter or Galileo, or `FD_PROFILE=steamdeck`) `src/steamdeck.conf` is applied after the defaults: doubled font, tall tab bars, `list` layout, 4 workspaces, phone-like trackpads, brightness keys, battery in the bar. Your own config still wins. Not run on a real Deck yet.
Layouts parked for later live in `src/unused/screen_mode/`.

### Layouts as files

A layout can be a text file, `~/.config/finedesktop/layouts/NAME.layout` (name: `a-z 0-9 - _`, not the name of a built-in one),
written as formulas. There is no restart and no build: the folder is looked at once a second, a new file is a layout then
(`finedesktop ctl layouts`, the Layout menu), and a file that is edited is applied to the windows that use it at once.
`finedesktop ctl layout NAME` picks it, `next`/`prev` walk the built-in ones and then the files, `layout = NAME` in the config
starts new workspaces with it, `ctl layout reload` looks at the folder now. An error in a file (the line number is in the log
and in a notification) keeps the version that ran before; a formula that gives no number for some window shows `tile` for that
call. The examples in `examples/layouts/` (`center` `dwindle` `columns` `rows` `mastertop` `focus` `spread` `masterstack` `mastertabs` `tabs` `gridtree`) are copied by
`./install` when the name is free; they are the best way to learn it, each is a few lines.

A file is lines `NAME = EXPRESSION`; `#` starts a comment. The layout says, for window `i`, where it goes:

```
# columns: every window the full height, side by side
grid.cols = n
grid.rows = 1
leaf.x = i
leaf.y = 0
```

Three ways to say it, one per file:

* **Rectangles**: the lines `x y w h` (per window; `visible` default 1, `float` default 0 = leave the window alone, `inset`
  default `gap` = the margin taken off every side).
* **Cells**: `grid.cols grid.rows` (once) and `leaf.x leaf.y` (column and row of the window, from 0), `leaf.w leaf.h` (cells it
  spans, default 1). The cells are cut like the built-in layouts cut them, so edges differ by at most a pixel.
* **A tree**: lines about `branch.*` describe how one branch splits in two (like bspwm): `branch.dir` (0 side by side, 1 one above
  the other), `branch.ratio` (the share of the first part, default `mfact`), `branch.first` (how many leaves the first part holds,
  default 1). The same lines run for every branch with its own `branch.x branch.y branch.w branch.h branch.depth branch.leaves`;
  a branch of one leaf is a leaf, and `each` lines (below) run for it. At most 512 windows.
  **Primitives**: `branch.kind` (default 0 = split in two) lays all the leaves of a branch out at once: 1 rows, 2 columns,
  3 grid (the built-in grid), 4 tabs (every window in the whole place, only the focused one shown), 5 float (the windows
  are left alone). They compose with the split: master and stack is "split the root, rows for the rest"
  (`branch.kind = if(branch.depth == 0, 0, 1)`, `examples/layouts/masterstack.layout`), master and tabs is the same with 4, a
  grid next to a master with 3. Classic tiling, floating, tabbed, master/stack and grid are each one or two lines.

Known to every line: `ax ay aw ah` (the free area, also `screen.x screen.y screen.w screen.h`), `n` (windows that take a tile,
also `leaves`), `f` (the focused one, 0 based, also `focus`), `nmaster mfact gap bar_h` (`ctl mfact`, `ctl nmaster`),
`monitor` `workspace` (their numbers), `pi`. Per window also `i` (also `leaf`). More lines:

* `NAME = e` is computed once, before the windows (it cannot use `i`); `each NAME = e` for every window, in order.
* `state NAME = e` is a variable that lives through the windows (its first value is computed once) and `next NAME = e` sets it
  after each window; all `next` lines see the values from before. That is how a spiral says "what is left" (see the test
  `a_spiral_through_state` in `src/components/layoutfile.rs`, which says the built-in spiral in 14 lines).
* `branch NAME = e` is an intermediate value for branches only.
* `bar.x bar.y bar.w bar.h` (all four, once) draw a tab bar there; `bar.kind = 1` makes it rows.
* Operators `+ - * / %` (`%` and `mod` never go negative), `< <= > >= == !=`, `&& || !` (true is 1, false 0), parentheses;
  functions `min max abs floor ceil round sqrt pow clamp(x, lo, hi) if(c, a, b) cut(total, count, k) mod sin cos`. `if` computes
  both sides, so `if(n == 0, 0, 1 / n)` is fine but a side that is never chosen may not be a number. `cut(total, count, k)` is the
  edge `k` of `count` equal parts, to the nearest pixel.
* A name must be defined on an earlier line; the desktop's names cannot be set; 16 KiB, 300 lines, expressions nested 48 deep.

Tested: `cargo test` (the primitives, the grid and the spiral written as files give the built-in rectangles for 0..17 windows and two gaps; every
example covers the area with no gap and no overlap for 1..12 windows; errors name the line; a failing formula is an error, not a
crash) and `tests/vm-layout` (19 checks: a file written while the desktop runs, an edit, a broken edit, a tree, cells, a file
that goes away, the pid of the desktop unchanged). Not modelled in Lean: the evaluator is host code, the engine and its proofs are
untouched.

## Keys (Mod = Super, or Alt with `FD_MOD=alt`)

| key | action |
|---|---|
| Mod+Return / Mod+W | terminal (`$TERMINAL`, default foot) / launcher (sections Aplikacje, Zasilanie, Backup, Polecenia; type to filter, unmatched text runs as typed) |
| Mod+Shift+W | the menu (apps, games, clipboard, calculator, settings) |
| Mod+Q, Mod+Shift+C | close focused |
| Mod+Shift+Q | quit |
| Mod+J / Mod+K | focus next / previous |
| Mod+Shift+Return | move focused to master |
| Mod+Space / Mod+Shift+Space | next / previous layout |
| Mod + left / right mouse button, drag | move the window under the pointer / resize it by the corner nearest to the pointer (a tiled window turns floating and keeps its size; `Mod` here is always Super) |
| Mod+T F M D G S Y R | tile float monocle list grid stack tab spiral |
| Mod+H / Mod+L | master width - / + |
| Mod+I / Mod+Shift+I | more / fewer masters |

## State

Works nested (winit backend): tiling verified with two real foot clients.
Not done yet: DRM/libinput backend (real session), drawing the tab/stack bar, tags/workspaces,
layer-shell (bar, menu), per-output layouts, config file, hooks.
Key actions are wired but only the layout math is covered by tests (`cargo test`).

A real DRM session with two screens, away from your own desktop: `./devqemu` runs the desktop in a QEMU window (this machine's kernel, no image to keep), and `SCRIPT=tests/vm-two-monitors OUTPUTS=2 ./devqemu headless` runs a script in the guest against two virtual monitors with no window: `ctl open mon=right|left`, `ctl win ID move`, the wake-ups of an idle desktop, the menu animation, and a PNG of each screen in `.devqemu/shot-N.png`. `BIN=path` tests another build (the installed one, the `.old` one). It needs `qemu`, `socat`, `busctl` and `dbus-daemon`, and `/dev/kvm`.

## Using it

```
./target/release/finedesktop          # on a tty: DRM + libinput via seatd; inside another compositor: a window
finedesktop ctl theme list|NAME       # look: dwl zen matrix catpuccino dracula steam official-dark official-light
finedesktop ctl mode list|NAME|off    # behaviour: gamemode ecomode afkmode (nightmode/daymode also change the theme, optional)
finedesktop ctl bar toggle|top|bottom|off|restart
finedesktop ctl layout NAME|next|prev|reload   # a built-in layout or layouts/NAME.layout; `ctl layouts` lists them
finedesktop ctl emit NAME TEXT        # a user event for hooks and subscribers
finedesktop ctl subscribe             # one line per event: start open close focus title tag layout output theme mode reload user minute
```

Config dir: `$FD_CONFIG_DIR` or `~/.config/finedesktop/`: `config`, `themes/NAME`, `mode/NAME`, `hooks/on-<event>` (executable,
started in the background with `FD_*` variables), `widgets/NAME` (executable, shown in the bar when its name is in
`bar_left` / `bar_center` / `bar_right`), `segment = NAME SECONDS COMMAND` in the config. Examples are in `examples/`.
The bar has three zones that never overlap: `bar_left` (default `tags layout notify`), `bar_center` (`date time`, always whole and in the middle, it slides toward the side with spare room) and `bar_right` (the statistics). What does not fit is dropped: the end of the left zone first (the notification), then the inner end of the right zone. Code: `src/components/barfit.rs`.
The bar is its own program, `finedesktop bar`, a layer-shell client that the desktop starts and starts again when it dies. After changing how the bar looks or what it samples: `./install`, then `finedesktop ctl bar restart`; windows stay, no relogin. A change in what the desktop tells it (`ctl state bar`: workspaces, layout, notification, volume, settings) still needs the new desktop. `ctl subscribe bar` is one line whenever something on a bar may have changed. `bar_process = off` or `ctl disable bar` draws it inside the desktop instead, which also happens after the program dies three times in a row. Code: `src/components/barproc.rs`, drawing in `src/components/bar.rs`.

The launcher can be its own program too, `finedesktop launcher` (`launcher_process`, on by default; `off` brings back the menu panel as the launcher): a layer-shell panel with the keyboard to itself, listing your apps with icons, power, backup jobs, files and every command on PATH, filtered as you type; Enter runs the row, Esc closes. Super+W (`ctl menu launch`) starts it and stops it again. It lives for one use, so a new build is used at the next key press, with no restart. A sum typed in it (`2+3*4`) gets a Calculator row on top, Enter copies the result; a text of two letters or more also lists the newest matching entries of the clipboard history (cliphist), Enter copies one back; the wheel scrolls and a click runs a row. With no text, the two sound sliders sit on top (Left/Right: 5 %, Enter mutes; the cursor starts on the first app). Code: `src/components/launchproc.rs`.

The settings panel is its own program as well, `finedesktop settings` (`settings_process`, on by default; `off` makes the desktop draw it). Opening Settings (or anything under it) starts it; it draws the same panel, and every key, click and wheel step goes back to the desktop as a `ctl menu` line, so the desktop keeps the state and a changed setting applies at once. A new build is used at the next open, with no relogin. If the program dies the desktop draws the panel itself within a second. `ctl menu view` prints what the program draws. Code: `src/components/setproc.rs`.

Desktop icons: `desktop_icons = on` (Settings > General, off by default) shows the folder `~/Desktop` (or `XDG_DESKTOP_DIR`, or the `user-dirs.dirs` line) as icons on the wallpaper, top left under the bar, folders first; double-click opens one (`.desktop` files run, the rest goes to `xdg-open`). It is its own program, `finedesktop desktop`, on the background layer, started and revived by the desktop; the welcome panel stays away from empty workspaces while it is on. Code: `src/components/deskproc.rs`. The grid is modelled in Lean 4 (`lean4/`: cells never overlap, a click on a cell finds its icon, cells stay inside the surface); `lean4/run` proves it, audits the axioms and diffs the Rust against the model over 112k cases.

The tile and grid layouts cut a column into whole pixels at the nearest edges (`cut` in `engine/src/layout_engine.rs`). `julia/run` holds that to the optimum found by JuMP + HiGHS (devframework's `Opt.layout`) over 932 height x window-count cases: it was worse than the optimum in 547 of them, by up to 1.5 px, before the nearest-edge rule, and is optimal in all 932 now. `lean4/` proves the rule for every size (edges from 0 to the total, never backwards, no whole pixel nearer) and `lean4/run` diffs the Rust against the Lean model.
Built-in bar items: `cpu gpu ram vram swap` (numbers), `cpu-graph gpu-graph ram-graph vram-graph swap-graph` (percentage plus the last 30 samples as a mini graph), `disk` (free space) and `disk-bar` (used, as a bar) of the filesystem named by `disk = PATH`, `disks` (every real disk: name, used %, fill bar; a device mounted several times counts once) and `stats` = `cpu-graph gpu-graph ram-graph vram-graph swap-graph disks` in one word (`bar_right = stats clock`). Every percentage and graph column is normal below 60%, the theme's `warn` (yellow, theme key `warn = #rrggbb`) from 60% and `err` (red, theme key `err = #rrggbb`; the old name `urgent` still reads) from 90%. Code: `src/components/stats.rs`.
Idle: event driven. An output with nothing to show schedules nothing; after every turn of the event loop (a protocol request, input, a `ctl` command, a timer, a pipe) it is looked at once (`turn` in `src/components/compositor_drm.rs`), and a frame on its way is left to its vblank. The component clock sleeps until the next second is due and runs every 16 ms only while something wants frames (a held menu key, an `update`, `fixupdate` or `bar` listener, a component's `wants_frames`). So an idle desktop wakes about once a second (the `tick`, the `minute` hook, the idle lock timer); before it polled every 16 ms, then every 100 ms. The pacing of `max_fps` (`pace_wait`, `idle_poll`, used for the retry after a draw error and while a spring moves) is modelled in Lean (`lean4/Finedesktop/Pace.lean`), and `lean4/run` diffs the Rust against the model.

Popups: a window with a parent (`xdg_toplevel.set_parent`: Godot, Firefox and GTK dialogs) or one that cannot be resized floats centred over its parent and takes no tile; while it has the focus the layout keeps showing the parent. Drop-down lists and menus (`xdg_popup`) grab the keyboard and the pointer, a click outside closes them (`src/handlers/xdg_shell.rs`, `src/components/window.rs`). X11 programs run through XWayland (below).

Menu: Aplikacje lists Flatpak, Natywne, Terminal (apps with `Terminal=true`), Gry, Skrypty (`<config dir>/scripts/`) and AppImage (executable `*.AppImage` in ~/Applications, ~/AppImages, ~/.local/share/AppImage, ~/.local/bin, ~/Downloads, two folders deep). Packages is its own category next to Apps (root: Apps, Packages, Clipboard, Calculator, Power, Settings; `ctl menu open packages`): the installed packages of every package manager found, a section each: pacman, dpkg (apt), rpm (dnf), xbps, apk (`src/components/pkgs.rs`); Enter on a package shows its description in the terminal. Ustawienia > Czcionki picks the global font (`font =`, a `.bdf`/`.psf` from `<config dir>/fonts/` or ~/.local/share/fonts) and the scale; foot's `font=` follows only when fontconfig resolves the file.

Settings are grouped: Wyglad, Wejscie, Sprzet, System (`ctl menu open look|input|hardware|system` or by panel id; the breadcrumb shows the group). Typing in Ustawienia or in a group searches every panel (title "Szukaj"), so `Przyspieszenie` finds the mouse option from anywhere. Options with a fixed set of values (acceleration profile, bar position, screen mode and placement) are dropdowns: the row reads `Label: [value v]`, Enter opens the list ("Wybierz"), Enter on a value saves it. System also has Aktualizacje (`ctl menu open update`: check and upgrade through xbps/pacman/apt/dnf/zypper/apk, Flatpak, rustup, each in a terminal) and Czyszczenie dysku (`cleaner`: lists what would go, asks once).
Ustawienia (`ctl menu open settings`, ids `general`, `themes`, `fonts`, `bar`, `input`, `screens`, `create_theme`, `theme-import`):
- Motyw > Utworz motyw: 12 colours, Enter on one opens a picker (hue / saturation / value sliders, or type `#rrggbb` and Enter). The change shows live; type a name and Enter on "Zapisz jako" writes `<config dir>/themes/NAME` and uses it; Esc throws the draft away.
- Motyw > Importuj motyw z pliku: type a path (or pick a found `*.theme` in ~, ~/Downloads, the config dir). The file must parse as a theme, it is copied into `themes/` and used.
- Pasek: position, clock and date format, the stats item, tab height, refresh. Klawiatura i mysz: layout, options, key repeat, pointer speed, natural scroll, tap to click, focus follows mouse. Ogolne has the animation speed and bounce sliders.
- Ekrany: per screen the mode list, position next to another screen, off/on, adaptive sync (VRR). It is saved as `output = NAME mode=WxH@HZ pos=X,Y vrr=on off` (and by hand `scale=N`) and applied when the compositor starts (`finedesktop ctl session restart`); `scale=1.5` is read from the config file but not offered in the menu; no rotation yet. Not run on a real DRM session, only the nested window.
- Skroty (`ctl menu open keys`): every bind, filtered by typing. Typing `mod+x, spawn foot` offers "Dodaj skrot" (checked, then written as a `bind =` line); Enter on a bind removes its line and, when the default config has it, writes an `unbind =`. Autostart (`ctl menu open autostart`): the files of the autostart folder, on while executable (Space flips the bit), the `exec =` lines, and "run again". Bluetooth (`ctl menu open bluetooth`) opens Blueman's own windows (manager, adapters, services, assistant), one entry per `blueman-*` found in PATH; they are ordinary windows, not embedded in the menu. Ogolne also has tearing, the number of workspaces (more at once, fewer after a restart) and the low battery threshold.
- Dzwiek (`ctl menu open audio`): speakers and microphone sliders with a mute each, through `wpctl`. The same two sliders sit on top of the launcher (Super+W): Left/Right changes the volume, Enter mutes; the cursor still starts on Aplikacje. The mic key (XF86AudioMicMute) now mutes the microphone, not the speakers.
- Dark / light: `ctl theme toggle` (also `dark`, `light`; Super+Shift+D, and Motyw > Przelacz jasny / ciemny) switches to the partner of the current theme (`official-dark` <-> `official-light`, otherwise the official pair) and remembers it in the config.
- Aplikacje: besides terminal, browser, editor and files, a role per kind of file (office, pdf, image, video, audio, archive, cad, mail) with the formats it covers (docx xlsx pptx, stl obj step ...). Choosing an app writes `prefer_<role>` and sets it as the system default for those MIME types (`xdg-mime default`) when it is a desktop application.
- Lists in the menu are rings: Up on the first row goes to the last, Down on the last goes to the first (PageUp/PageDown stop at the ends).

A theme is a separate setting from a mode: a theme is how it looks, a mode is how the system behaves.

## Look and feel options (config)

- `font = PATH` a `.bdf` or `.psf` bitmap font (default `~/.local/share/fonts/Fixed6x13.bdf`; missing file = built-in
  Terminus 8x16); `font_scale = 2` doubles it. Bar, menu and tab sizes follow the font cell.
- `mouse_follows_focus = on` (default): when a key moves focus, the pointer jumps to the middle of that window, unless it is
  inside it already. `focus_follows_mouse` is the other direction.
- `tearing = on` (default off): DRM page flips do not wait for vblank (lower latency, visible tearing). Falls back to a
  normal flip when the driver refuses; not verified on real hardware yet. Applied by `ctl reload`.
- `night_light = off|on|auto` (default off), `night_temp = K` (1500 to 6500, default 4000), `night_start = HH:MM`, `night_end = HH:MM`,
  `night_fade = M`: warms every screen whose driver has a gamma table; `auto` follows the clock and fades in and out. A client such
  as gammastep or wlsunset (`wlr-gamma-control`) takes over a screen while it runs. Not verified on real hardware yet.
- `max_fps = N` (default 0 = every refresh): the DRM backend draws at most N frames a second. The frame lands on a later vblank, so
  the real rate is the refresh divided by a whole number; with `vrr=on` it follows the draw time. `vrr=on` is only tried when the
  connector reports adaptive sync, else it is logged and ignored. Neither is verified on real hardware yet. Both, and tearing, are in
  Ustawienia > Ekrany > zaawansowane.

## GPU clients, games and low use of resources

- **linux-dmabuf** (`src/handlers/dmabuf.rs`): Vulkan and EGL clients hand their buffers over without a copy through
  `zwp_linux_dmabuf_v1`, on the DRM session (with feedback for the GPU's render node) and in the nested window. A commit
  waits until its dmabuf can be read (implicit sync), so a half-drawn frame is not shown. The log says
  `linux-dmabuf offered`; if the GPU has no DRM node it says the global is not offered. Not verified with a real GPU client
  on real hardware yet.
- **Direct scanout**: frames are drawn with smithay's `FrameFlags::DEFAULT`, which allows the primary, overlay and cursor
  planes. A fullscreen client whose buffer the display can take is then shown without being composed again. Whether it
  happens on a given screen depends on the driver and the buffer format; not measured here.
- **Latency**: `tearing = on` (no wait for vblank) and `vrr=on` per output (FreeSync, G-Sync) are in the section above.
  With neither, a frame is shown on the next vblank (vsync).
- **Power**: `max_fps = N` draws fewer frames; an idle desktop is event driven (no polling timer, about one wake-up a
  second for the `tick`); `zwp_idle_inhibit_v1` keeps the screen awake while a video plays; `idle_lock` and `idle_suspend`
  act on idle time.
- **Hardware**: rendering is GLES only (smithay `renderer_gl`, no software renderer), so a GPU needs OpenGL ES 2.0, EGL and
  GBM. Without a GPU it needs Mesa's software GL (llvmpipe), which works but uses a lot of CPU (tried in a virtual machine,
  2026-12-05). The reference machine is a GTX 1050 Ti (NVIDIA 580.196.07), an i7-8700 and 8 GB, with DP and DVI-D screens.
  Adaptive sync can only work on the DP one. Nothing in this section has been run on that machine yet.

### Todo, by priority

The aim: a small desktop (no daemons beyond what it needs, no toolkit) that is still careful about wake-ups, memory and
latency, and that the programs people use every day work on. Ideas from KDE (KWin), GNOME (Mutter), COSMIC (cosmic-comp, also
smithay, so its code is a close reference) and MATE are marked *(idea from ...)*; they come from what those desktops are known
to do, not from reading their source for this list. "Checked" means looked for in this source (2026-12-20), not run.

**P0 - broken or unproven for daily use**
1. ~~Popups and dialogs on two screens~~ **done, run in the VM** (`tests/vm-clients`, a real client `tests/wlprobe`): a dialog
   (child toplevel) stays on the screen of its parent at its own size, a popup stays on the screen of its window even when it
   is pushed over the edge towards the other screen (both directions), and a refused grab now answers `popup_done`. Not run
   yet: Godot and Firefox themselves. `is_dialog` is kept as designed (a window with `min_size == max_size` floats).
2. **Verify on the real machine** (the user's own session, never a test on it): `nvidia-drm.modeset=1`, a Vulkan or EGL client
   with `linux-dmabuf offered` in the log, `tearing = on`, `vrr=on` on the DP screen, direct scanout of a fullscreen client.
   The VM has software GL and one virtual GPU, so none of this is shown by it.
3. ~~Pointer lock in a real client~~ **done, run in the VM** with real input from qemu: the lock is granted once the window has
   the pointer and the keyboard, relative motion arrives, the absolute pointer stands still. The pointer focus is also refreshed
   after the layout moves a window under a pointer that does not move (before, the window learned of it at the next movement).
4. ~~`ctl menu` starts a program with `ctl_deny = spawn`~~ **done** (unit test): with `spawn` denied `menu` may look, open and
   close, not `pick`, `key`, `type` or `tab`.
5. ~~Client cursors~~ **done**: `wp_cursor_shape_manager_v1` is offered, `cursor_image` keeps what the client asked, and the
   shape is drawn from the XCursor theme (`XCURSOR_THEME`, `XCURSOR_SIZE`; the built-in arrow when the theme lacks it). A client
   that hides the cursor or draws its own (a surface with a hotspot) is honoured. `hide_cursor_typing` (on by default) hides the
   pointer while keys are typed. Seen in the VM: the theme's arrow on screen; the hand, text bar and resize shapes are loaded
   by the same code (unit test with a made XCursor file) but not looked at one by one.

**P1 - what other desktops have and programs expect** (all checked: absent from the source)
6. ~~XWayland~~ **done** (`xwayland = on` by default, `off` skips it): smithay starts a rootless Xwayland and `src/handlers/xwayland.rs`
   is the window manager. An X11 window is a window of the workspace like any other (tiled, focused, closed with `ctl win ID
   close`, `app` is its WM_CLASS); a dialog (transient-for, modal, dialog/utility/splash type) floats at its own size over its
   parent; menus and tooltips (override-redirect) place themselves. `DISPLAY` is set for programs started from the desktop.
   Seen in the VM with a real X11 client (`tests/x11probe`): window on monitor 2, dialog 160x100 centred, closing, a screenshot
   (blue window filling the tile, dialog on top). The clipboard and the primary selection
   work both ways between X11 and Wayland programs (done 2026-12-20, `tests/vm-xclip`: 13 ok, with `x11probe` as the X11 side and
   `wl-copy`/`wl-paste`; what a Wayland program copies stays pasteable in X11 after it closed). A crashed X server is restarted (done 2026-12-20, `tests/vm-xrestart`, 11 ok: `kill -9` on Xwayland; its windows leave the layout, a
   new server is ready after half a second, programs started later get a window; after 4 starts in a minute the desktop stops
   trying, so a server that dies at once does not loop). Programs that were using the old server lose their windows, as with
   any X server crash. A program that draws its own title bar can ask to be moved or resized (`_NET_WM_MOVERESIZE`); the desktop follows the pointer while the button is down and the window turns floating (`tests/vm-xmove`). **Not done yet**: drag and drop.
7. **Screenshots and screen recording**: **mostly done**. `ext-image-copy-capture-v1` on outputs works (shm buffers, no cursor in the
   picture, `screencopy = off` hides it, read at start): `grim` captures one monitor or both, seen in the VM (pixel counts of a
   known window). `wlr-screencopy-unstable-v1` v3 is hand-written (`handlers/screencopy.rs`, smithay has no server side): whole
   screens and regions (logical units, cut from the same render, a test checks that the region holds exactly those pixels of the
   whole frame), `copy_with_damage` (the first frame of a client at once, later ones at the next draw, so a recorder of an idle
   screen costs nothing), protocol errors for a second copy or a buffer of the wrong size, and a real `wf-recorder` writes a
   video from it in the VM (`tests/vm-screencopy`, 15 ok; `tests/vm-screencopy-off` for the switch). Not done: damage
   rectangles (the whole frame counts as damaged), toplevel sources (capture one window), dmabuf buffers (the copy goes through
   the CPU), the cursor in the picture (`overlay_cursor` is ignored), and the PipeWire portal for screen sharing in Firefox and Discord (needs a portal backend, see item 14).
   *(idea from GNOME, KDE, COSMIC)*
8. **Lock screen and idle** (done 2026-12-20, tested in the VM): `ext-session-lock` (a locker such as swaylock takes every
   monitor, all keys go to it, no binding works, the desktop is hidden from screen capture; a locker that dies leaves the
   session locked, as the protocol says), `ext-idle-notify` (idled/resumed, silent while a video inhibits idle), and
   `keyboard-shortcuts-inhibit` (a game or VM viewer gets all keys while it has the keyboard; Super+Alt+Escape takes them back).
   Not done: the lock is not yet tied to the built-in login panel or to `idle_lock`, which still use `loginctl`.
9. **`ext-foreign-toplevel-list`** (done 2026-12-20, tested in the VM): every window is listed with title and app id, new and
   closed windows and title changes arrive as events. `wlr-foreign-toplevel-management` v3 is done too (2026-12-20,
   `tests/vm-wlrtop`, 13 ok; smithay has no server side, so it is hand-written in `src/handlers/toplevel_mgmt.rs`): a taskbar
   (waybar, `rofi -show window`, `wlrctl`) gets every window with title, app id, the output it is on and which one is active, hears
   changes and closing, and `activate` (= `ctl win ID focus`) and `close` work. Hidden from sandboxed programs. Not done:
   maximize, minimize and fullscreen requests are ignored (the layout places every window), `set_rectangle` is ignored, and a
   window enters an output only if the program has bound that `wl_output` before the window shows up.
10. **Input methods** (done 2026-12-20, tested in the VM): `text-input-v3`, `input-method-v2` and `virtual-keyboard` (an IME such as
    fcitx5 or ibus, an on-screen keyboard, `wtype`); `input_methods = off` hides all three. The VM test commits a string from a
    test input method into a text field and types a key through a virtual keyboard. Not done: `input-method` popups are tracked
    but their placement next to the cursor is not checked with a real IME (fcitx5/ibus are not tested), and any ordinary program on the
    socket may inject keys (a program in a Flatpak sandbox may not: item 14, `security-context`).
11. **Fractional scale and HiDPI per screen** (done 2026-12-20, tested in the VM): `output = NAME scale=1.5` (0.5 to 4). The
    screen's room is its pixels divided by the scale, windows learn it through `wp_fractional_scale` and `preferred_buffer_scale`
    (sent again when a window moves to a screen with another scale), the bar and panels are enlarged, the pointer and
    lock surfaces follow, and screenshots (`grim`) stay in full pixels. The VM test puts the second screen at scale 2. Not done:
    the bar and panels are enlarged, not redrawn sharp (raise `font_scale` for crisp text); a client cursor image is scaled by
    the screen but not told its scale; `scale=` is not in the Ekrany menu yet; no real 4K screen or real HiDPI client
    (GTK or Qt at 1.5) was tried. *(idea from GNOME, KDE, COSMIC)*
12. **Hotplug** (done 2026-12-20, tested in the VM through `ctl output rescan`): a screen plugged in gets an output; a screen
    plugged out loses it, its `wl_output` global goes, its layer surfaces get `closed`, its windows move to the same workspace
    number of the neighbouring screen (a floating one that stood on the lost screen is brought in) and the pointer comes along if
    it was there. The last output is never taken away. A rescan runs on a udev change of the card, on `ctl output rescan` and
    when the VT comes back. The VM test unplugs the connector through sysfs, checks windows, globals and a drawn picture after
    the screen returns, and that the last output stays. Windows go back (done 2026-12-20, `tests/vm-hotplug`, 23 ok): a
    window that an unplug brought to another screen returns to its own workspace when a screen of that name comes back, unless the
    user moved it meanwhile (then it stays where they put it). Not done: the udev path itself (the guest has no udevd; only the
    nudge is tested), real monitors and docks, a screen replaced on the same connector between two scans keeps its old mode, a session lock does not cover a screen plugged in while locked
    (it stays black).
13. **Gamma / night light** (done 2026-12-20, protocol and logic tested in the VM, the effect on a real screen NOT tested):
    `wlr-gamma-control` (gammastep, wlsunset: one control per screen, its ramp wins while it lives and the screen goes back when
    the client leaves; a table of the wrong size is a protocol error for that client) and a built-in night light:
    `night_light = off|on|auto`, `night_temp`, `night_start`, `night_end`, `night_fade` (default 20:00 to 07:00, 30 minute
    fades, 4000 K), picked up within a second, also from `ctl set night_light on`. The ramp is written to the crtc's gamma
    table (`DRM_IOCTL_MODE_SETGAMMA`), only when it changes, and again after a VT switch. The VM's virtio screen has no table, so
    the test sets `gamma_dry_run = on` (the desktop pretends to have 256 steps and only logs); the kelvin arithmetic, fades and
    ramp shapes are unit tests. Not done: a real screen (item 2); drivers with a `GAMMA_LUT` property but no legacy gamma
    ioctl; a screen without a table is only logged; `ctl night [on|off|auto|toggle|KELVIN]` is the shortcut (done 2026-12-20, `tests/vm-gamma`, 22 ok); no entry in the Ekrany menu yet; the day/night
    switch uses the clock, not the sun. *(idea from GNOME, KDE)*
14. **Portals** (file chooser done 2026-12-20, tested in the VM; screen sharing not done): `contrib/finedesktop-portals.conf`
    picks the GTK backend for the file chooser, app chooser, print and settings (`./install` copies it to
    `~/.config/xdg-desktop-portal/` when it is not there; an existing file is never touched), and a DRM session tells the user bus
    where it is (`dbus-update-activation-environment WAYLAND_DISPLAY XDG_CURRENT_DESKTOP ...`) so the portal and its backend start
    with the right environment. `xdg-foreign` (v2) is on, so a portal's dialog names the browser's window as its parent: it
    floats centred over it, on its monitor, instead of taking a tile. The VM test asks `xdg-desktop-portal` for a file chooser
    over a private session bus (the portal and the GTK backend start by D-Bus activation) and checks that a window of the
    backend appears, then exports a window from one client, imports it from another that is born on the other monitor, and
    checks it floats, centred, on the parent's monitor. Not done: **screen sharing** (the ScreenCast portal needs a backend;
    `xdg-desktop-portal-wlr` needs `wlr-screencopy`, which the desktop has since 2026-12-20 (item 7), but that backend
    is not installed here and needs PipeWire too, so it is untried; the installed hyprland one needs Hyprland's own protocols), the Screenshot portal, `xdg-dialog` (modal hint), the real Firefox and Godot dialogs (only the portal path was
    driven, by `gdbus`), and a portal dialog without a parent still takes a tile (a window rule, item 15, would float it).
    That the session export reaches the real user bus is not tested (the guest runs no user bus of its own).
    **`security-context` is done** (2026-12-20, `tests/vm-sandbox`, 25 ok, and the test fails when the filter is off): a sandbox such as
    Flatpak makes a socket through `wp_security_context_v1`, the desktop listens on it and logs the engine and app id, and a
    program that connects there does not see the security-context manager (no nesting), screen capture (both protocols),
    gamma control, virtual keyboard, input method, session lock, clipboard managers (`wlr` and `ext` data control), the window
    list (`ext-foreign-toplevel-list`) and layer shell; it keeps the ordinary ones (compositor, xdg-shell, seat, clipboard
    through the data device, text input, ...). The socket stops when the sandbox closes its end. Not done: the app id is not
    yet usable in window rules or shown in the title, no per-app permission to open a hole (a screen-sharing portal would
    need one), and `ctl` and the X server are outside this gate (a sandbox must not be given them; Flatpak does not). *(idea from KDE, GNOME)*
15. **Window rules** (done 2026-12-20, tested in the VM): by app id and now also by title; monitor, workspace, name, tags, and new
    `float=on` and `size=WxH`; `ctl win ID float|tile` and `ctl open ... float=on size=WxH` reach the same from a script. Not done:
    a title that changes after the first look is not matched again; no rule on a window's role or a regex; no "remember this
    window's place" learned from where the user drags it; the Settings menu has no rule editor; `size=` for a tiled window means
    nothing (it needs `float`, which a size implies). *(idea from KDE KWin rules)*
16. **Keyboard layout** (done 2026-12-20, tested in the VM): `ctl kbd` shows the layout, `ctl kbd next|prev|N|NAME` switches it
    (bind it, e.g. `bind = super space kbd next`), and `kb_per_window = on` gives every window its own layout (a window never
    seen starts on the first). Not done: per screen; a layout switch that leaves the window it was made in (a second
    `grp:` toggle in `kb_options` changes the layout without the compositor knowing, so per-window memory sees it only at the
    next focus change); the layout name in the bar; sticky and slow keys (accessibility, see item 31).
    *(idea from MATE, GNOME)*
17. **Clipboard** (done 2026-12-20, tested in the VM with `wl-copy`/`wl-paste`): what a program copies stays pasteable after that
    program closes (the desktop asks for every format, up to 4 MiB each and 16 MiB together, 8 formats, 3 s, and then owns
    the clipboard itself; if any format is over a limit the program stays the owner, as before), a history of the last 20 texts
    (memory only, never written to disk) with `ctl clip [list|N|clear]`, a selection that offers `x-kde-passwordManagerHint`
    is never read or kept. `clip_history = 0` turns all of it off, `clip_persist = off` keeps only the history.
    The primary selection (middle click) is passed between programs, and X11 programs share the clipboard (item 6, `tests/vm-xclip`),
    but an X11 copy is not kept after its program closes and does not reach the history (smithay can read it only through the X11
    side); X11 gets only `UTF8_STRING` for text (a Wayland program that asks plain `text/plain` of an X11 copy gets nothing). A patch
    in `vendor/smithay` (`X11Wm::new_selection` flushes the X connection) is needed: without it an X program that pastes right after a
    Wayland copy got the old selection about half of the time. Not done: images
    in the history (only text is listed); a history picker in the menu or a key; a dead program's *lazy* formats that it renders only
    on request are asked for once at copy time, which a very slow program can miss (it then stays the owner).

**P2 - speed, memory, power** (each one measured before and after, in the VM with `tests/vm-two-monitors` for wake-ups)
18. **Idle** (done 2026-12-20 for the render loop: about 15 context switches a second on two screens instead of about 130).
    Measured again 2026-12-20 with `tests/vm-idle` (two screens, no client, 10 s): 90 draws, 40 flips, 155 context switches, 210 ms
    of CPU (2%, software GL). The numbers are what the design gives: the clock has seconds, so the picture changes once a second;
    each change is two flips on a screen (two swapchain buffers, the second one carries the damage of the first) and one more
    draw after the last vblank finds nothing and queues nothing. The test fails above 120 draws, 60 flips or 300 switches.
    What is left: the draw after each vblank could be skipped with a "dirty" flag (saves a few empty draws a second, risks a
    missed update); the 7 `getdents64` calls a second are not found yet.
19. **Damage tracking for the bar and panels** (already so, checked 2026-12-20): the bar, the tab bar, the panels and the toasts are
    pixel buffers cached under a hash of what they show (`Desktop::cached`), so text is rasterised only when the content changes,
    and the renderer's damage tracking sends only the changed rectangle to the screen. Not done: a changed clock still re-uploads
    the whole bar texture (one buffer per bar, not one per widget).
20. **Explicit sync** (`linux-drm-syncobj`): NVIDIA 555 or newer; what makes a GPU client's frame arrive without flicker.
    NOT DONE and not testable here: the VM has no GPU with syncobj, and a flicker only shows on that driver. Do it on the
    real machine (`smithay::wayland::drm_syncobj` is in the vendored tree).
21. **Presentation timing** (`wp_presentation` done 2026-12-20, tested in the VM with `tests/vm-present`): a client that asks is told
    when its frame reached the screen (the kernel's flip time on `CLOCK_MONOTONIC`, the refresh time of the mode, the
    sequence number, flags vsync, hw clock, hw completion). Only on the DRM backend; the nested test desktop does not offer
    it. Not done: `fifo` and `commit_timing` (they need a barrier that the vblank releases); `zero copy` is never
    reported (no direct scanout yet, item 22); a window that is on two screens is reported for both; layer surfaces and the
    lock screen are not reported; a frame that `queue_frame` refuses leaves its feedback unanswered.
22. **Direct scanout and an overlay plane for fullscreen clients**; game mode (tearing, no animation, switched by window or rule).
    NOT DONE and not testable here: virtio-gpu has no planes worth testing, and the gain (no copy for a fullscreen game) is
    measured only with a real GPU. `DrmCompositor` already tries direct scanout by itself when a client sends dmabufs.
23. **Triple buffering when a frame is late** (only then, so latency stays low). *(idea from GNOME Mutter)*
    NOT DONE: needs a late frame to measure, and the VM's software GL is late all the time, so a number from it would mean nothing.
24. **Memory** (measured 2026-12-20 in the VM, `tests/vm-memory`, 2 screens of 1280x720, debug build): 84 MB RSS (64 MB PSS) with
    no window, 108 MB with 10 small windows (about 2.4 MB a window, each a 300x200 buffer and its texture), and 14 rounds of
    opening and closing 10 windows end 19 MB higher than the first round, flat from round 9 on (the allocator keeping what it freed,
    not a leak: the test fails if rounds 11 to 14 grow). Not done: the same in a release build and with real clients (a browser
    window is tens of MB of buffers), releasing the buffers of windows hidden on another workspace, a cap on the glyph and icon caches.
25. **Start-up time**: the log now says `first frame queued N ms after start` (0.8 to 1.5 s in the VM, debug build, software GL; the test
    allows 5 s). Not done: from login (the session, the login panel, the bar program), fonts and panels loaded lazily, a release build.
26. **A software renderer for machines without a GPU** (`renderer_pixman`, off now): lighter than llvmpipe, a second render
    path to keep working. NOT DONE: the desktop already runs on llvmpipe in the VM (every test here), a second renderer doubles
    the code that draws; revisit when a machine without a usable GL turns up.

**P3 - polish and safety**
27. **Variant B of the open API** (done 2026-12-20, `tests/vm-area` on two screens: 15 ok): `area=X,Y,W,H` in a rule and in `ctl open`:
    the window floats at X,Y counted from the top left of its own monitor, and is told the size W x H (50 to 16384). It is put
    there when it first draws; after that it can be moved. A bad value of any key of `ctl open` is now an error (before, `size=bad`
    started the command with that word). Percentages work too (`area=10%,10%,50%,50%`: x and w of the monitor's width, y and h of
    its height, taken from the monitor the window lands on, `tests/vm-area`). Not done: a place that follows the screen when it
    is resized or unplugged.
28. **Calloop warning** `Received an event for non-existent source` (done 2026-12-20; it was 199 lines in one `vm-clients` run, 0 now,
    `tests/vm-idle` fails on any): the cause was `arm()` replacing a draw timer that was already due, once a second for each
    screen. A timer that is due as soon as the new one is wanted is now kept.
29. **Lean proofs** (done): `lake` lives in `~/.elan/bin`; `lean4/run` builds, audits 56 theorems (only `propext`, `Classical.choice`, `Quot.sound`), and diffs the Rust against the models over 114k cases. New since the idle change: `kbd::pick` next/prev/number (every answer is a layout, `next` and `prev` undo each other, `n` presses of `next` make one circle that visits each layout once), `clip::push_hist` (newest first, no repeats, at most `max`, pushing twice is pushing once), `gamma::night_fraction` (between 0 and 1, 0 outside the night, 1 in the middle, mirror-symmetric fade), `cursor::pick_size` (always 8..256, the config wins) and the `arm` rule (the timer that waits is never later than the request; an earlier one is kept). Checked that the oracle can fail: a history limit of `max + 1` in the Rust is caught. Not modelled: WCAG contrast (floating point, kept as a Rust unit test), window rules and `area=`, popup placement, pointer lock, session lock: those are tested in the VM, not proved.
30. **A crash that does not take the session down** (the program part checked 2026-12-20, `tests/vm-crash`: 11 ok): the bar and the
    desktop icons are separate processes and the desktop starts them again within a few seconds (killed with SIGKILL in the VM:
    new pid, same desktop pid); a bar that dies three times within 10 s each is given up on, the built-in bar is drawn, a
    notification says so, and `ctl bar restart` brings the program back. Not done: the other panel programs (launcher) are not
    in the test; a crash of the compositor itself still ends the session (the apps come back with `restore = on`, their layout
    is the saved workspace and name only, not the geometry). *(idea from COSMIC, KDE)*
31. **Accessibility basics** (partly done 2026-12-20, `tests/vm-access`: 10 ok): a `high-contrast` theme (white on black, yellow focus
    and selection, 4 px borders, no animation; a unit test checks every text pair is 7:1 or better, WCAG AAA, borders 3:1);
    `cursor_size = N` (8 to 256, 0 = `XCURSOR_SIZE` or 24; `ctl set cursor_size 64` takes effect on the next frame); large text was
    there already (`font_scale` 1 to 4, the bar and the tiles follow). Not done: key-only use of every panel (the menu and the
    launcher take keys; the settings and the icon panel were not checked), clients do not get `XCURSOR_SIZE` from `cursor_size`,
    sticky and slow keys, a screen reader (AT-SPI), the cursor size is not in the Settings menu.
32. **eBPF**: no job here. A frame's time goes to the GPU driver and the wait for vblank; revisit only if a measurement shows
    time lost where a kernel trace can see it.
33. **Layouts as files** (done 2026-12-20, `tests/vm-layout`: 19 ok): `layouts/NAME.layout`, formulas, hot reload, rectangles / cells / a tree of
    branches, 7 examples (see "Layouts as files"). Not done: a layout that picks per monitor from a file's own header, `ctl layout NAME`
    per window group, animation between two layouts, a Lean model of the evaluator.

## Language

`language = auto|pl|en|es|ja` (Settings > General > Language, hot). `auto` follows the locale (`LC_ALL`, `LC_MESSAGES`, `LANG`) and falls back to English; the launcher and the bar read the same key. Translation is gettext as on any Linux desktop: the text in the code is English (the msgid), `po/pl.po`, `es.po` and `ja.po` hold the translations, `po/finedesktop.pot` is the template for a new language. Edit them with Poedit, Lokalize or a text editor (`msgfmt --check -o /dev/null po/xx.po` checks one). A `{}` in a msgid is a part that changes, such as a screen name, and must be in the msgstr too. Text with no entry (app names, file names, log lines) is shown as it is. `cargo test` checks that every language has every msgid with the same placeholders and that no msgid has lost its place in the source. A new language is its `.po`, one line in `src/i18n.rs` and, for a script the built-in font lacks, glyphs. Not translated yet: the console login (`qlogin`) and messages that `ctl` prints.

Scripts a pixel font cannot cover (Japanese, Chinese, Korean, Thai, ...) are drawn from a vector font instead: for a character the built-in or chosen bitmap font lacks, `components/vector.rs` asks fontconfig (`fc-match`) for a scalable font that has it, shapes the stretch with rustybuzz (Thai vowel marks, ligatures) and draws it from fontdue's glyph bitmaps, anti-aliased, a little under the height of the bitmap cell. Latin, Polish and Spanish stay bitmap. Install a font for the script, for example `noto-fonts-cjk` (Japanese, Chinese, Korean) and `noto-fonts` (Thai and more); without one the character is a `?` and the log says which font is missing. With `language = ja` the Japanese form of the shared Han characters is preferred. Not done: right-to-left and bidirectional text (Arabic, Hebrew is drawn left to right), and places that count characters instead of measuring text (bar widgets, welcome screen, qlogin) can be off for these scripts.

## Menu and logs

`Mod+Shift+W` opens the menu: Aplikacje (ONE list with sections Flatpak / Natywne / Gry), Schowek, Skrypty
(executables in `<config dir>/scripts/`), Kalkulator, Ustawienia. Type filters, Left goes back (clears the query first), Right/Enter goes in.
`ctl menu launch` (Mod+W) is the launcher (applications show their icon: the desktop file's `Icon=` as a PNG from hicolor, ~/.local/share/icons, Flatpak exports or /usr/share/pixmaps, decoded by `components/png.rs`, which is our own ~250 lines and matches PIL pixel for pixel on 400 system icons; SVG-only icons show no picture; no crate): the root list (Aplikacje, Schowek, Kalkulator, Zasilanie, Ustawienia; Ustawienia is a panel with checkboxes and sliders), and typing there searches every app and command, which include `power: lock|logout|suspend|hibernate|reboot|poweroff` (`ctl session`) and `backup: NAME` for every executable in `<config dir>/backup/` (one script per backup job). The same search also finds files (a "Pliki" section once 3+ characters are typed: `fd` under $HOME, links followed, depth 6, hidden and .gitignore'd paths skipped, 15 at most, 0.3 s cap; Enter opens with xdg-open; no fd, no section) and settings (a title "Ustawienia": every option of the cheap panels, `otworz: Dzwiek|Urzadzenia|Sterowniki` for the ones that need lspci or wpctl). `ctl log [N]` prints the last N log lines (also kept in
`~/.local/state/finedesktop/log`); every action, from a key, `ctl` or a hook, is logged as `action: ...`.

## Tab and stack labels

In `tab`, `stack`, `list` and `monocle` each window is a label in the bar. `ctl name TEXT` renames the focused one,
`ctl name ID TEXT` a given window (ids are in `ctl state` and in hooks as `FD_WINDOW`), `ctl name -` gives the title
back. A hook can name windows by app: `on-window-open` running `ctl name "$FD_WINDOW" "$FD_APPID"`.
The bar is one text row plus 2 px; `tab_height = N` in the config sets it.

## Own commands, not only `ctl`

Every action is also its own command: `./links` makes `fd-trash`, `fd-notify`, `fd-session`, `fd-screenshot`,
`fd-screenrecord`, `fd-menu`, `fd-name`, `fd-log`, `fd-layout`, ... next to `finedesktop` (symlinks, the binary reads
its own name). `fd-notify hi` is `finedesktop ctl notify hi`. Trash needs no compositor at all.

- `restore = on` (default): the desktop keeps `~/.local/state/finedesktop/sessions/last.tsv` up to date (app, command, working folder,
  monitor, workspace, tab name, tags) and at the next start launches the apps that have no window yet and puts each new window back
  where its predecessor sat. Wayland windows cannot survive a compositor restart, so what returns is the app and its place, not its
  contents (a browser or editor restores its own tabs). `ctl session save|restore [NAME]`, `ctl session saved`, and
  `ctl session restart` (save, exit 75; `finedesktop-session` starts the installed binary again, up to 5 times in a row). A Flatpak
  app is started from its .desktop entry. Not tested on a live session.
  **Terminals keep their contents**: `session/fd-shell` (install to `~/.local/bin`, `shell=` in foot.ini, config in
  `~/.config/finedesktop/tmux.conf`) runs each terminal window in its own tmux session on a private socket (`-L finedesktop`).
  The saved row of such a window is `foot -e fd-shell NAME`, so a restart attaches to the same session: scrollback and running programs
  are still there. Closing the window with `ctl close` ends its session; `exit` ends it too. Cost: the wheel scrolls tmux's history
  (q leaves it), selecting text with the mouse needs Shift, and `TERM` inside is `tmux-256color`. Remove the `shell=` line to go back.
  **Browser**: Firefox restores its tabs itself; the profile needs `browser.startup.page = 3` and
  `browser.sessionstore.resume_from_crash = true` (a desktop restart looks like a crash to it).
- **trash**: `fd-trash FILE...` moves into the freedesktop trash (`~/.local/share/Trash`), `fd-trash list`,
  `fd-trash restore NAME`. Never deletes; emptying is yours.
- **notify**: `fd-notify TEXT` shows in the bar for 8 s (bar item `notify`), `fd-notify list|clear`, hook `on-notify`
  (`FD_NOTE`, `FD_TEXT`). A D-Bus front for `notify-send` is not written.
- **session**: `fd-session lock|logout|suspend|hibernate|reboot|poweroff`. `lock` covers every output with the login panel (`src/components/qlogin.rs`, the look of the C `qlogin`): your name, a `pwd` frame, `wrong!` in red; the password is never drawn and PAM checks it. It does not lock when it could not check a password later (no PAM `login` or `system-auth` file, or `no_new_privs`). There is no `ctl` unlock: if the panel stops answering, switch to a text console (Ctrl+Alt+F3) and run `pkill finedesktop`, which ends the session. `lock = CMD` in the config runs another locker instead.
- **security**: the socket is 0600; `ctl_deny = spawn quit session` refuses those over ctl. A guard rail, not a sandbox.
  The ways round it are shut too: `open` and `prefer ROLE COMMAND` count as `spawn`, `win ID close` as `close`, `set` (and `set -s`,
  which writes the config file) may not touch `ctl_deny`, and with `spawn` denied not `bind exec segment terminal lock enter leave engine`
  either. Not covered: the menu over `ctl menu` can still start an app, as the menu does for the user.
- **settings panel** (`Mod+Shift+W` > Ustawienia): tabs down the left (Motyw, Tryb, Uklad okien, Aplikacje, Sesja,
  Powiadomienia, Kosz, System); Right/Enter opens a tab, Left returns. The panel slides in on a spring (`anim.rs`, `fx.rs`).

- **autostart**: every executable file in `~/.config/finedesktop/autostart/` is started once at login, in name order
  (after the `exec =` lines). Not executable = ignored. `fd-autostart list|run`.
- **window rules**: `rule = APP ws=N name=TEXT` (app id, case-insensitive, trailing `*` = prefix); applied once when the
  window's app id is known. Example: `rule = firefox ws=2 name=web`. `mon=N` (1-based, as in `ctl state`), `mon=left|right|up|down` (the outermost
  monitor that way) or `mon=OUTPUT` (e.g. `mon=HDMI-A-1`) also picks the monitor: `rule = firefox mon=2 ws=3`; `mon` alone means that monitor's current workspace.
  `title=TEXT` (case-insensitive, `_` is a space) also needs TEXT in the window's title, read when the window first has one (a title that
  changes later is not looked at again); `float=on` takes the window out of the layout (centred over its parent or the screen when it first draws);
  `size=WxH` (50 to 16384) asks a floating window for that size; `area=X,Y,W,H` puts it at X,Y from the corner of its monitor. Example: `rule = xdg-desktop-portal-gtk float=on size=900x600`.
  The first matching rule wins. `ctl open` takes `float=on` and `size=WxH` too.
- **windows by id (for agents)**: `ctl state json` lists every window with `id`, `app`, `title`, `ws`, `geometry`, `focused`; the same
  `id` is in the events of `ctl subscribe`. `ctl win ID close|focus|float|tile`, `ctl win ID move [mon=N|left|right|up|down|OUTPUT] [ws=N]`, `ctl kbd [next|prev|N|NAME]` (keyboard layout, see `kb_per_window`), `ctl night [on|off|auto|toggle|KELVIN]` (night light, see `night_light`), `ctl clip [list|N|clear]` (clipboard history), `ctl output rescan` (look at the connectors again: a screen plugged in or out).
- **open a window somewhere**: `ctl open [mon=N|left|right|up|down|OUTPUT] [ws=N] [name=T] [tag=a,b] [app=ID] COMMAND` starts COMMAND and puts
  its first new window (with app id `ID`, if given; `*` at the end = prefix) where it says, within 10 s; if that place is
  shown, the focus goes there too. Example: `finedesktop ctl open mon=2 ws=3 name=web firefox`. It wins over restore and
  rules, only a window that has an app id is placed, and `ctl_deny = spawn` denies `open` as well.
- **power**: `fd-power` shows battery, charger and profile; `fd-power profile [power-saver|balanced|performance]`
  (needs `powerprofilesctl`). `low_battery = 15` posts one notification and an `on-user power` event (0 = off).
  `idle_lock = 10` locks the screen after that many minutes without keyboard or pointer input, `idle_suspend = 30` suspends the machine (both 0 = never, the default; Settings > General). A long idle suspends without locking first only when `idle_lock` is 0; otherwise the screen is locked before it suspends. Clients that ask not to be idled (`zwp_idle_inhibit_v1`: mpv, Firefox and Chromium playing video) hold the timer off while they run.
- **crash**: a panic writes `~/.local/state/finedesktop/crash-<time>.txt` (message, place, backtrace, last log lines);
  the next start posts a notification with the path. `fd-crash` lists reports (read ones get `.seen`, nothing is deleted).
- **sound items**: `spk` and `mic` always show value and state: `spk 45% on`, `mic 80% off`, `mic --` when there is no
  device (wpctl has no default source, e.g. no microphone plugged in).

## flows: the primitives (src/flows/)

The desktop is built from a few primitives; features register with them instead of each inventing a mechanism.

- **bus** (pub/sub/observer): every event goes through `emit`. Listeners: `ctl subscribe [TOPIC...]` streams
  (`*` and `PREFIX*` work), in-process `Call` subscribers, and the scripts in `hooks/`. `update`, `fixupdate` and `tick`
  are "hot": only delivered when named. Observer: `ctl observe NAME VALUE` (and `Desktop::observe`) publishes
  `change NAME VALUE` only when the value differs; battery and charging are observed this way.
- **lifecycle**: components get `awake`, `start`, `restart`, `update(dt)`, `fixed_update` (20 ms), `tick` (1 s),
  `enabled`, `disabled`, `destroy`. Built in: `crash`, `autostart`, `power`. `ctl components`, `ctl enable|disable NAME`,
  `ctl restart` (config + engine reload, windows stay).
- **tags and groups**: `ctl tags [add|del TAG [WIN]|of]`, `rule = APP tag=a,b`, and `ctl group TAG list|focus|move N|close|tag NEW`
  (a group is the windows carrying a tag).
- **layers and panels**: `ctl layers` (background < bottom < tiled < floating < top < overlay), `ctl panels [show|hide|toggle bar|welcome|menu]`.
- **fsm / hfsm**: flat and nested state machines (the menu's back path is an hfsm path).

Hook scripts (`~/.config/finedesktop/hooks/`): `on-start on-restart on-destroy on-tick on-enabled on-disabled on-change
on-tagged on-hook on-event` besides the older ones. `on-start`, `on-restart`, `on-destroy` run once for the desktop;
`on-enabled`/`on-disabled` per component (`FD_NAME`); `on-event` gets every ordinary event (`FD_EVENT`); `on-hook` after
another script was started. A script on `on-tick` starts one process a second: you asked for it by creating the file.
There is no `on-update` or `on-fixupdate` script (50 processes a second); use `ctl subscribe update fixupdate`.

## Notification center, devices and the shell role

- `ctl notify ...` and Ustawienia > Powiadomienia: history grouped per app, do not disturb, snooze, mute per app, per-app logs under `$XDG_STATE_HOME/finedesktop/notts/log/`. `session/nottsd` (C, sd-bus, `make -C session`) owns `org.freedesktop.Notifications` so notify-send, Discord, Telegram and Element land in the same groups; `session/test-nottsd` checks it on a throwaway bus. Actions: a note keeps the buttons the sender offered (`ctl notify list` shows `key=Label`, the panel lists them under the note); `ctl notify invoke ID KEY` makes nottsd emit `ActionInvoked` + `NotificationClosed` to the sender (nottsd method `org.finedesktop.Notts.InvokeAction`), then the buttons are gone. The notes of an app that has a PNG icon (its desktop file's `Icon=`, found by the app name) are drawn with it.
- Preferred applications has a `shell` role (default `bash`, `$shell` in binds); `fd-shell` only wraps the preferred shell in a tmux session.
- `ctl set [-s] KEY VALUE` / `ctl get KEY`: any config key with the names and values of the config file (`theme`, `font`, `font_scale`, `gap`, `mfact`, ...), hot (`components/keyval.rs`). `set` lasts until the next `ctl reload`; `set -s` also writes the user config. A bad value is refused and changes nothing. `get` answers theme/font/font_scale/gap from the live state, other keys from what was set, the user config, then the built-in config.
- `ctl wallpaper [list|next|prev|mode fill|fit|stretch|center|tile|set [-o OUTPUT] PATH|clear [OUTPUT]]`: one default picture, optionally one per output (`wallpaper = PATH`, `wallpaper_OUTPUT = PATH`, `wallpaper_mode = ...` in the config); `components/ast.rs` parses the line into a typed `Cmd` (errors show the usage, nothing runs), `components/api.rs` runs it and builds the swaybg line. Needs swaybg to show anything; relative paths are refused.
- Ustawienia > Tapeta (swaybg), Urzadzenia (default speaker and microphone, cameras, brightness), Sterowniki (PCI devices and their kernel drivers, read only). Keyboard and mouse gained the acceleration profile, left-handed, middle-button emulation and disable-while-typing.
- Layout names: `tiled` is `grid` (equal cells), `fibonacci` is `spiral`, `tile` stays the master and stack column layout.
