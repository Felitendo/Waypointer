<p align="center">
  <img width="128" src="res/icons/hicolor/scalable/apps/de.felitendo.waypointer.svg" alt="Waypointer">
</p>

<h1 align="center">Waypointer</h1>

<h3 align="center">A tiny hand on a stick that points at things on your screen.</h3>

<p align="center">
  The Linux version of <a href="https://github.com/nilbuild/tinyhand">TinyHand</a> for macOS.<br>
  Made for KDE Plasma on Wayland. Works on other Wayland desktops too, with fewer extras.
</p>

<h5 align="center">
  <a href="#install">Install</a> |
  <a href="#how-to-use">How to use</a> |
  <a href="#desktops">Desktops</a> |
  <a href="#automation">Automation</a> |
  <a href="https://github.com/Felitendo/waypointer/issues">Report a bug</a>
</h5>

<p align="center">
  <img src="res/screenshots/pointer.png" alt="The lavender hand on its stick points at a row of the Waypointer settings" width="720">
</p>

Turn it on and your cursor becomes a pencil or a toy hand on a stick. Click to tap, drag to
draw, and nothing underneath gets clicked. Great for screen shares, recordings and
presentations.

## Install

<details>
<summary><b>Arch</b>, CachyOS, EndeavourOS, Manjaro</summary>

```bash
yay -S waypointer
```

Or `waypointer-bin`, already built, if you don't want to wait for it to compile.

</details>

<details>
<summary><b>Fedora</b></summary>

```bash
sudo curl -fsSL -o /etc/yum.repos.d/waypointer.repo \
  https://felitendo.github.io/waypointer/waypointer.repo
sudo dnf install waypointer
```

</details>

<details>
<summary><b>Debian</b> 13, Ubuntu 26.04</summary>

```bash
codename="$(sed -n 's/^VERSION_CODENAME=//p' /etc/os-release)"
sudo install -d -m 0755 /etc/apt/keyrings
curl -fsSL https://felitendo.github.io/waypointer/KEY.gpg \
  | sudo gpg --dearmor -o /etc/apt/keyrings/waypointer.gpg
echo "deb [signed-by=/etc/apt/keyrings/waypointer.gpg] https://felitendo.github.io/waypointer/deb/$codename ./" \
  | sudo tee /etc/apt/sources.list.d/waypointer.list
sudo apt update && sudo apt install waypointer
```

</details>

New versions then come with your system updates. Every release also has the packages to
download.

<details>
<summary>Build it from source</summary>

```bash
sudo pacman -S --needed rust libxkbcommon wayland
```

```bash
git clone https://github.com/Felitendo/waypointer.git
```

```bash
cd waypointer && make && sudo make install
```

Or, without root, for your user only: `make install PREFIX=~/.local`.

</details>

Then start **Waypointer** from the app menu. It lives in the system tray and opens at login
from then on (switch that off in the settings).

## How to use

| | |
|---|---|
| Click the tray icon, or **Ctrl+Alt+H** | Turn the pointer on or off |
| Right-click the tray icon | Menu and settings |
| Click | Tap (nothing underneath gets clicked) |
| Hold and drag | Draw on the screen |
| Hold **Ctrl** while drawing | End the line in an arrowhead |
| Hold **Shift** while drawing | Straight line (add **Ctrl** for a straight arrow) |
| Hold **Alt** while drawing | Rectangle (add **Shift** for a square) |
| **Ctrl+Alt+1** to **Ctrl+Alt+8** | Switch to that pointer of the toolbar |
| Hold **Alt** | Click for real: the hand steps aside |
| Double-tap **Shift** | Clicks go through to the apps and the hand fades, until you double-tap again |
| **Ctrl+Alt+X** | Clear the drawing |
| **Ctrl+Alt+Z**, **Ctrl+Alt+Y** | Undo the last line, or bring it back |
| **Esc** | Clear everything and turn the pointer off |

**Alt** does two things: hold it before you press the mouse button and you click for real, hold
it after that and you draw a rectangle.

The pointer at first is a pencil, about as small as your mouse cursor. What you write with it
stays until you clear it, and a click leaves a dot, as on an i. Lines from a hand or the laser
dot fade after a few seconds.

<p align="center">
  <img src="res/screenshots/pencil.png" alt="The small pencil has written hi in blue and underlined it" width="640">
</p>

While the pointer is on, a small toolbar at the bottom of the screen lets you pick the pencil,
a hand or the laser pointer, or exit. At first it holds the pencil, three cursor gloves in red,
green and purple, and the laser pointer. The pencil and the cursor glove take on the colour
they draw in, and the pencil's colours come with four thicknesses. The ink button does what a
double tap on Shift does: your clicks reach the windows and the hand fades, until you click it
or double-tap again. Click the speaker to turn the tap sound on or off (the pencil is quiet at
first). Rest the pointer on either to pick the ink colour or set the volume. Every pointer
keeps its own colour. On the toolbar and the panels you get your normal cursor back.

<p align="center">
  <img src="res/screenshots/toolbar.png" alt="The toolbar with its pointers, the ink button, the speaker and the close button, and the pencil's colours and thicknesses open above it" width="580">
</p>

You can make your own hand too: describe it, let ChatGPT or another image tool draw it, and
pick the PNG. Waypointer checks it and puts it on a stick.

<p align="center">
  <img src="res/screenshots/settings.png" alt="The Pointers page of the settings: the toolbar's pointers, all of them to pick from, and the colours of the Cursor glove" width="640">
</p>

Every setting is in the settings window: shortcuts, which key clicks for real, the toolbar, the
pointer size, the ink, the tap sound and its volume. On the **Pointers** page you drag pointers
into the toolbar, out of it, or into a new order. Click one to pick the colour it draws in, or
to duplicate it and have it in more than one colour. On the **Drawing** page you pick the ink,
how long drawings stay (with the pencil and with the others), how thick the pencil writes, and
whether a ring spreads where you click with a hand or the laser pointer. It also lists the keys
to hold for straight lines, arrows and rectangles.

On the **General** page you set the shortcuts, whether **Ctrl+Alt+1** to **Ctrl+Alt+8** switch
pointers, which key clicks for real, and the language.

<p align="center">
  <img src="res/screenshots/general.png" alt="The General page of the settings: shortcuts to turn the pointer on or off, clear the drawing, undo the last line and redo it, the switch for Ctrl+Alt+1 to 8, and the keys for clicking for real" width="640">
</p>

On the **Appearance** page you set the pointer's size and its shadow, and where the stick of the
hands comes from: the left, the middle or the right. You can also turn the stick off and keep
just the hand.

<p align="center">
  <img src="res/screenshots/appearance.png" alt="The Appearance page of the settings: the lavender hand on its stick, the pointer size, the side the stick comes from, and the shadow" width="640">
</p>

<p align="center">
  <img src="res/screenshots/drawing.png" alt="The Drawing page of the settings: the pencil's ink colour, the ring where you click, how long drawings stay, how thick the pencil writes, and the keys to hold while drawing" width="640">
</p>

On the **Sound** page you pick the tap sound and its volume, and which pointers play it: the
hands, the pencil or the laser pointer.

<p align="center">
  <img src="res/screenshots/sound.png" alt="The Sound page of the settings: the tap sounds, the volume, and the tap sound on for hands and off for the pencil and the laser pointer" width="640">
</p>

## Desktops

| | KDE Plasma (Wayland) | Hyprland, Sway, other Wayland | GNOME |
|---|:---:|:---:|:---:|
| Hand, laser, drawing, toolbar | ✓ | ✓ | not yet |
| Global shortcuts and Esc | ✓ | bind `waypointer toggle` yourself | |
| Hold Alt, double-tap Shift, hold keys while drawing | ✓ | | |
| Panels stay usable | ✓ | | |

The extras on KDE come from KWin: KGlobalAccel for the shortcuts, its keystate protocol for
Alt, Ctrl and Shift, and small KWin scripts that say where the panels and the cursor are.
GNOME has no layer-shell, which Waypointer needs to draw over other windows.

## Automation

The `waypointer` command drives the running app, and starts it when it isn't running:

```bash
waypointer toggle
```

| Command | Action |
|---|---|
| `on`, `off`, `toggle` | Turn the pointer on, off, or flip it |
| `clear` | Clear the drawing |
| `undo`, `redo` | Take the last line away, or bring it back |
| `style <id>` | Switch to a pointer (`pencil`, `laser` or a hand) and turn it on |
| `sound on`, `off`, `toggle` | Tap sound for the current pointer |
| `volume <0-100>` | Volume of the tap sound, in percent |
| `settings` | Open the settings |
| `quit` | Quit Waypointer |

Links work too: `xdg-open waypointer://style/robot`. So does D-Bus: the service
`de.felitendo.Waypointer` has `Toggle`, `On`, `Off`, `Clear`, `Run` and `State` on `/Waypointer`.

While Waypointer runs, it keeps its state in `$XDG_RUNTIME_DIR/waypointer/state.json`: whether
the pointer is on, the style, whether sound is on, and every style with its `id`, name and type
(`hand`, `custom` or `laser`).

## Building

Waypointer is written in Rust and drawn with [Rune](https://github.com/anomalyco/rune), the
toolkit behind [Hex](https://github.com/anomalyco/hex).

```bash
make test
```

```bash
make run
```

## Credits

The hands, the sounds and the whole idea come from [TinyHand](https://github.com/nilbuild/tinyhand)
by nilbuild. Waypointer brings it to Linux.

## License

MIT. See [LICENSE](LICENSE).
