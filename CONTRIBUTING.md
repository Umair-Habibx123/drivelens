# Contributing to DriveLens

Thanks for helping make DriveLens better. Bug reports, ideas and pull requests are all welcome.

## Report a bug or suggest an idea

[Open an issue](https://github.com/Umair-Habibx123/drivelens/issues/new/choose) and pick a template. For bugs, include:
- your Windows version
- whether you ran DriveLens as administrator
- any message shown in the console window

Don't paste your scan report, because it lists your folder names.

## Add a detection rule

Most improvements are new rules: a cache or folder that DriveLens should flag. Rules live in `rules.json`, which the PowerShell script and the desktop app both read:

```json
{
  "id": "yarn",
  "label": "Yarn cache",
  "verdict": "Safe",
  "act": "clean",
  "why": "Packages Yarn can download again.",
  "paths": ["{local}\\Yarn\\Cache"]
}
```

| Field | Meaning |
|---|---|
| `id` | Short unique name |
| `label` | What people see in the dashboard |
| `verdict` | `Safe` (rebuilds itself), `Review` (check first) or `Keep` (never delete by hand) |
| `act` | What the dashboard may do: `clean` (empty it, keep the folder), `cleanold` (the same, but keep files changed in the last day), `remove` (delete the folder), `bin` (empty the Recycle Bin) or `none` (only the steps in `why`) |
| `mode` | Optional. `delete` makes permanent deletion the default instead of the Recycle Bin, for folders such as `node_modules` with so many files that recycling them is slow |
| `why` | One plain sentence explaining the verdict, and how to clear it when `act` is `none` |
| `paths` | Exact folders to match. Use `{drive}`, `{user}`, `{local}` (AppData\\Local), `{roaming}` (AppData\\Roaming) and `{windows}` |
| `names` | Folder names to match anywhere outside system and app folders, such as `node_modules` |
| `markers` | Optional. For a name rule, files of which one must sit next to the folder, such as `Cargo.toml` beside `target` |

Only mark something `Safe` if deleting it can never lose someone's work. Use `"act": "none"` for anything that should be cleared by its own tool (Docker, pnpm, Disk Cleanup), so DriveLens never deletes it by hand.

## Make a change

1. Fork the repository and create a branch.
2. Make your change, then run DriveLens on your own PC to check it:
   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File .\DriveLens.ps1
   ```
3. Open a pull request that describes what changed and why.

Before opening a pull request, run the checks:

```powershell
.\DriveLens.ps1 -SelfTest          # the delete engine and its safety rules
cd desktop; cargo test; cd ..       # the desktop app, if you changed it
```

Automatic checks run on every pull request. They lint the PowerShell, run the self-test, scan a drive on Windows, check that the dashboard's JavaScript parses, and build and test the desktop app.

## Guidelines

- **Delete only what was confirmed:** DriveLens deletes nothing unless the person confirms it in the dashboard, and the server checks every path again with `ActionFor` (PowerShell) or `Protection::action_for` (desktop). Keep both in step, and add a self-test case for any new protection.
- **Never follow links:** delete code must remove a junction or symbolic link itself, never what it points to.
- **No dependencies:** keep it working on stock Windows PowerShell 5.1, with nothing to install.
- **Plain language:** write UI text that anyone can understand.
