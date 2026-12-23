# EmberSD

[![Version](https://img.shields.io/github/v/release/ifilot/EmberSD)](https://github.com/ifilot/EmberSD/releases/latest)
[![Rust](https://img.shields.io/badge/Rust-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![GitHub Actions](https://github.com/ifilot/EmberSD/actions/workflows/build.yml/badge.svg?branch=main)](https://github.com/ifilot/EmberSD/actions/workflows/build.yml)
[![License GPL-3.0](https://img.shields.io/github/license/ifilot/EmberSD)](LICENSE)
[![AI disclosure — Design 3, Implementation 4, Tests 4, Documentation 4, full human review](https://ifilot.github.io/ai-disclosure/badges/v1/full/D3-I4-T4-C4.svg)](https://ifilot.github.io/ai-disclosure/v1/?scores=D3-I4-T4-C4&review=full)

EmberSD is a single-window Rust and egui utility for flashing and backing up one removable SD or USB drive at a time on x64 Windows and macOS 12 or later (Apple Silicon and Intel).

![EmberSD image selection](docs/EmberSD.png)

The header shows the installed version. Open [About](docs/About.png) for the developer, license and GitHub link. Close it with Escape or the Close button.

## Downloads

Get [the latest release](https://github.com/ifilot/EmberSD/releases/latest) and its SHA-256 checksums.

| Platform | Files | Installation |
| --- | --- | --- |
| Windows x64 | `EmberSD.exe` or `EmberSD-Setup.exe` | Run the portable app or install it for your Windows account. |
| macOS 12+ on Apple Silicon and Intel | `EmberSD.dmg` or `EmberSD-macOS.zip` | Open the disk image or extract the ZIP, then drag EmberSD to Applications. |

Windows builds are unsigned. The Mac app is ad-hoc signed and has not been notarized. Your OS may block the first launch.

Start normally for drag and drop. Windows asks for administrator access during review and reopens EmberSD with your selection. On macOS, a helper requests access to the selected device after confirmation. Close open files on the card if the system cannot unmount it.

## Using EmberSD

**Flashing destroys data on the selected device.** Use a spare card for initial testing. Disconnect unrelated removable storage and double-check the disk number, model and capacity. Keep the executable and image on a separate local drive. Never swap media during the operation. Some readers identify the reader itself and cannot distinguish two identical cards.

1. Choose **Flash** and browse or drop an IMG, ISO, ZIP, GZ, XZ or ZST file. A ZIP needs exactly one IMG or ISO. Other compressed files must decompress directly into a disk image. ISO files are copied byte for byte and must support raw writing to boot.
2. Select a removable device. Windows scans disk numbers 0–63 and excludes the Windows disk. macOS lists physical removable USB and SD media and excludes the physical disks backing the startup volume. Readers reporting fixed media are hidden.
3. Review the selection, approve elevation if prompted, check the erase box and choose **Erase and flash**.

EmberSD reads the entire image before writing to check its expanded size and compute a BLAKE3 digest. It streams a second pass onto the selected drive, flushes writes and reads the written sectors back for comparison. The final partial sector is zero-padded. Sectors beyond the image are left unchanged. This check cannot establish image authenticity or bootability.

![Transfer progress with a simulated card](docs/Progress.png)

For **Backup**, choose a new IMG filename on another local disk with space for the entire card. Select the card and review before starting. EmberSD verifies the saved file against the digest of the bytes read from the card. Existing backups are never overwritten.

Ejection is enabled by default. If the reader rejects the request, use Finder or the Windows eject action. A cancelled flash can leave an unusable card. Flash it again before use.

## Build and test

### macOS

Use a Mac with Xcode Command Line Tools and current stable Rust installed through rustup. Run from the project directory.

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo test --locked
bash package-macos.sh
```

The script builds both architectures, combines them using lipo, signs the bundle, verifies it with codesign and creates a portable ZIP and a drag-to-install DMG under `dist/`. The default signature is ad hoc. Set `APPLE_SIGNING_IDENTITY` to a local signing identity for a certificate-based build. Notarization is separate.

### Windows

On x64 Windows use stable Rust with the MSVC toolchain, Visual Studio C++ Build Tools, Windows SDK and NSIS 3 with `makensis` on PATH. Run in PowerShell from the project directory.

```powershell
cargo test --locked
.\package.ps1
```

The script creates `dist/EmberSD.exe` and `dist/EmberSD-Setup.exe`. To cross-compile from Linux, install MinGW-w64, NSIS, jq and the GNU Rust target, then run the following commands.

```sh
cargo build --locked --release --target x86_64-pc-windows-gnu
mkdir -p dist
cp target/x86_64-pc-windows-gnu/release/embersd.exe dist/EmberSD.exe
makensis -DVERSION="$(cargo metadata --locked --no-deps --format-version 1 | jq -r '.packages[0].version')" installer.nsi
```

Tests use temporary files for transfer operations. The macOS tests include a read-only scan and fixtures for startup disk protection and removable media selection. Windows tests check local volume resolution and scan drives read-only. Linux builds are for layout previews and tests only.

## Releases

[GitHub Actions](https://github.com/ifilot/EmberSD/actions/workflows/build.yml) runs formatting checks, Clippy, tests and packaging on both platforms for pull requests and pushes to `main`. Manual runs also produce build artifacts.

For a new release, update the version in `Cargo.toml`, refresh `Cargo.lock` and review `docs/release.md`. Push a matching `vX.Y.Z` tag on the tested commit. Both native builds must pass before Actions publishes the packages and `SHA256SUMS.txt`.

## Remaining hardware checks

The Mac preview still needs a native launch and hardware test. Use a disposable card to check detection, removal, administrator prompts, volume unmounting, backup, raw writing, read-back and ejection with the intended reader. Confirm a known file survives a backup and restore. Test the installer and uninstaller under a standard Windows account before distributing.

## License

EmberSD is licensed under the [GNU General Public License, version 3](LICENSE) (GPL-3.0-only).
