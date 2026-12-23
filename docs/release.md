## What's new in v0.2.0

- See the running version beside the EmberSD logo.
- Open **About** to find the developer, license, Rust and egui details, and a link to the project on GitHub.
- Press Escape, click Close, or click outside the dialog to return to your current step.

The flash, backup and verification routines are unchanged from v0.1.0.

## Downloads

| Platform | Download |
| --- | --- |
| Windows x64, portable | `EmberSD.exe` |
| Windows x64, installer | `EmberSD-Setup.exe` |
| macOS 12+, Apple Silicon and Intel | `EmberSD.dmg` or `EmberSD-macOS.zip` |

The Windows builds are unsigned. The macOS app is ad-hoc signed and has not been notarized. Your OS may block the first launch.

**Use a spare card for initial testing.** Flashing overwrites the selected device. Tests cover simulated transfers and read-only detection. Physical card compatibility is still being evaluated. Readers that identify as fixed disks are hidden.

Use `SHA256SUMS.txt` to check your download.

EmberSD is distributed under GPL-3.0-only. The corresponding source is available in the source archives below.
