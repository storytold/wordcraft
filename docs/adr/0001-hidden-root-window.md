# The root window is never shown

The first window an app opens is the framework's root window, and the app ends when it closes. WordCraft
used to keep it open when the user closed it with other document windows open: it switched to another
window's document and that window disappeared, so the window the user closed stayed and a different one
vanished (#7752). We decided instead that the window the user closes is always the one that goes, and
nothing adopts another document. The app ends only when the last document window closes or the user quits.

On native hosts (macOS, Windows, Linux, BSD) the root window is created hidden and never painted. Every
document window, the first one included, is a child window, so closing a document window closes exactly that
window. The web host is out of scope: it has one window, the page's canvas, which is the root viewport and
draws the document itself, so there it stays as it is. The mechanism comes
from the prototype in storytold/craft-libs#584; the framework docs (`docs/craft-framework.md` in
craft-libs) will carry it.

## Amendment 2026-12-03: X11 keeps a visible root

On X11, XWayland and BSD on X11, egui's windowless root (`RootViewportMode::Windowless`, storytold/egui#91)
returns `UnsupportedConfiguration`. There WordCraft falls back to the visible windowed root. The close
rules in [the spec](../specs/multi-window-close.md) still apply: the window the user closes is the one that
goes, and nothing adopts another document. Revisit when egui supports the windowless root on X11 (asked of
Skylar, 2026-12-03).

## Considered options

- **Root takes over another document** (the old behaviour): no framework change, but it is the reported bug,
  and the moved window loses its position and size.
- **Root shows no document and stays visible**: leaves an empty window the user did not ask for.
- **Root hides when it is closed** (storytold/craft-libs#4218): cannot work on Wayland, where winit's
  `set_visible` is a no-op, so the root never hides and its close button goes dead.
