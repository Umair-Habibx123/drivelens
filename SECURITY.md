# Security policy

## How DriveLens handles your system

- **Scanning is read-only.** It only reads file and folder sizes.
- **Deleting needs your confirmation.** Nothing is deleted unless you confirm it in the dashboard. DriveLens then checks every path again on its own side, whatever the page sent. It refuses:
  - anything not in the current scan
  - Windows, Program Files, ProgramData, AppData itself, other people's profiles, your personal folders (Documents, Desktop, Downloads and the like), `.ssh` and other credential folders
  - `.git` folders and anything inside one, system files, junctions and links, and the DriveLens folder
  - folders whose rule says to use another tool, such as Docker, pnpm or Disk Cleanup
- **Links are never followed.** Deleting a folder removes a junction or link inside it, never what it points to.
- **The Recycle Bin is checked first.** If moving a folder there would overflow the bin, and Windows would erase older items for good, DriveLens stops and says so.
- **Every deletion is logged** to `DriveLens-Deletions.log`.
- **Offline:** it sends nothing over the internet and has no telemetry.
- **Local server (PowerShell version):** while the dashboard is open, a small web server runs on `127.0.0.1`. It:
  - only accepts connections from the same PC
  - requires a random one-time key that's only in your page
  - rejects requests from other websites, and only deletes on a POST with its own header, which other websites can't send
  - can't be framed by another page, so its buttons can't be clickjacked
  - only acts on locations that appear in the current scan
- **Desktop app:** the page talks to the app inside its own window, so nothing listens on the network at all. Links to other sites open in your browser, never in the app window.
- **Automatic shutdown:** the server stops about a minute after you close the dashboard.

## Reporting a vulnerability

Please don't open a public issue for security problems. Report them privately through [GitHub's private vulnerability reporting](https://github.com/Umair-Habibx123/drivelens/security/advisories/new), or email umairhabibabc@gmail.com.

Include the steps to reproduce the problem and what an attacker could do. You'll get a reply within a week.

## Supported versions

Security fixes go into the latest release.
