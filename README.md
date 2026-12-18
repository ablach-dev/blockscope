<div align="center">

# Blockscope

A portable disk usage analyzer for Windows. Find large folders in a live tree without waiting for the scan to finish.

[**Download Blockscope.exe**](https://github.com/ablach-dev/blockscope/releases/latest/download/Blockscope.exe) · [Releases](https://github.com/ablach-dev/blockscope/releases) · [Report an issue](https://github.com/ablach-dev/blockscope/issues)

</div>

![Blockscope's monochrome folder chooser on Windows](preview.png)

## Getting started

Download the single executable and run it from a folder you can write to. No installer or administrator privileges are required. Blockscope uses the [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/), included with Windows 11 and most Windows 10 installations.

Nothing is scanned on startup. Click **Select location** and choose a folder or drive. Results appear as the scanner finds entries.

| To | Do this |
| --- | --- |
| Find the largest items | Sort by **Size**, or click a segment in the distribution bar. |
| Explore a folder | Click anywhere on its row to expand it in place. Click again to collapse it. |
| Work with an item | Right-click for Open, Show in Explorer, Copy, Copy as path, Rename, Delete or Properties. |
| Change locations | Use the folder icon to start another scan. The home icon clears the results. |
| Keep a partial result | Stop the scan. Rescan when you want fresh totals. |

## Reading the numbers

Sizes are logical file lengths, not allocated disk space. Shares are relative to the selected scan root. Hard links can be counted more than once; compressed and sparse files may occupy less space than shown. Inaccessible entries and reparse points, including directory junctions, are skipped rather than followed. The footer reports the skipped count.

## File safety

**Delete** asks for confirmation and sends the item to the Windows Recycle Bin. There is no permanent-delete fallback. Deleting a folder includes everything inside it, even if the scan is still running. Renaming or recycling an item starts a fresh scan.

Blockscope restricts changes to ordinary local items. Drive roots, system locations, profile roots, known personal folder roots and the running application are protected. The context menu explains when an action is unavailable. Windows permissions still apply.

## Updates and privacy

Scanning runs locally. Blockscope checks the [latest stable GitHub release](https://github.com/ablach-dev/blockscope/releases/latest) in the background on launch. It does not send filenames, paths or scan results. An unavailable network does not prevent scanning.

If a newer version is available, Blockscope asks before downloading it. It checks the executable's size and SHA-256 digest against GitHub's release metadata before installing. Reopen the app to use the new version. If the executable cannot be replaced, choose a new writable location instead. The update flow does not request elevation.

## Building from source

Use Windows x64, stable Rust with the MSVC toolchain, Visual Studio C++ Build Tools and the Windows SDK.

```powershell
cargo test --locked --release
cargo build --locked --release
```

The portable executable is `target\release\blockscope.exe`. For releases, use a stable `vMAJOR.MINOR.PATCH` tag matching `Cargo.toml` and upload the executable as `Blockscope.exe`. The updater ignores prereleases and assets without a SHA-256 digest.

## License

Blockscope is [MIT licensed](LICENSE). The bundled Geist Pixel Square font is distributed under the [SIL Open Font License](FONT-LICENSE.txt).
