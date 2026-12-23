<div align="center">

# Blockscope

A portable, native Rust disk usage analyzer for Windows. Find large folders in a live tree without waiting for the scan to finish.

[**Download Blockscope.exe**](https://github.com/ablach-dev/blockscope/releases/latest/download/Blockscope.exe) · [Releases](https://github.com/ablach-dev/blockscope/releases) · [Report an issue](https://github.com/ablach-dev/blockscope/issues)

</div>

![Blockscope for Windows showing the native, animated folder chooser](blockscope.png)

## Getting started

Download **Blockscope.exe** and run it from a folder you can write to. No installer, administrator privileges, or WebView2 runtime is required. The native interface uses egui and OpenGL, with Geist Pixel embedded in the executable.

Blockscope remembers your last window size and whether it was maximized. Normal windows reopen centered and fit within the monitor's work area. No scan starts automatically. Click **Select location**, press **Ctrl+O**, or drop one folder or drive onto the window. Results appear as the scanner finds entries.

Choose **Release notes** beside **Licenses** on the home screen to read what changed in your installed version, even offline. **View on GitHub** opens that release in your browser.

Switch views at any time with the tabs or **Ctrl+1** through **Ctrl+5**. Results update as the scan progresses.

- **Tree** shows folders and files. Use the inward chevrons to collapse all folders. A rescan restores expanded folders and scroll position when it finishes, but clears selections.
- **Treemap** sizes tiles by the selected size measure. Hover to highlight a tile and see its details. Click a folder or grouped tile to zoom in. Press **+** to reach a group too small to click. Use **Up** or **Root** to go back.
- **Largest files** ranks the 500 biggest files across subfolders.
- **File types** groups files by extension. Click a type to see its largest files, then **Back** to return.

**History** opens from the home screen or **Ctrl+5**, even after you stop a scan. Choose a location and set **Before** and **After** with the date selectors or arrows. The other date adjusts if needed to keep the comparison chronological. Hover over the trend line to see saved sizes, oldest to newest, or click a point to set the nearer comparison date. A running or stopped scan can be compared with a completed one, but isn't saved. **Pending** means an apparent decrease may be due to incomplete scanning. Unseen items aren't reported as deleted during a partial scan.

Blockscope keeps up to 30 completed scans per location, with a shared limit of 12 MiB or 1,024 snapshots, whichever comes first. The oldest snapshots expire first. Each includes totals and up to 512 top-level items. **Unknown** means an item may have been skipped or outside that limit. Choose **Manage history** in the three-dot menu to select individual snapshots or all saved scans for that location. **Clear all locations** is separate. Both require confirmation and leave your files untouched.

| To | Do this |
| --- | --- |
| Find the largest items | Sort by **Size**, or hover over the distribution bar to see each item's name and size. Click a folder segment to expand it. |
| Explore a folder | Click anywhere on its row to expand it in place. Click again to collapse it. |
| Select items | Click a file to highlight it. Ctrl-click toggles files or folders; Shift-click selects a range. Right-click the selection to copy paths or review a deletion. Press Esc to clear. |
| Work with an item | Right-click for Open, Show in Explorer, Copy, Copy as path, Rename, Delete or Properties. |
| Change locations | Use the folder icon to start another scan. The home icon clears the results. |
| Refresh one folder | After a full scan, right-click a folder in Tree and choose **Rescan folder**, or select it and press **Ctrl+Shift+R**. Only that branch is read again. Expanded paths and scroll position are restored. Selections inside the replaced branch are cleared. Use F5 to refresh everything and save a full history snapshot. |
| Search the whole scan | Click the magnifier or press **Ctrl+Shift+F**. Combine name fragments, `*` wildcards and whole-number size comparisons: `backup *.iso >1gb` or `*.zip <=500mb`. Units are binary. The count includes all matches; the first 2,000 are shown. |
| Locate a result | Click a search result, or right-click an item in Search, Treemap, Largest files, File types or Cleanup and choose **Show in Tree**. |
| Go back or forward | Use **Alt+Left** and **Alt+Right**, or the mouse side buttons, to revisit views, treemap zoom levels and file type lists within a scan. |
| Navigate the tree | Up/Down move between rows, Home/End jump to the first/last loaded row, Left/Right collapse or expand folders. Hold Shift to extend a range. |
| Use shortcuts | Ctrl+F focuses the tree filter. Ctrl+A selects loaded rows, Ctrl+C copies selected files and folders, F2 renames one item, Alt+Enter shows properties, F5 rescans. |
| Track a deletion | Follow the item name and elapsed time while Windows moves it to the Recycle Bin. Your scan keeps running. |
| Keep a partial result | Stop the scan. Rescan when you want fresh totals. |

## Cleanup

Select **Cleanup** in the results toolbar to review files across all subfolders. By default, the list shows files at least 100 MiB in size that have not been modified for 180 days. Last modified does not mean last used.

- **Filters** sets the minimum size in MiB or GiB, age in days, file type and excluded folders. The toolbar summarizes the active filters.
- Click to select, Ctrl-click to toggle individual files, or Shift-click to select a range. The selection bar shows the count and total size. Choose **Clear selection** to deselect everything or **Review files** to check the selection before confirming a move to the Recycle Bin. Double-click to review one file.
- After scanning, **Duplicates** compares the contents of matching files on demand. Equal group numbers identify identical copies. Nothing is preselected. Keep a copy you trust; the displayed total includes every match, not guaranteed savings.

## Reading the numbers

**Logical size** counts each file name at its full length. After a full scan, click **Logical size** in Tree to measure **Size on disk** using Windows allocation metadata. Click again to return. This optional pass can take longer than the original scan. Cancel keeps the previous results.

Tree, Treemap, Largest files, File types and search use the selected measure. Shared hard links count once under the first measured name; other names contribute zero. Unmeasured files are excluded from the byte total. The footer reports both counts. Sparse, compressed and very small files can occupy less space than their logical length. These numbers are not guaranteed savings. History and Cleanup always use logical size. Rescanning or deleting resets the measure to logical size.

Shares are relative to the scan root. Blockscope skips inaccessible entries, reparse points and items Windows marks as offline or requiring recall. The skipped count opens a report with up to 12 examples per reason. Preview and duplicate checks also avoid reading unpinned files.

For an entire drive or network share, **Tree** also shows the space available to you and the percentage used when Windows reports capacity. The bar turns amber below 10% free. Capacity refreshes after cleanup; files in the Recycle Bin may still occupy space. Folder scans omit the indicator.

## File safety

**Delete** asks for confirmation and sends the item to the Windows Recycle Bin in the background. There is no permanent-delete fallback. Deleting a folder includes everything inside it, even if the scan is still running. Once Windows confirms the move, the row disappears and its parent totals update without restarting the scan. Renaming still starts a fresh scan.

Right-click a file or folder and choose **Delete**, or focus the row and press **Del**. Blockscope protects the Windows installation, boot and recovery data, drive and profile roots, core application container roots and the running executable. Windows upgrade folders at the drive root (`$WINDOWS.~BT`, `$WINDOWS.~WS` and `Windows.old`) are read-only in Blockscope. Use **Settings → System → Storage → Temporary files** to review Windows cleanup options.

Ordinary items inside AppData, ProgramData and Program Files are not blocked just because of their location. Removing application files can still break the affected app. Windows permissions and Recycle Bin restrictions apply.

## Updates and privacy

Scanning runs locally. Blockscope checks the [latest stable GitHub release](https://github.com/ablach-dev/blockscope/releases/latest) in the background on launch. It does not send filenames, paths or scan results. An unavailable network does not prevent scanning.

`%LOCALAPPDATA%\Blockscope` holds scan summaries (including paths and top-level names) in `history.json` and window size, sort order and Cleanup preferences in `preferences.json`. Folder exclusions apply only to the current scan. The full index stays in memory.

Choose **Update and restart** to download a newer version. Blockscope checks the executable's size and SHA-256 digest against GitHub's release metadata before installing. If the executable cannot be replaced, choose a new writable location instead. Starting with the updater in 0.7.1, Blockscope checks the installed file again before restarting. A failed check blocks restart, not the preceding installation. No administrator privileges are requested. Versions through 0.1.2 require one manual restart after updating.

For manual downloads, compare `(Get-FileHash .\Blockscope.exe -Algorithm SHA256).Hash` in PowerShell with the release checksum. A match confirms identical bytes, not publisher identity or safety. If Windows flags a download, leave protection enabled and do not run it.

## Building from source

Use Windows x64, stable Rust with the MSVC toolchain, Visual Studio C++ Build Tools and the Windows SDK.

```powershell
cargo test --locked --release
cargo build --locked --release
```

The portable executable is `target\release\blockscope.exe`. For each release, build with a fresh `--target-dir` reserved for production. Launch the packaged executable from an empty folder, verify it opens directly to the folder chooser, and refresh `blockscope.png` from that window before committing. Use a stable `vMAJOR.MINOR.PATCH` tag matching `Cargo.toml` and upload the same executable as `Blockscope.exe`. Download and launch it again after publishing. The updater ignores prereleases and assets without a SHA-256 digest.

Add `releases/<version>.md` before building. Use `##` headings and plain paragraphs, end with “Thanks for using Blockscope!” and publish the same file as the GitHub release notes.

Build the final package from the clean, committed source. Run `.\release-checksum.ps1 -Exe <path-to-Blockscope.exe>` from the repository root and attach the resulting `SHA256SUMS.txt` alongside the executable. Tag the exact commit listed in the file. Never replace a published executable under the same version; issue a new patch instead.

## License

Starting with **0.2.0**, Blockscope is source-available under the [Blockscope License](LICENSE). Personal use, internal business use, private builds and private modifications are free. You may share the official download link, but you need written permission to redistribute, bundle or sell Blockscope or its modified versions.

Earlier versions released under MIT retain their original terms. Geist Pixel Square is distributed under the [SIL Open Font License](FONT-LICENSE.txt). Libraries and fallback fonts retain their [third-party licenses](THIRD-PARTY-NOTICES.txt). The executable includes these notices under **Licenses**.
