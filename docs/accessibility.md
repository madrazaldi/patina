# Accessibility

What was checked, how, and what is still missing. Update this file with a change to any of it.

| | Desktop (GPUI) | Terminal | iPhone and iPad |
|---|---|---|---|
| **Keyboard** | Every page, dialog and the player. Tab stays inside dialogs, Escape closes, focus returns. The video view takes mpv's keys. Cmd/Ctrl+K reaches every page and action. | Everything; `?` lists the keys. | Shortcuts for the palette, search, undo and play/pause; lists and menus follow iPadOS's own keyboard navigation. |
| **Screen readers** | Names and roles on cards, rows, buttons (icon-only ones too), the seek slider, bar charts and heatmap days, through AccessKit. Checked in the code, not yet by ear with VoiceOver, NVDA or Orca. | As the terminal reads it: text only, no artwork. Pages are redrawn in place, which some readers announce poorly; the CLI (`patina-tui show stats`, `--json`) prints plain lines. | SwiftUI controls with labels, values and hints; charts and heatmap days have both. The seek bar is adjustable. |
| **Contrast** | A test (`crates/desktop/src/theme.rs`) holds text to WCAG AA (4.5:1) on every surface and accents to 3:1. Faint text and text on red were raised to meet it. | Your terminal's colours. | Secondary text uses the system's levels on dark surfaces. |
| **Reduced motion** | **Reduce motion** in Settings: as the system does, on or off. Stops transitions and other movement of the components. | Nothing moves. | The same setting; "as the system does" follows iOS. |
| **Colour alone** | Watched, selected and warning states also have a mark or a word. | The same. | The same. |

## Known gaps

- The desktop app has one dark theme and no larger-text setting; the operating system's display scaling applies.
- While a video fills the desktop window the pointer stays visible.
