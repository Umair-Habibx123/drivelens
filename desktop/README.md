# DriveLens desktop app

A Windows app that lists your drives, scans the one you pick, and shows the same dashboard as `DriveLens.ps1`. This page is for building and changing it. To use it, download `DriveLens.exe` from the [latest release](https://github.com/Umair-Habibx123/drivelens/releases/latest), and see the [main README](../README.md).

## Build and run

You need [Rust](https://rustup.rs) 1.92 or later with the MSVC toolchain, and Windows 10 or 11.

```powershell
cd desktop
cargo build --release
.\target\release\drivelens.exe
```

The result is a single `drivelens.exe` of about 1.5 MB. It needs Microsoft Edge WebView2 on the PC it runs on, which comes with Windows 11.

The first build downloads and compiles the dependencies, which takes several minutes. Later builds take about a minute.

## Check a change

Run all of these before opening a pull request. CI runs the same ones.

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

If `cargo fmt` or `cargo clippy` isn't found, run `rustup component add rustfmt clippy`.

### Check the app still agrees with the script

The app and `DriveLens.ps1` must flag the same folders, give the same reasons and allow the same deletes. To compare them on your own drive:

```powershell
cargo build
.\target\debug\drivelens.exe --scan C: --out "$env:TEMP\desktop.json"
cd ..
.\DriveLens.ps1 -Drive C -NoServer -NoOpen
$html = Get-Content .\DriveLens-Report.html -Raw
$json = [regex]::Match($html, '(?s)const D = (\{.*?\});\r?\nconst S').Groups[1].Value
[IO.File]::WriteAllText("$env:TEMP\ps.json", $json)
node desktop\parity.js "$env:TEMP\desktop.json" "$env:TEMP\ps.json"
```

It prints `MATCH` when they agree, or lists each difference. Folder sizes can move slightly between the two scans as apps write files, so only flags, reasons and delete actions count as differences.

`--scan <drive> --out <file>` writes the report JSON without opening a window. It's for this check only.

## Where things are

| File | What it does |
|---|---|
| `src/main.rs` | The window, and the requests the page makes, such as `/api/scan` and `/api/delete` |
| `src/scan.rs` | Scans a drive and builds the report the dashboard reads |
| `src/safety.rs` | Decides what may be deleted. Every delete request is checked here |
| `src/delete.rs` | Deletes, clears, recycles and empties the Recycle Bin, and writes the log |
| `src/rules.rs` | Reads `../rules.json`, the same rules the script uses |
| `src/win.rs` | Drive lists, free space, the Recycle Bin and other Windows calls |
| `src/drives.html` | The drive list that opens first |
| `../template.html` | The dashboard, shared with the script |
| `parity.js` | Compares the app's report with the script's |

The app builds `rules.json` and `template.html` into the executable, so rebuild after changing either.

## Rules for changes

- **Keep both versions in step.** A change to what may be deleted goes in `safety.rs` and in `ActionFor` in `DriveLens.ps1`, with a test in each: a Rust test, and a check in the script's `-SelfTest`.
- **Never follow a link when deleting.** Remove a junction or symbolic link itself, never what it points to. `delete.rs` has a test for this.
- **Only the app's own pages load in the window.** Any other link opens in the default browser.

## Where the app writes

Everything goes in `%LOCALAPPDATA%\DriveLens`:

- `DriveLens-Deletions.log`: one line per deleted item, with the date, how it was deleted, the path and the bytes freed
- `WebView2\`: the browser engine's data, kept here so the app also runs from a read-only folder such as Program Files

The app never deletes anything inside its own folder or `%LOCALAPPDATA%\DriveLens`.
