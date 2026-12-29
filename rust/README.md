# Reminder (Rust / egui rewrite)

Pure Rust desktop version of Reminder for Windows. It keeps the Electron app's
`state.json` data format at `%APPDATA%\Reminder\data\state.json`.

## Build

Requires Rust (MSVC toolchain) and Visual Studio Build Tools.

```powershell
cargo build --release
```

Executable: `target\release\reminder.exe`

## Supported arguments

- `--minimized` — start hidden in the system tray.
- `--autostart` — launch path used by the Windows Run entry; starts hidden when
  `startMinimized` is enabled.

## Features

- Reminder list with enable/pause, master toggle, edit and delete.
- Repeat reminders (interval, fixed time window, weekdays) and one-time reminders.
- Fullscreen reminder popup with icon, message, live clock, countdown progress,
  auto-close, Esc/click close and queued reminders.
- System tray icon with show/toggle/quit actions, close-to-tray dialog.
- Run-on-startup registry integration, dark theme, update check modal, cache
  clear and reset actions.
