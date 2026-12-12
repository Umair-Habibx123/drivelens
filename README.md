# DriveLens

**Find out what's filling your Windows drive, and safely delete what you don't need.**

[![CI](https://github.com/Umair-Habibx123/drivelens/actions/workflows/ci.yml/badge.svg)](https://github.com/Umair-Habibx123/drivelens/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/Umair-Habibx123/drivelens?label=release)](https://github.com/Umair-Habibx123/drivelens/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

**Status:** v1.1.0, actively maintained. Tested on Windows 11, and on Windows Server in CI. It should also work on Windows 10, but that hasn't been tested yet.

DriveLens scans a drive and shows a dashboard of which folders use the most space. It marks each one as safe to delete or worth checking first, explains why, and lets you delete it after you confirm. Scanning only reads your drive.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/overview-dark.png">
  <img alt="DriveLens overview: free and used space, drive health, a treemap of the biggest folders and a details panel" src="docs/screenshots/overview-light.png">
</picture>

<sub>Screenshots use demo data.</sub>

## Get started

DriveLens comes in two forms with the same dashboard. Pick one from the **[latest release](https://github.com/Umair-Habibx123/drivelens/releases/latest)**:

| | Desktop app | Script |
|---|---|---|
| Download | `DriveLens.exe` | `DriveLens-vX.Y.Z.zip` |
| Runs as | Its own window | A page in your browser |
| Which drive | Lists your drives and asks | The drive the folder is on, or `-Drive E` |
| Needs | Microsoft Edge WebView2, included in Windows 11 | Windows PowerShell 5.1, included in Windows |

### Desktop app

1. Download `DriveLens.exe` and double-click it.
2. If Windows SmartScreen says it protected your PC, click **More info**, then **Run anyway**. The app isn't code-signed, so Windows warns about it until enough people have run it.
3. Click **Scan** next to the drive you want to look at.

The results open when the scan finishes. A full 240 GB drive with 2.2 million files takes 15 to 50 seconds. To look at another drive, click **Drives** at the top of the dashboard.

### Script

1. Download `DriveLens-vX.Y.Z.zip` and extract it.
2. Double-click **`DriveLens.cmd`**.
3. The dashboard opens in your browser when the scan finishes.

Keep the small console window open while you use the dashboard, because it powers the File Explorer, Delete and Rescan buttons. It closes by itself about a minute after you close the page.

To run the script from PowerShell instead, open the extracted folder and run:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\DriveLens.ps1
```

### Run as administrator for fuller results

Without administrator rights, DriveLens can't measure or clear some system folders, such as Windows temp files and the Windows Update cache, and it can't show SSD wear and temperature. In the app, click **Restart as administrator** on the drive list. For the script, right-click `DriveLens.cmd` and choose **Run as administrator**.

## Find what's using the space

- **Treemap:** the biggest folders at each level. Click a box to see its details, double-click to look inside, and press <kbd>Backspace</kbd> to go back up.
- **Colors:** green is safe to delete, yellow needs a check first, gray is everything else.
- **Details panel:** the size, location, verdict and reason for the selected box, and its largest subfolders.
- **Right-click menu:** open in File Explorer, show in the parent folder, copy the path, or delete.
- **Drive health:** free space, disk and file system health, and SSD wear and temperature when Windows reports them.

| Color | Meaning | Examples |
|---|---|---|
| 🟩 Green | **Safe to delete.** It rebuilds itself. | Temp files, browser and shader caches, crash dumps, npm, pip, uv and Yarn caches, `.next`, Rust `target` and other build output |
| 🟨 Yellow | **Needs review.** It could be safe, but check first. | `node_modules`, Python environments, Gradle, NuGet and Maven caches, AI models, driver installer leftovers, Downloads, Recycle Bin, hibernation file |
| ⬜ Gray | **Everything else.** Leave it unless you know what it is. | Windows, installed apps, your documents |

DriveLens recognizes developer space that general tools don't label, such as package caches, `node_modules`, Python environments, framework build folders, and Rust and Maven `target` folders. It only flags a folder named `target` when a `Cargo.toml` or `pom.xml` sits next to it.

## Free up space

> [!WARNING]
> Choosing **Delete permanently**, clearing a cache, or emptying the Recycle Bin can't be undone. When you're unsure about something, use **Move to Recycle Bin** or leave it alone.

### Clear every safe item at once

1. Open the **Clean up** tab.
2. Close your browsers, code editors and dev servers, so fewer files are in use.
3. Click **Clear safe items**. The button shows how much space they take.
4. Untick anything you want to keep, then click the **Clear** button, which counts the items still ticked.

Caches are emptied and the folders themselves stay. Build folders such as `.next` and `target` are deleted for good, and your next build recreates them.

### Delete one folder

1. Select the folder in the treemap, or expand a row under **Everything flagged** on the **Clean up** tab.
2. Click **Delete…**, press <kbd>Delete</kbd>, or right-click the folder and choose **Delete…**. For a safe cache, the button is **Clear…**.
3. Choose **Move to Recycle Bin** or **Delete permanently**.
   - **Move to Recycle Bin:** you can restore it, but the space only comes back when you empty the Recycle Bin.
   - **Delete permanently:** frees the space now.
4. Confirm:
   - For a yellow folder, tick **I've checked what's in it and don't need it**.
   - For a gray folder, type its name. DriveLens doesn't know what it is, so it makes you name it.

Dependency folders such as `node_modules` default to **Delete permanently**, because they hold so many small files that the Recycle Bin is slow and they reinstall anyway.

If the folder holds a Git project, the dialog warns you that unpushed work is lost. If it's in OneDrive, it warns you that it's also removed from OneDrive online and from your other devices.

### Empty the Recycle Bin

On the **Clean up** tab, click **Empty Recycle Bin**. It shows the bin's size as Windows reports it, which includes items you deleted earlier.

### See what you got back

The result shows how much space was freed and how much is free now. Click **Rescan to update the map** to see the new sizes.

### What Disk Cleanup and DriveLens can't delete for you

Some of the biggest space users have no folder you can delete. The **Clean up** tab has steps for each:

- **Old Windows components (WinSxS):** run the component cleanup commands as administrator.
- **Restore points:** lower **Max Usage** in System Protection.
- **Hibernation file:** run `powercfg /h off` as administrator. This also turns off Hibernate and Fast Startup.
- **Docker, pnpm, Ollama and Android emulators:** clean up from the tool itself. DriveLens explains how, but never deletes their files by hand.

## What DriveLens will never delete

Whatever the page asks, DriveLens checks every item again before it deletes anything. It refuses:

- Windows, Program Files, ProgramData, and the AppData folders themselves
- your Documents, Desktop, Downloads, Pictures, Videos and Music folders, as whole folders
- other people's profiles, and credential folders such as `.ssh`
- `.git` folders and anything inside one
- system files such as `pagefile.sys`, and the DriveLens folder and anything inside it
- folders that should be cleaned by their own tool, such as Docker data or the pnpm store
- anything that wasn't in the current scan

When DriveLens deletes a folder, it removes any junction or shortcut link inside it, never the folder the link points to.

## When something goes wrong

| What you see | What to do |
|---|---|
| **N items were in use or protected and left in place.** | An app is still using those files. Close it, then delete or clear the same item again. Everything else was deleted. |
| **The Recycle Bin only has room for X GB, but this is Y GB.** | Moving it would make Windows erase older items in the bin for good. Empty the Recycle Bin first, or choose **Delete permanently**. |
| **This drive's Recycle Bin deletes files immediately.** | The drive has no Recycle Bin, or it's turned off. Choose **Delete permanently**, or keep the folder. |
| **… can't be deleted from DriveLens.** | It's protected. The reason shown for it says how to clean it up instead. |
| **… isn't part of this scan.** | The page is older than the last scan. Click **Rescan**. |
| **This page is out of date.** | DriveLens restarted since you opened the page. Run DriveLens again. |
| The Delete, File Explorer and Rescan buttons are greyed out | The script's console window closed. Run DriveLens again. |
| A folder is still big after clearing it | Files changed in the last day are kept in temp folders, and files in use are skipped. Rescan after closing apps. |

## Safety and privacy

- **Scanning only reads.** Nothing is deleted until you confirm it in a dialog that names the folder.
- **Offline:** nothing leaves your PC. There's no telemetry, account or internet connection.
- **Locked down:** the desktop app runs everything inside its own window, with nothing listening on the network. The script's page talks to a small server on `127.0.0.1` that accepts connections from your own PC only, needs a one-time key, and refuses requests from other websites. [SECURITY.md](SECURITY.md) has the details.
- **Files written:**
  - `DriveLens-Deletions.log`: a record of everything you delete, with the date, how, and how much was freed. The app keeps it in `%LOCALAPPDATA%\DriveLens`; the script keeps it in its own folder.
  - `DriveLens-Report.html` (script only): the last scan, in the script's folder. It lists your folder names, so don't share it publicly.

## Script options

| Option | What it does |
|---|---|
| `-Drive E` | Scan drive E instead of the drive the folder is on |
| `-NoServer` | Only write `DriveLens-Report.html`, without the File Explorer, Delete and Rescan buttons |
| `-NoOpen` | Don't open the browser |
| `-SelfTest` | Check the delete engine and its safety rules on throwaway folders, then exit |

## Requirements and limits

- **Windows 11 or 10.** The app needs Microsoft Edge WebView2, included in Windows 11. The script needs Windows PowerShell 5.1, included in Windows.
- **Folder-level scan:** small folders are grouped together, and DriveLens doesn't list or delete single files inside folders. To pick single files, open the folder in File Explorer from the dashboard.
- **No duplicate finder:** DriveLens doesn't look for duplicate files.
- **Fastest scan of huge drives:** WizTree reads the drive's file table directly, so it's faster on drives with tens of millions of files.
- **Drive health** is what Windows reports, not a full disk test.
- **Uninstall:** delete `DriveLens.exe` and `%LOCALAPPDATA%\DriveLens`, or the script's folder. Nothing else is installed.

## Contributing

Bug reports, detection ideas and pull requests are welcome:
- [CONTRIBUTING.md](CONTRIBUTING.md) explains how to add a rule in `rules.json` and run the checks.
- [desktop/README.md](desktop/README.md) explains how to build the desktop app.
- [CHANGELOG.md](CHANGELOG.md) lists what changed in each release.
- [SECURITY.md](SECURITY.md) explains how to report a security problem privately.

## License

[MIT](LICENSE) © 2026 [Umair Habib](https://github.com/Umair-Habibx123). If DriveLens saved you some space, a ⭐ helps others find it.
