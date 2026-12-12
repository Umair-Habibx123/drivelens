# Changelog

All notable changes to DriveLens are listed here. This project follows [Semantic Versioning](https://semver.org/).

## [1.1.0] - Unreleased

### Added

- **Delete from the dashboard:** right-click or select any item and choose **Delete** or **Clear**, or press <kbd>Delete</kbd>. Safe caches are emptied in place; other folders go to the Recycle Bin by default, or are deleted for good if you choose. Unflagged folders need their name typed to confirm.
- **Clear safe items:** one button on **Clean up** clears every safe cache and build folder, with a checklist first.
- **Empty Recycle Bin** from the dashboard, with its real size as Windows reports it.
- **Safety checks on every delete:** a protected-path check run by DriveLens itself, never following junctions, a Recycle Bin room check, a deletion log, and a self-test (`-SelfTest`). Nothing inside the DriveLens folder can be deleted.
- **Desktop app:** `DriveLens.exe` on the releases page lists your drives, asks which to scan and shows the same dashboard, with nothing listening on the network. It can restart itself as administrator. The source is in `desktop/`.
- **New detection rules:** Rust and Maven `target` folders (only beside `Cargo.toml` or `pom.xml`), crash dumps and error reports, graphics shader caches, driver installer leftovers, Windows upgrade leftovers, npx and pnpm metadata caches, Go build and module caches, Maven, test browsers (Playwright, Puppeteer, Cypress), editor caches, app caches (Discord, Slack, Spotify) and the Windows Installer cache.
- **System storage step:** component store cleanup and restore point sizes, which Disk Cleanup and folder scans can't show.
- **Troubleshooting** in the README for every message the delete dialog can show.

### Changed

- Rules moved to `rules.json`, shared by the script and the desktop app.
- The local server sends headers that stop other pages from framing the dashboard.
- CI also runs the self-test, builds and tests the desktop app, and checks that the app and the script report the same results.

## [1.0.0] - 2026-11-09

First public release.

### Added

- **Fast scan:** a parallel scan of any local drive, usually under a minute.
- **Dashboard:** free and used space, drive health, a clickable treemap, a top-folders pie chart and a details panel.
- **File Explorer actions:** right-click any item to open it, show it in its parent folder, or copy its path.
- **Detection rules:** finds caches and build output from browsers, npm, pip, uv, Yarn, pnpm, Gradle, NuGet, Cargo, Bun, Hugging Face, Ollama, Docker, `node_modules`, Python environments, Terraform and frameworks such as Next.js.
- **Cleanup guide:** steps with current sizes, copy-ready commands and Disk Cleanup advice.
- **Rescan:** rescan from the dashboard without restarting the tool.
- **Any drive:** run it from any drive, or scan another one with `-Drive`.
- **Light and dark mode.**

[1.1.0]: https://github.com/Umair-Habibx123/drivelens/compare/v1.0.0...HEAD
[1.0.0]: https://github.com/Umair-Habibx123/drivelens/releases/tag/v1.0.0
