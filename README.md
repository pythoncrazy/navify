# <img src="assets/navify.svg" width="36" alt=""> Navify

Navify plays music from your [Navidrome](https://www.navidrome.org/) or [OpenSubsonic](https://opensubsonic.net/) server on Linux, macOS, and Windows.

[Get started](#get-started) · [Keyboard shortcuts](#keyboard-shortcuts) · [Package sizes](#package-sizes) · [Development](docs/development.md)

![Navify with a demo library on the left, albums in the center, and the current song on the right](docs/screenshot.png)

- **Find music.** Search for songs, albums, and artists. Browse genres, folders, and similar artists.
- **Control playback.** Use gapless playback, crossfade, and ReplayGain. Set a bit rate limit for slow connections.
- **Follow the lyrics.** Select a line to play that part of the song.
- **Manage your queue.** Drag songs to change their order. Save the queue on your server or add songs to a playlist.
- **Listen in the background.** Use media keys or the system tray. Your server can send your listening history to Last.fm or ListenBrainz.

## Get started

Navify 0.1.0 is a draft. [Build from source](#build-from-source) if [Releases](https://github.com/pythoncrazy/navify/releases) has no package for your system.

| System | Package | Installation |
| --- | --- | --- |
| Debian or Ubuntu | `.deb` for amd64 or arm64 | Run `sudo apt install ./navify_*.deb` in a directory with only the selected package. |
| Arch Linux | `PKGBUILD-<target>` and matching `.tar.gz` | Put both files in one directory. Rename the first file to `PKGBUILD`. Run `makepkg -si`. |
| Other Linux | `.AppImage` for x86_64 or aarch64 | Make the file executable with `chmod +x`. Open it. |
| Windows | `x64-setup.exe` | Run the installer. |
| macOS | `.dmg` for Apple silicon (aarch64) or Intel (x64) | Open the disk image. Drag Navify to Applications. |

The Windows and macOS packages have no signature. Check your file against `SHA256SUMS` in the release.
On macOS, Gatekeeper blocks applications with no signature. Run `xattr -dr com.apple.quarantine /Applications/Navify.app` in Terminal to allow Navify.

Open Navify. Enter your server address, username, and password. Select **Log In**.
If you select **Remember password**, Navify stores the password in your system keyring.

### Linux

Navify needs ALSA and D-Bus. It uses Wayland when available.
Navify uses software rendering on Linux unless you select a renderer.
On GNOME Wayland, the Adwaita title bar follows the desktop light or dark setting. The player stays dark.

AppImage files need FUSE (`libfuse2` on Debian or Ubuntu, `fuse2` on Arch Linux, `fuse-libs` on Fedora).
If FUSE is not installed, run the file with `--appimage-extract-and-run`.

For background playback, enable the system tray in **Settings**. GNOME needs the AppIndicator extension.
Run the AppImage with `--install` to add Navify to the applications menu. Run it with `--uninstall` to remove the entry and icons.

## Keyboard shortcuts

Press `Ctrl+/` to see all shortcuts. Change them in **Settings**. On macOS, use `Cmd` instead of `Ctrl`.

| Action | Default keys |
| --- | --- |
| Play or pause | `Space` |
| Previous or next track | `Ctrl+Left` or `Ctrl+Right` |
| Seek back or forward 5 seconds | `Shift+Left` or `Shift+Right` |
| Open quick search | `Ctrl+K` |
| Go to the search field | `Ctrl+L` |
| Open Settings | `Ctrl+,` |
| Enter or exit full screen with a track in the queue | `F11` |
| Close the window and keep playing if the tray is on | `Ctrl+W` |
| Quit Navify | `Ctrl+Q` |

## Package sizes

The [Navify 0.1.0](https://github.com/pythoncrazy/navify/tree/v0.1.0) draft downloads are **96.1% to 97.7% smaller** than the corresponding [Feishin 1.17.0](https://github.com/jeffvli/feishin/releases/tag/v1.17.0) downloads.

| System | Navify download | Feishin download | Navify unpacked | Feishin unpacked |
| --- | ---: | ---: | ---: | ---: |
| Linux x86_64 | 6.74 MB | 172.42 MB | 14.62 MB | 628.32 MB |
| Linux arm64 | 6.11 MB | 167.40 MB | 12.25 MB | 633.21 MB |
| Windows x64 | 5.58 MB | 187.00 MB | 11.58 MB | 675.27 MB |
| macOS Apple silicon | 4.93 MB | 214.44 MB | 9.52 MB | 588.97 MB |
| macOS Intel | 5.58 MB | 221.65 MB | 11.44 MB | 597.01 MB |

Downloads are the `.deb`, `.exe`, and `.dmg` files. Unpacked sizes count regular files in the Debian package, Windows application, or macOS app bundle.
They exclude installer tools, file system overhead, and user data. One MB is 1,000,000 bytes.

## Build from source

Install [Rust 1.92 or later](https://rustup.rs/). Install the build dependencies for your system first:

- Debian or Ubuntu: `sudo apt install build-essential libasound2-dev libdbus-1-dev pkg-config`
- Arch Linux: `sudo pacman -S base-devel alsa-lib dbus pkgconf`
- Fedora: `sudo dnf install gcc pkgconf-pkg-config alsa-lib-devel dbus-devel`
- Windows: install the Visual Studio C++ Build Tools (Desktop development with C++).

Run these commands from the repository root:

```sh
cargo install --locked --path .
navify
```

On Linux, `navify --install` adds the menu entry and icons, and `navify --uninstall` removes them. See the [development guide](docs/development.md) for tests and packaging.

## License and credits

[GPL-3.0-or-later](LICENSE) · [Local crate patches](patches/README.md) · [Figtree](assets/fonts/OFL.txt) · [Lucide](assets/fonts/LUCIDE-LICENSE.txt) · [Phosphor](assets/fonts/PHOSPHOR-LICENSE.txt)

Claude Opus 5.5 by Anthropic wrote the original code with human direction and review.
