# DriveLens: scans the drive this folder is on and opens a dashboard.
# Scanning only reads your drive. It writes DriveLens-Report.html in this folder and, while the
# dashboard is open, serves it on a private local address (127.0.0.1) so the page can open
# folders in File Explorer, rescan, and delete what you confirm. Deleting is checked again
# here against the protected-path rules, and every deletion is logged to DriveLens-Deletions.log.
#   .\DriveLens.ps1             scan the drive this folder is on
#   .\DriveLens.ps1 -Drive E    scan another drive
#   .\DriveLens.ps1 -NoServer   only write DriveLens-Report.html, without File Explorer, Delete or Rescan buttons
#   .\DriveLens.ps1 -SelfTest   check the delete engine and its safety rules on throwaway folders, then exit
param([string]$Drive, [switch]$NoOpen, [switch]$NoServer, [switch]$SelfTest)
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path

if ($Drive) { $Drive = $Drive.Substring(0, 1).ToUpper() + ':' }
else { $Drive = (Split-Path -Qualifier $here).ToUpper() }
if ($Drive -notmatch '^[A-Z]:$') { throw 'Copy this folder onto a local drive, such as D:\DriveLens, and run it from there.' }

Add-Type -TypeDefinition @'
using System;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Diagnostics;
using System.Collections.Generic;
using System.Collections.Concurrent;
using System.Runtime.InteropServices;
using System.Threading;
public class SMResult {
  public Dictionary<string,long> Tree = new Dictionary<string,long>(StringComparer.OrdinalIgnoreCase);
  public Dictionary<string,long> RuleSizes = new Dictionary<string,long>();
  public Dictionary<string,long> PathSizes = new Dictionary<string,long>(StringComparer.OrdinalIgnoreCase);
  public Dictionary<string,string> PathRule = new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
  public Dictionary<string,long> RootFiles = new Dictionary<string,long>(StringComparer.OrdinalIgnoreCase);
  public long Total, Files, Links;
  public long Unreadable;
}
public static class SMScan {
  const int MaxDepth = 6;
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct FindData {
    public uint Attributes;
    public uint C1, C2, A1, A2, W1, W2;
    public uint SizeHigh, SizeLow, Res0, Res1;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string Name;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 14)] public string AltName;
  }
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  static extern IntPtr FindFirstFileExW(string name, int level, out FindData data, int op, IntPtr filter, int flags);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  static extern bool FindNextFileW(IntPtr h, out FindData data);
  [DllImport("kernel32.dll")] static extern bool FindClose(IntPtr h);
  [DllImport("kernel32.dll")] static extern IntPtr GetStdHandle(int n);
  [DllImport("kernel32.dll")] static extern bool GetConsoleMode(IntPtr h, out uint m);
  [DllImport("kernel32.dll")] static extern bool SetConsoleMode(IntPtr h, uint m);

  public static long FilesSoFar, BytesSoFar;
  public static volatile bool Done;
  public static SMResult Result;
  public static string Failure;
  static string[] skipNames;
  static Dictionary<string,string[]> markers;

  // Stops a click in the console window from pausing the scan.
  public static void DisableClickPause() {
    try {
      IntPtr h = GetStdHandle(-10);
      uint m;
      if (GetConsoleMode(h, out m)) SetConsoleMode(h, (m & ~(uint)0x40) | 0x80);
    } catch { }
  }

  public static void Begin(string root, Dictionary<string,string> exact, Dictionary<string,string> names, string[] skip, Dictionary<string,string[]> marks) {
    skipNames = skip;
    markers = new Dictionary<string,string[]>(marks, StringComparer.OrdinalIgnoreCase);
    Interlocked.Exchange(ref FilesSoFar, 0);
    Interlocked.Exchange(ref BytesSoFar, 0);
    Result = null; Failure = null; Done = false;
    var t = new Thread(() => {
      try { Result = Run(root, exact, names); }
      catch (Exception e) { Failure = e.Message; }
      Done = true;
    });
    t.IsBackground = true;
    t.Start();
  }

  static SMResult Run(string root, Dictionary<string,string> exact, Dictionary<string,string> names) {
    var r = new SMResult();
    var ex = new Dictionary<string,string>(exact, StringComparer.OrdinalIgnoreCase);
    var nm = new Dictionary<string,string>(names, StringComparer.OrdinalIgnoreCase);
    var stack = new ConcurrentStack<string[]>();
    int pending = 1;
    stack.Push(new string[] { root, null, null });
    int count = Math.Max(2, Math.Min(8, Environment.ProcessorCount));
    var workers = new Thread[count];
    string failure = null;
    for (int w = 0; w < count; w++) {
      workers[w] = new Thread(() => {
        try {
          while (Volatile.Read(ref pending) > 0) {
            string[] item;
            if (!stack.TryPop(out item)) { Thread.Sleep(1); continue; }
            try { Visit(item, r, ex, nm, stack, ref pending); }
            finally { Interlocked.Decrement(ref pending); }
          }
        } catch (Exception e) { failure = e.Message; Volatile.Write(ref pending, 0); }
      });
      workers[w].IsBackground = true;
      workers[w].Start();
    }
    foreach (var t in workers) t.Join();
    if (failure != null) throw new Exception(failure);
    return r;
  }

  // A name rule can require a file next to the folder, such as Cargo.toml beside "target",
  // so that a folder that only shares the name is never flagged.
  static bool NameRuleAllowed(string parent, string name, string full) {
    foreach (var s in skipNames) if (full.IndexOf(s, StringComparison.OrdinalIgnoreCase) >= 0) return false;
    string[] need;
    if (!markers.TryGetValue(name, out need)) return true;
    foreach (var m in need) if (File.Exists(@"\\?\" + parent + "\\" + m)) return true;
    return false;
  }

  static void Visit(string[] item, SMResult r, Dictionary<string,string> ex, Dictionary<string,string> nm, ConcurrentStack<string[]> stack, ref int pending) {
    string path = item[0], rule = item[1], rulePath = item[2];
    bool isRoot = path.Length == 2;
    FindData d;
    IntPtr h = FindFirstFileExW(@"\\?\" + path + @"\*", 1, out d, 0, IntPtr.Zero, 2);
    if (h == new IntPtr(-1)) { Interlocked.Increment(ref r.Unreadable); return; }
    long sum = 0, total = 0, files = 0, links = 0;
    Dictionary<string,long> rootFiles = null;
    List<KeyValuePair<string,string>> marks = null;
    try {
      do {
        string name = d.Name;
        if (name == "." || name == "..") continue;
        if ((d.Attributes & 0x10) != 0) {
          if ((d.Attributes & 0x400) != 0) { links++; continue; }
          string full = path + "\\" + name;
          string nr = rule, np = rulePath, found;
          if (nr == null) {
            bool hit = ex.TryGetValue(full, out found);
            if (!hit && nm.TryGetValue(name, out found) && NameRuleAllowed(path, name, full)) hit = true;
            if (hit) {
              nr = found; np = full;
              if (marks == null) marks = new List<KeyValuePair<string,string>>();
              marks.Add(new KeyValuePair<string,string>(np, nr));
            }
          }
          Interlocked.Increment(ref pending);
          stack.Push(new string[] { full, nr, np });
        } else {
          if ((d.Attributes & 0x400000) != 0 || (d.Attributes & 0x1000) != 0) continue;
          long len = ((long)d.SizeHigh << 32) | d.SizeLow;
          files++;
          total += len;
          if (isRoot) {
            if (rootFiles == null) rootFiles = new Dictionary<string,long>(StringComparer.OrdinalIgnoreCase);
            rootFiles[name] = len;
          } else { sum += len; }
        }
      } while (FindNextFileW(h, out d));
    } finally { FindClose(h); }
    Interlocked.Add(ref FilesSoFar, files);
    Interlocked.Add(ref BytesSoFar, total);
    lock (r) {
      r.Files += files; r.Total += total; r.Links += links;
      if (rootFiles != null) foreach (var f in rootFiles) r.RootFiles[f.Key] = f.Value;
      if (marks != null) foreach (var m in marks) r.PathRule[m.Key] = m.Value;
      long v;
      if (rule != null) {
        r.RuleSizes.TryGetValue(rule, out v); r.RuleSizes[rule] = v + sum;
        r.PathSizes.TryGetValue(rulePath, out v); r.PathSizes[rulePath] = v + sum;
      } else if (!isRoot) {
        var parts = path.Split('\\');
        string key = parts[0];
        int last = Math.Min(MaxDepth, parts.Length - 1);
        for (int i = 1; i <= last; i++) {
          key += "\\" + parts[i];
          r.Tree.TryGetValue(key, out v); r.Tree[key] = v + sum;
        }
      }
    }
  }

  // Adds flagged folders back into the folder tree and returns folders worth showing.
  public static List<string> KeepFolders(SMResult r, long threshold) {
    foreach (var kv in r.PathSizes) {
      var parts = kv.Key.Split('\\');
      string key = parts[0];
      int last = Math.Min(MaxDepth, parts.Length - 2);
      long v;
      for (int i = 1; i <= last; i++) {
        key += "\\" + parts[i];
        r.Tree.TryGetValue(key, out v); r.Tree[key] = v + kv.Value;
      }
      r.Tree[kv.Key] = kv.Value;
    }
    var keep = new List<string>();
    foreach (var kv in r.Tree) if (kv.Value >= threshold) keep.Add(kv.Key);
    keep.Sort((a, b) => a.Length.CompareTo(b.Length));
    return keep;
  }
}

// Deletes what the dashboard asks for, one job at a time, on a background thread.
// It never follows a junction or symbolic link: it removes the link itself, not what it points to.
public static class SMDelete {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct FindData {
    public uint Attributes;
    public uint C1, C2, A1, A2, W1, W2;
    public uint SizeHigh, SizeLow, Res0, Res1;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string Name;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 14)] public string AltName;
  }
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct ShOp {
    public IntPtr hwnd; public uint wFunc; public string pFrom; public string pTo;
    public ushort fFlags; [MarshalAs(UnmanagedType.Bool)] public bool fAnyOperationsAborted; public IntPtr hNameMappings; public string lpszProgressTitle;
  }
  [StructLayout(LayoutKind.Sequential)]
  struct BinInfo { public int cbSize; public long i64Size; public long i64NumItems; }
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  static extern IntPtr FindFirstFileExW(string name, int level, out FindData data, int op, IntPtr filter, int flags);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  static extern bool FindNextFileW(IntPtr h, out FindData data);
  [DllImport("kernel32.dll")] static extern bool FindClose(IntPtr h);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool DeleteFileW(string p);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool RemoveDirectoryW(string p);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern uint GetFileAttributesW(string p);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool SetFileAttributesW(string p, uint a);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool GetVolumeNameForVolumeMountPointW(string mount, StringBuilder name, uint len);
  [DllImport("shell32.dll", CharSet = CharSet.Unicode)] static extern int SHFileOperationW(ref ShOp op);
  [DllImport("shell32.dll", CharSet = CharSet.Unicode)] static extern int SHEmptyRecycleBinW(IntPtr h, string root, uint flags);
  [DllImport("shell32.dll", CharSet = CharSet.Unicode)] static extern int SHQueryRecycleBinW(string root, ref BinInfo info);

  const uint Invalid = 0xFFFFFFFF, ReadOnly = 0x1, Hidden = 0x2, SystemAttr = 0x4, Dir = 0x10, Reparse = 0x400;
  public static volatile bool Running, CancelRequested;
  public static long Files, Bytes, Failed, Skipped;
  public static volatile string Current = "", Summary = "";
  static List<string> errors = new List<string>();

  public static uint Attributes(string path) { return GetFileAttributesW(@"\\?\" + path); }
  public static bool IsSystem(string path) { uint a = Attributes(path); return a != Invalid && (a & SystemAttr) != 0; }
  public static bool IsLink(string path) { uint a = Attributes(path); return a != Invalid && (a & Reparse) != 0; }
  public static bool Exists(string path) { return Attributes(path) != Invalid; }

  public static long BinSize(string drive) {
    var info = new BinInfo(); info.cbSize = Marshal.SizeOf(typeof(BinInfo));
    return SHQueryRecycleBinW(drive + "\\", ref info) == 0 ? info.i64Size : -1;
  }

  // How many more bytes this drive's Recycle Bin can take before Windows starts erasing
  // items for good. -1: unknown. -2: the bin deletes immediately. Read from the same
  // settings Windows uses (after github.com/bionimic/disk-cleanup-report-skill).
  public static long BinRoom(string drive) {
    try {
      if (new DriveInfo(drive).DriveType != DriveType.Fixed) return -2;
      var sb = new StringBuilder(64);
      if (!GetVolumeNameForVolumeMountPointW(drive + "\\", sb, (uint)sb.Capacity)) return -1;
      string name = sb.ToString();
      int a = name.IndexOf('{'), b = name.IndexOf('}');
      if (a < 0 || b < a) return -1;
      using (var key = Microsoft.Win32.Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\" + name.Substring(a, b - a + 1))) {
        if (key == null) return -1;
        object nuke = key.GetValue("NukeOnDelete");
        if (nuke is int && (int)nuke == 1) return -2;
        object max = key.GetValue("MaxCapacity");
        if (!(max is int) || (int)max <= 0) return -1;
        long used = Math.Max(0, BinSize(drive));
        return Math.Max(0, (long)(int)max * 1048576 - used);
      }
    } catch { return -1; }
  }

  public static long FreeBytes(string drive) {
    try { return new DriveInfo(drive).TotalFreeSpace; } catch { return 0; }
  }

  static void Note(string path, string message) {
    lock (errors) { if (errors.Count < 25) errors.Add(path + ": " + message); }
  }

  // items: { mode, path } where mode is clean, cleanold, delete, recycle or bin.
  public static string Begin(List<string[]> items, string drive, string log) {
    if (Running) return "Another delete is still running.";
    Running = true; CancelRequested = false; Summary = ""; Current = "";
    Interlocked.Exchange(ref Files, 0); Interlocked.Exchange(ref Bytes, 0);
    Interlocked.Exchange(ref Failed, 0); Interlocked.Exchange(ref Skipped, 0);
    lock (errors) errors.Clear();
    var t = new Thread(() => {
      string s;
      try { s = Run(items, drive, log); }
      catch (Exception e) { s = "{\"ok\":false,\"error\":\"" + SMServer.Esc(e.Message) + "\"}"; }
      Current = ""; Summary = s; Running = false;
    }, 64 * 1024 * 1024);
    // The shell's Recycle Bin call expects a single-threaded apartment.
    t.SetApartmentState(ApartmentState.STA);
    t.IsBackground = true;
    t.Start();
    return null;
  }

  // Runs a job on the calling thread; used by the self-test.
  public static string RunNow(List<string[]> items, string drive, string log) {
    Interlocked.Exchange(ref Files, 0); Interlocked.Exchange(ref Bytes, 0);
    Interlocked.Exchange(ref Failed, 0); Interlocked.Exchange(ref Skipped, 0);
    CancelRequested = false;
    lock (errors) errors.Clear();
    return Run(items, drive, log);
  }

  static string Run(List<string[]> items, string drive, string log) {
    long freeBefore = FreeBytes(drive);
    int recycled = 0, done = 0;
    var logLines = new StringBuilder();
    foreach (var it in items) {
      if (CancelRequested) break;
      string mode = it[0], path = it[1];
      Current = path;
      long b0 = Interlocked.Read(ref Bytes), f0 = Interlocked.Read(ref Failed);
      string problem = null;
      try {
        if (mode == "bin") problem = EmptyBin(drive);
        else if (mode == "recycle") { problem = Recycle(path); if (problem == null) recycled++; }
        else if (mode == "delete") DeleteTree(path, false, 0);
        else if (mode == "clean") DeleteTree(path, true, 0);
        else if (mode == "cleanold") DeleteTree(path, true, 24);
        else problem = "Unknown action.";
      } catch (Exception e) { problem = e.Message; }
      if (problem != null) { Interlocked.Increment(ref Failed); Note(path, problem); }
      else if (Interlocked.Read(ref Failed) > f0) Note(path, (Interlocked.Read(ref Failed) - f0) + " item(s) were in use or protected and were left in place.");
      done++;
      logLines.Append(DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss")).Append('\t').Append(mode).Append('\t').Append(path)
        .Append('\t').Append(Interlocked.Read(ref Bytes) - b0).Append(" bytes\t").Append(problem ?? "ok").Append("\r\n");
    }
    long freeAfter = FreeBytes(drive);
    if (log != null) { try { File.AppendAllText(log, logLines.ToString(), new UTF8Encoding(false)); } catch { } }
    var sb = new StringBuilder("{\"ok\":true");
    sb.Append(",\"done\":").Append(done).Append(",\"total\":").Append(items.Count)
      .Append(",\"files\":").Append(Interlocked.Read(ref Files)).Append(",\"bytes\":").Append(Interlocked.Read(ref Bytes))
      .Append(",\"failed\":").Append(Interlocked.Read(ref Failed)).Append(",\"skipped\":").Append(Interlocked.Read(ref Skipped))
      .Append(",\"recycled\":").Append(recycled).Append(",\"freeBefore\":").Append(freeBefore).Append(",\"freeAfter\":").Append(freeAfter)
      .Append(",\"cancelled\":").Append(CancelRequested ? "true" : "false").Append(",\"errors\":[");
    lock (errors) { for (int i = 0; i < errors.Count; i++) { if (i > 0) sb.Append(','); sb.Append('"').Append(SMServer.Esc(errors[i])).Append('"'); } }
    sb.Append("]}");
    return sb.ToString();
  }

  // Deletes a file or folder for good. keepRoot: empty the folder but keep it.
  // minAgeHours: leave files and folders changed more recently than this.
  public static void DeleteTree(string path, bool keepRoot, int minAgeHours) {
    string lp = @"\\?\" + path;
    uint a = GetFileAttributesW(lp);
    if (a == Invalid) throw new Exception("It no longer exists.");
    long cutoff = minAgeHours > 0 ? DateTime.UtcNow.AddHours(-minAgeHours).ToFileTimeUtc() : long.MaxValue;
    if ((a & Dir) == 0) { if (!keepRoot) DeleteOne(lp, a, new FileInfo(path).Length); return; }
    if ((a & Reparse) != 0) {
      // A junction or link: remove the link only, never what it points to.
      if (!keepRoot && !RemoveDirectoryW(lp)) throw new Exception("Couldn't remove the link (error " + Marshal.GetLastWin32Error() + ").");
      if (!keepRoot) Interlocked.Increment(ref Files);
      return;
    }
    Walk(lp, cutoff);
    if (!keepRoot && !CancelRequested) {
      if ((a & ReadOnly) != 0) SetFileAttributesW(lp, a & ~ReadOnly);
      if (!RemoveDirectoryW(lp) && Marshal.GetLastWin32Error() != 145) Interlocked.Increment(ref Failed);
    }
  }

  static void DeleteOne(string lp, uint attrs, long size) {
    if ((attrs & ReadOnly) != 0) SetFileAttributesW(lp, attrs & ~ReadOnly);
    if (DeleteFileW(lp)) {
      Interlocked.Increment(ref Files);
      if ((attrs & Reparse) == 0) Interlocked.Add(ref Bytes, size);
    } else Interlocked.Increment(ref Failed);
  }

  static void Walk(string dir, long cutoff) {
    FindData d;
    IntPtr h = FindFirstFileExW(dir + @"\*", 1, out d, 0, IntPtr.Zero, 2);
    if (h == new IntPtr(-1)) { Interlocked.Increment(ref Failed); return; }
    var subdirs = new List<KeyValuePair<string,long>>();
    try {
      do {
        if (CancelRequested) return;
        string name = d.Name;
        if (name == "." || name == "..") continue;
        string full = dir + "\\" + name;
        long written = ((long)d.W2 << 32) | d.W1;
        if ((d.Attributes & Dir) != 0) {
          if ((d.Attributes & Reparse) != 0) {
            if ((d.Attributes & ReadOnly) != 0) SetFileAttributesW(full, d.Attributes & ~ReadOnly);
            if (RemoveDirectoryW(full)) Interlocked.Increment(ref Files); else Interlocked.Increment(ref Failed);
          } else subdirs.Add(new KeyValuePair<string,long>(full, written));
        } else if (written > cutoff) {
          Interlocked.Increment(ref Skipped);
        } else {
          DeleteOne(full, d.Attributes, ((long)d.SizeHigh << 32) | d.SizeLow);
        }
      } while (FindNextFileW(h, out d));
    } finally { FindClose(h); }
    foreach (var s in subdirs) {
      if (CancelRequested) return;
      Walk(s.Key, cutoff);
      if (s.Value > cutoff) continue;
      uint a = GetFileAttributesW(s.Key);
      if (a != Invalid && (a & ReadOnly) != 0) SetFileAttributesW(s.Key, a & ~ReadOnly);
      if (!RemoveDirectoryW(s.Key) && Marshal.GetLastWin32Error() != 145) Interlocked.Increment(ref Failed);
    }
  }

  static string Recycle(string path) {
    if (path.Length > 259) return "The path is too long for the Recycle Bin, so Windows would delete it for good. Use Delete permanently instead.";
    if (!Exists(path)) return "It no longer exists.";
    var op = new ShOp();
    op.wFunc = 3;                     // FO_DELETE
    op.pFrom = path + "\0\0";
    // FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING
    op.fFlags = (ushort)(0x40 | 0x10 | 0x4 | 0x400 | 0x4000);
    int r = SHFileOperationW(ref op);
    if (op.fAnyOperationsAborted) return "Stopped before everything was moved.";
    if (r != 0) return "Windows couldn't move it to the Recycle Bin (code " + r + ").";
    if (Exists(path)) return "Part of it is still there, probably because a file is in use.";
    Interlocked.Increment(ref Files);
    return null;
  }

  static string EmptyBin(string drive) {
    long before = BinSize(drive);
    int r = SHEmptyRecycleBinW(IntPtr.Zero, drive + "\\", 0x1 | 0x2 | 0x4);
    // 0: emptied. 0x80070012 or 1: it was already empty.
    if (r != 0 && unchecked((uint)r) != 0x80070012u && r != 1) return "Windows couldn't empty the Recycle Bin (code " + r + ").";
    long after = BinSize(drive);
    if (before > 0) Interlocked.Add(ref Bytes, Math.Max(0, before - Math.Max(0, after)));
    return null;
  }
}

// A tiny web server on 127.0.0.1 so the dashboard can open folders in File Explorer and delete.
// Every request must carry the one-time key that is only written into the served page,
// and it only acts on paths that appear in the scan. Deleting also needs a POST with a
// custom header, which another website can't send without the server agreeing first.
public static class SMServer {
  static TcpListener listener;
  public static int Port;
  public static string Token;
  public static volatile string Html = "";
  public static volatile int Version = 1;
  public static volatile bool RescanRequested, Scanning;
  public static volatile string ScanError;
  public static long LastPing;
  public static string DrivePath = "", LogPath = null;
  static Dictionary<string,long> allowed = new Dictionary<string,long>(StringComparer.OrdinalIgnoreCase);
  static Dictionary<string,string> ruleActs = new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
  static string[] protExact = new string[0], protTrees = new string[0], protNames = new string[0];
  static readonly object gate = new object();

  // Paths from the scan, with their sizes in bytes.
  public static void SetAllowed(Dictionary<string,long> paths) {
    var s = new Dictionary<string,long>(paths, StringComparer.OrdinalIgnoreCase);
    lock (gate) { allowed = s; }
  }
  // What each flagged folder allows: clean, cleanold, remove, bin or none.
  public static void SetRules(Dictionary<string,string> acts) {
    var s = new Dictionary<string,string>(acts, StringComparer.OrdinalIgnoreCase);
    lock (gate) { ruleActs = s; }
  }
  // exact: never delete these or anything that contains them. trees: never delete inside these.
  // names: never delete a folder with this name, or anything inside one.
  public static void SetProtected(string[] exact, string[] trees, string[] names) {
    protExact = exact; protTrees = trees; protNames = names;
  }

  static bool Under(string p, string parent) {
    return p.Length > parent.Length + 1 && p.StartsWith(parent.TrimEnd('\\') + "\\", StringComparison.OrdinalIgnoreCase);
  }

  // The one place that decides what may be deleted, and how. Returns "" when it may not.
  public static string ActionFor(string p) {
    if (string.IsNullOrEmpty(p) || p.Length < 4 || p[1] != ':' || p[2] != '\\' || p.IndexOf("\\..", StringComparison.Ordinal) >= 0) return "";
    p = p.TrimEnd('\\');
    Dictionary<string,string> ra;
    lock (gate) { ra = ruleActs; }
    string act;
    if (ra.TryGetValue(p, out act)) return act == "none" ? "" : act;
    foreach (var n in protNames) {
      if (p.EndsWith("\\" + n, StringComparison.OrdinalIgnoreCase) || p.IndexOf("\\" + n + "\\", StringComparison.OrdinalIgnoreCase) >= 0) return "";
    }
    foreach (var e in protExact) if (string.Equals(e, p, StringComparison.OrdinalIgnoreCase) || Under(e, p)) return "";
    foreach (var t in protTrees) if (string.Equals(t, p, StringComparison.OrdinalIgnoreCase) || Under(p, t)) return "";
    foreach (var k in ra.Keys) if (Under(p, k)) return "";
    uint a = SMDelete.Attributes(p);
    if (a == 0xFFFFFFFF || (a & 0x4) != 0 || (a & 0x400) != 0) return "";
    return "remove";
  }

  public static void Start() {
    listener = new TcpListener(IPAddress.Loopback, 0);
    listener.Start();
    Port = ((IPEndPoint)listener.LocalEndpoint).Port;
    Interlocked.Exchange(ref LastPing, DateTime.UtcNow.Ticks);
    var t = new Thread(() => {
      while (true) {
        TcpClient c;
        try { c = listener.AcceptTcpClient(); } catch { return; }
        ThreadPool.QueueUserWorkItem(_ => Handle(c));
      }
    });
    t.IsBackground = true;
    t.Start();
  }

  public static double IdleSeconds() {
    return TimeSpan.FromTicks(DateTime.UtcNow.Ticks - Interlocked.Read(ref LastPing)).TotalSeconds;
  }

  public static string Esc(string s) {
    if (s == null) return "";
    var b = new StringBuilder();
    foreach (char ch in s) {
      if (ch == '"' || ch == '\\') { b.Append('\\').Append(ch); }
      else if (ch < 32) { b.Append(' '); }
      else b.Append(ch);
    }
    return b.ToString();
  }

  static void Send(NetworkStream s, int code, string type, string body) {
    byte[] data = Encoding.UTF8.GetBytes(body);
    string status = code == 200 ? "OK" : code == 403 ? "Forbidden" : code == 404 ? "Not Found" : code == 409 ? "Conflict" : "Bad Request";
    // The page can't be framed by another site, so its Delete buttons can't be clickjacked.
    string head = "HTTP/1.1 " + code + " " + status + "\r\nContent-Type: " + type +
      "\r\nContent-Length: " + data.Length + "\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff" +
      "\r\nX-Frame-Options: DENY\r\nContent-Security-Policy: frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n";
    byte[] h = Encoding.ASCII.GetBytes(head);
    s.Write(h, 0, h.Length);
    s.Write(data, 0, data.Length);
  }

  static void Handle(TcpClient c) {
    try {
      using (c) {
        c.ReceiveTimeout = 5000;
        var s = c.GetStream();
        var reader = new StreamReader(s, Encoding.ASCII, false, 4096, true);
        string first = reader.ReadLine();
        if (first == null) return;
        string host = null, origin = null, marker = null, line;
        int length = 0;
        while (!string.IsNullOrEmpty(line = reader.ReadLine())) {
          int i = line.IndexOf(':');
          if (i <= 0) continue;
          string k = line.Substring(0, i).Trim().ToLowerInvariant(), v = line.Substring(i + 1).Trim();
          if (k == "host") host = v; else if (k == "origin") origin = v;
          else if (k == "x-drivelens") marker = v;
          else if (k == "content-length") int.TryParse(v, out length);
        }
        var parts = first.Split(' ');
        bool post = parts.Length >= 2 && parts[0] == "POST";
        if (parts.Length < 2 || (parts[0] != "GET" && !post)) { Send(s, 400, "text/plain", "Bad request"); return; }
        string self1 = "127.0.0.1:" + Port, self2 = "localhost:" + Port;
        if (host != self1 && host != self2) { Send(s, 403, "text/plain", "Forbidden"); return; }
        if (origin != null && origin != "http://" + self1 && origin != "http://" + self2) { Send(s, 403, "text/plain", "Forbidden"); return; }

        string target = parts[1], route = target, query = "";
        int q = target.IndexOf('?');
        if (q >= 0) { route = target.Substring(0, q); query = target.Substring(q + 1); }
        var args = new Dictionary<string,string>();
        foreach (var pair in query.Split('&')) {
          if (pair.Length == 0) continue;
          // Browsers send spaces in query strings as "+", and a real "+" as "%2B".
          int e = pair.IndexOf('=');
          string k = Uri.UnescapeDataString((e < 0 ? pair : pair.Substring(0, e)).Replace('+', ' '));
          string v = e < 0 ? "" : Uri.UnescapeDataString(pair.Substring(e + 1).Replace('+', ' '));
          args[k] = v;
        }

        if (route == "/") { Send(s, 200, "text/html; charset=utf-8", Html); return; }
        if (route == "/favicon.ico") { Send(s, 404, "text/plain", ""); return; }
        string tok;
        if (!args.TryGetValue("t", out tok) || tok != Token) { Send(s, 403, "application/json", "{\"ok\":false,\"error\":\"This page is out of date. Run DriveLens again.\"}"); return; }

        if (route == "/api/ping") {
          Interlocked.Exchange(ref LastPing, DateTime.UtcNow.Ticks);
          Send(s, 200, "application/json", "{\"ok\":true,\"version\":" + Version + "}");
          return;
        }
        if (route == "/api/status") {
          Interlocked.Exchange(ref LastPing, DateTime.UtcNow.Ticks);
          Send(s, 200, "application/json", "{\"ok\":true,\"scanning\":" + (Scanning || RescanRequested ? "true" : "false") +
            ",\"files\":" + Interlocked.Read(ref SMScan.FilesSoFar) +
            ",\"bytes\":" + Interlocked.Read(ref SMScan.BytesSoFar) +
            ",\"version\":" + Version + ",\"error\":\"" + Esc(ScanError) + "\"}");
          return;
        }
        if (route == "/api/job") {
          Interlocked.Exchange(ref LastPing, DateTime.UtcNow.Ticks);
          string sum = SMDelete.Running ? "" : SMDelete.Summary;
          Send(s, 200, "application/json", "{\"ok\":true,\"running\":" + (SMDelete.Running ? "true" : "false") +
            ",\"files\":" + Interlocked.Read(ref SMDelete.Files) + ",\"bytes\":" + Interlocked.Read(ref SMDelete.Bytes) +
            ",\"failed\":" + Interlocked.Read(ref SMDelete.Failed) + ",\"current\":\"" + Esc(SMDelete.Current) + "\"" +
            ",\"summary\":" + (sum.Length > 0 ? sum : "null") + "}");
          return;
        }
        if (route == "/api/delete" || route == "/api/cancel") {
          // Changing anything needs a POST with our own header, from our own page.
          if (!post || marker != "1" || origin == null) { Send(s, 403, "application/json", "{\"ok\":false,\"error\":\"Refused.\"}"); return; }
          if (route == "/api/cancel") { SMDelete.CancelRequested = true; Send(s, 200, "application/json", "{\"ok\":true}"); return; }
          if (length <= 0 || length > 1048576) { Send(s, 400, "application/json", "{\"ok\":false,\"error\":\"Nothing to delete.\"}"); return; }
          var buf = new char[length];
          int got = 0, n;
          while (got < length && (n = reader.Read(buf, got, length - got)) > 0) got += n;
          string err = StartDelete(new string(buf, 0, got));
          if (err != null) { Send(s, 409, "application/json", "{\"ok\":false,\"error\":\"" + Esc(err) + "\"}"); return; }
          Send(s, 200, "application/json", "{\"ok\":true}");
          return;
        }
        if (route == "/api/rescan") {
          if (SMDelete.Running) { Send(s, 409, "application/json", "{\"ok\":false,\"error\":\"Wait for the delete to finish.\"}"); return; }
          if (!Scanning) { ScanError = null; RescanRequested = true; }
          Send(s, 200, "application/json", "{\"ok\":true}");
          return;
        }
        if (route == "/api/open") {
          string p, mode;
          args.TryGetValue("p", out p);
          args.TryGetValue("mode", out mode);
          bool ok;
          lock (gate) { ok = p != null && allowed.ContainsKey(p); }
          if (!ok) { Send(s, 403, "application/json", "{\"ok\":false,\"error\":\"That location isn't part of this scan.\"}"); return; }
          if (p.Length == 2) p += "\\";
          bool isDir = Directory.Exists(p), isFile = !isDir && File.Exists(p);
          if (!isDir && !isFile) { Send(s, 404, "application/json", "{\"ok\":false,\"error\":\"That location no longer exists. It may have been deleted since the scan.\"}"); return; }
          string argsText = (isFile || mode == "select") ? "/select,\"" + p.TrimEnd('\\') + "\"" : "\"" + p + "\"";
          if (p.Length == 3 && mode == "select") argsText = "\"" + p + "\"";
          Process.Start(new ProcessStartInfo("explorer.exe", argsText) { UseShellExecute = true });
          Send(s, 200, "application/json", "{\"ok\":true}");
          return;
        }
        Send(s, 404, "text/plain", "Not found");
      }
    } catch { }
  }

  // Body: i=<mode>|<path>&i=... (form-encoded). Each item is checked again here,
  // whatever the page said: it must be in the scan and its action must allow the mode.
  static string StartDelete(string body) {
    if (Scanning || RescanRequested) return "Wait for the scan to finish.";
    if (SMDelete.Running) return "Another delete is still running.";
    var items = new List<string[]>();
    long recycleBytes = 0;
    var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
    foreach (var pair in body.Split('&')) {
      if (!pair.StartsWith("i=")) continue;
      string v = Uri.UnescapeDataString(pair.Substring(2).Replace('+', ' '));
      int bar = v.IndexOf('|');
      if (bar <= 0) return "Bad request.";
      string mode = v.Substring(0, bar), p = v.Substring(bar + 1);
      if (!seen.Add(p)) continue;
      if (mode == "bin") {
        if (!string.Equals(p, DrivePath, StringComparison.OrdinalIgnoreCase)) return "Bad request.";
        items.Add(new[] { "bin", DrivePath });
        continue;
      }
      long size;
      bool inScan;
      lock (gate) { inScan = allowed.TryGetValue(p, out size); }
      if (!inScan) return p + " isn't part of this scan.";
      string act = ActionFor(p);
      if (act == "clean" || act == "cleanold") { if (mode != "clean") return p + " can only be cleared."; mode = act; }
      else if (act == "remove") { if (mode != "recycle" && mode != "delete") return "Bad request."; }
      else return p + " can't be deleted from DriveLens. " + (act == "bin" ? "Use Empty Recycle Bin." : "See the reason shown for it.");
      if (mode == "recycle") recycleBytes += size;
      items.Add(new[] { mode, p });
      if (items.Count > 500) return "Too many items at once.";
    }
    if (items.Count == 0) return "Nothing to delete.";
    if (recycleBytes > 0) {
      long room = SMDelete.BinRoom(DrivePath);
      if (room == -2) return "This drive's Recycle Bin deletes files immediately, so nothing can be recycled. Choose Delete permanently instead.";
      if (room >= 0 && recycleBytes > room)
        return string.Format("The Recycle Bin only has room for {0:0.0} GB, but this is {1:0.0} GB. Windows would erase older items for good to make room. Empty the Recycle Bin first, or choose Delete permanently.", room / 1073741824.0, recycleBytes / 1073741824.0);
    }
    return SMDelete.Begin(items, DrivePath, LogPath);
  }
}
'@

$u = $env:USERPROFILE
$la = $env:LOCALAPPDATA
$ra = $env:APPDATA
$win = $env:SystemRoot

$cachePaths = New-Object System.Collections.ArrayList
$sitePaths = New-Object System.Collections.ArrayList
foreach ($base in "$la\Google\Chrome\User Data", "$la\Microsoft\Edge\User Data", "$la\BraveSoftware\Brave-Browser\User Data") {
  if (Test-Path -LiteralPath $base) {
    Get-ChildItem -LiteralPath $base -Directory -Force -ErrorAction SilentlyContinue | Where-Object { $_.Name -eq 'Default' -or $_.Name -like 'Profile *' } | ForEach-Object {
      [void]$cachePaths.Add("$($_.FullName)\Cache"); [void]$cachePaths.Add("$($_.FullName)\Code Cache")
      [void]$sitePaths.Add("$($_.FullName)\Service Worker\CacheStorage")
    }
  }
}
if (Test-Path -LiteralPath "$la\Mozilla\Firefox\Profiles") {
  Get-ChildItem -LiteralPath "$la\Mozilla\Firefox\Profiles" -Directory -Force -ErrorAction SilentlyContinue | ForEach-Object { [void]$cachePaths.Add("$($_.FullName)\cache2") }
}

# The rules live in rules.json, which the desktop app shares. CONTRIBUTING.md explains each field.
# verdict: Safe (rebuilds itself), Review (check first) or Keep (never by hand).
# act: clean (empty it, keep the folder), cleanold (the same, but keep anything changed in the
# last day), remove (delete the folder), bin (empty the Recycle Bin) or none (only the steps in why).
# mode 'delete' makes permanent deletion the default instead of the Recycle Bin.
$tokens = [ordered]@{ '{drive}'=$Drive; '{user}'=$u; '{local}'=$la; '{roaming}'=$ra; '{windows}'=$win }
$ruleJson = [IO.File]::ReadAllText((Join-Path $here 'rules.json'), [Text.Encoding]::UTF8) | ConvertFrom-Json
$rules = foreach ($j in $ruleJson) {
  $paths = foreach ($p in @($j.paths)) {
    if (-not $p) { continue }
    if ($p -eq '{browserCaches}') { $cachePaths; continue }
    if ($p -eq '{browserSites}') { $sitePaths; continue }
    foreach ($k in $tokens.Keys) { $p = $p.Replace($k, $tokens[$k]) }
    $p
  }
  $markers = $null
  if ($j.markers) { $markers = @{}; foreach ($m in $j.markers.PSObject.Properties) { $markers[$m.Name] = [string[]]@($m.Value) } }
  $mode = 'recycle'
  if ($j.mode) { $mode = $j.mode }
  @{ id=$j.id; label=$j.label; verdict=$j.verdict; act=$j.act; mode=$mode; why=$j.why; paths=@($paths); names=@($j.names | Where-Object { $_ }); markers=$markers }
}

$exact = New-Object 'System.Collections.Generic.Dictionary[string,string]'
$names = New-Object 'System.Collections.Generic.Dictionary[string,string]'
$markers = New-Object 'System.Collections.Generic.Dictionary[string,string[]]'
$ruleById = @{}
foreach ($r in $rules) {
  $ruleById[$r.id] = $r
  foreach ($p in @($r.paths)) { if ($p -and $p.StartsWith("$Drive\", [StringComparison]::OrdinalIgnoreCase)) { $exact[$p] = $r.id } }
  foreach ($n in @($r.names)) { if ($n) { $names[$n] = $r.id } }
  if ($r.markers) { foreach ($k in $r.markers.Keys) { $markers[$k] = [string[]]$r.markers[$k] } }
}
# Dependency folders inside installed apps and tool folders aren't yours to clear.
$skipNames = [string[]]@('\AppData\','\Windows\','\Program Files\','\Program Files (x86)\','\ProgramData\','\.vscode\','\.cursor\','\.local\','\.cache\','\.npm\','\.nvm\','\.bun\','\.codex\','\.claude\','\.cargo\','\.rustup\','\go\pkg\','\$Recycle.Bin\')

# What DriveLens must never delete, whatever the page asks. ActionFor in SMServer applies it.
# Exact: never these, nor any folder that contains them. Trees: nothing inside them, except
# the flagged folders in $rules. Names: never a folder with this name, nor anything in one.
$known = foreach ($f in 'Desktop','MyDocuments','MyPictures','MyVideos','MyMusic','Favorites','Templates','StartMenu') { [Environment]::GetFolderPath($f) }
$protExact = @(
  $win, "$Drive\Program Files", "$Drive\Program Files (x86)", "$Drive\ProgramData", "$Drive\Users", $u, $env:PUBLIC,
  "$u\AppData", $la, $ra, "$u\AppData\LocalLow", "$u\Downloads", "$u\Documents", "$u\Desktop", "$u\Pictures", "$u\Videos", "$u\Music",
  "$u\Saved Games", "$u\Contacts", "$u\Links", "$u\Searches", "$u\.ssh", "$u\.gnupg", "$u\.aws", "$u\.azure", "$u\.kube", "$u\.docker",
  $env:OneDrive, $env:OneDriveConsumer, $env:OneDriveCommercial, $here,
  "$Drive\Recovery", "$Drive\Boot", "$Drive\EFI", "$Drive\System Volume Information", "$Drive\`$Recycle.Bin", "$Drive\`$SysReset",
  "$Drive\Config.Msi", "$Drive\Documents and Settings", "$Drive\bootmgr", "$Drive\BOOTNXT", "$Drive\pagefile.sys", "$Drive\hiberfil.sys",
  "$Drive\swapfile.sys", "$Drive\DumpStack.log.tmp"
) + $known
$protTrees = @(
  $win, "$Drive\Program Files", "$Drive\Program Files (x86)", "$Drive\ProgramData", "$u\AppData", "$Drive\System Volume Information",
  "$Drive\`$Recycle.Bin", "$Drive\Recovery", "$Drive\Boot", "$Drive\EFI", "$Drive\Windows.old", "$Drive\`$WinREAgent",
  "$Drive\`$Windows.~BT", "$Drive\`$Windows.~WS", "$u\.ssh", "$u\.gnupg", $here
)
if (Test-Path -LiteralPath "$Drive\Users") {
  # Other people's profiles on this PC.
  $protTrees += @(Get-ChildItem -LiteralPath "$Drive\Users" -Directory -Force -ErrorAction SilentlyContinue | Where-Object { $_.FullName -ine $u } | ForEach-Object FullName)
}
# Keep rules and rules without an action: never delete them nor what holds them.
foreach ($r in $rules) { if ($r.act -eq 'none') { $protExact += @($r.paths) } }
$protExact = [string[]]@($protExact | Where-Object { $_ } | ForEach-Object { $_.TrimEnd('\') })
$protTrees = [string[]]@($protTrees | Where-Object { $_ } | ForEach-Object { $_.TrimEnd('\') })
$protNames = [string[]]@('.git', '.svn', '.hg', 'WinSxS', 'User Data')
$BytesPerGiB = 1073741824.0
$MinNode = 0.03
$isSystem = $Drive -ieq $env:SystemDrive
$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$template = [IO.File]::ReadAllText((Join-Path $here 'template.html'), [Text.Encoding]::UTF8)

function Get-Health {
  $h = [ordered]@{ diskName=''; mediaType=''; diskHealth=''; volumeHealth=''; fileSystem=''; wearPct=$null; tempC=$null }
  $letter = $Drive.Substring(0, 1)
  try { $vol = Get-Volume -DriveLetter $letter -ErrorAction Stop; $h.volumeHealth = [string]$vol.HealthStatus; $h.fileSystem = [string]$vol.FileSystem } catch {}
  try {
    $part = Get-Partition -DriveLetter $letter -ErrorAction Stop
    $pd = Get-PhysicalDisk -ErrorAction Stop | Where-Object { "$($_.DeviceId)" -eq "$($part.DiskNumber)" } | Select-Object -First 1
    if ($pd) {
      $h.diskName = [string]$pd.FriendlyName
      $h.mediaType = [string]$pd.MediaType
      $h.diskHealth = [string]$pd.HealthStatus
      try {
        $rc = $pd | Get-StorageReliabilityCounter -ErrorAction Stop
        if ($null -ne $rc.Wear) { $h.wearPct = [int]$rc.Wear }
        if ($rc.Temperature) { $h.tempC = [int]$rc.Temperature }
      } catch {}
    }
  } catch {}
  return $h
}
$health = Get-Health

function Invoke-Build {
  $disk = Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='$Drive'"
  if (-not $disk -or -not $disk.Size) { throw "Drive $Drive wasn't found, or it isn't ready." }

  Write-Host ''
  Write-Host "  DriveLens - scanning $Drive" -ForegroundColor Cyan
  Write-Host '  Scanning only reads your drive. Nothing is deleted unless you confirm it in the dashboard.'
  Write-Host ''
  [SMScan]::DisableClickPause()
  $sw = [Diagnostics.Stopwatch]::StartNew()
  [SMScan]::Begin($Drive, $exact, $names, $skipNames, $markers)
  $live = -not [Console]::IsOutputRedirected
  while (-not [SMScan]::Done) {
    Start-Sleep -Milliseconds 250
    if ($live) {
      $line = "  {0:N0} files  |  {1:N1} GB read  |  {2:N0} seconds" -f [SMScan]::FilesSoFar, ([SMScan]::BytesSoFar / $BytesPerGiB), $sw.Elapsed.TotalSeconds
      Write-Host ("`r" + $line.PadRight(70)) -NoNewline
    }
  }
  $sw.Stop()
  if ($live) { Write-Host '' }
  if ([SMScan]::Failure) { throw "The scan stopped: $([SMScan]::Failure)" }
  $result = [SMScan]::Result
  $disk = Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='$Drive'"

  # Without admin rights the scan can't read other accounts' parts of the Recycle Bin;
  # Windows itself reports the true size.
  $binBytes = [SMDelete]::BinSize($Drive)
  if ($binBytes -gt 0) {
    $old = [long]0
    if ($result.RuleSizes.ContainsKey('recycle')) { $old = $result.RuleSizes['recycle'] }
    if ($binBytes -gt $old) {
      $result.RuleSizes['recycle'] = $binBytes
      $bin = "$Drive\`$Recycle.Bin"
      $result.PathRule[$bin] = 'recycle'
      $result.PathSizes[$bin] = $binBytes
    }
  }

  # What the dashboard may do with each flagged folder.
  $acts = New-Object 'System.Collections.Generic.Dictionary[string,string]'
  foreach ($kv in $result.PathRule.GetEnumerator()) { $acts[$kv.Key] = $ruleById[$kv.Value].act }
  [SMServer]::SetRules($acts)
  $oneDrives = @($env:OneDrive, $env:OneDriveConsumer, $env:OneDriveCommercial) | Where-Object { $_ }
  $inOneDrive = { param($p) foreach ($o in $oneDrives) { if ($p -like "$o\*") { return $true } }; return $false }

  $folderNotes = @{}
  if ($isSystem) {
    $folderNotes[$win] = "Windows system files. Don't delete anything here by hand, apart from the cleanup guide's steps."
    $folderNotes["$Drive\Program Files"] = 'Installed apps. Remove them through Settings > Apps.'
    $folderNotes["$Drive\Program Files (x86)"] = 'Installed apps. Remove them through Settings > Apps.'
    $folderNotes["$Drive\ProgramData"] = 'Shared app data. Leave it unless you know what a folder is.'
  }
  $allowed = New-Object 'System.Collections.Generic.Dictionary[string,long]'
  $allowed[$Drive] = $result.Total

  # d: what may be done (clean, cleanold, remove, bin or empty). g: a Git project. o: inside OneDrive.
  function New-Node([string]$name, [string]$path, [double]$gib) {
    [pscustomobject]@{ n=$name; p=$path; s=$gib; v=$null; w=$null; f=0; d=''; g=0; o=0; c=(New-Object System.Collections.ArrayList) }
  }
  function Set-Act($node) {
    $node.d = [SMServer]::ActionFor($node.p)
    if ($node.d -eq 'remove') {
      if (-not $node.f -and [SMDelete]::Exists("$($node.p)\.git")) { $node.g = 1 }
      if (& $inOneDrive $node.p) { $node.o = 1 }
    }
  }
  $rootNode = New-Node $Drive $Drive ([math]::Round($result.Total / $BytesPerGiB, 2))
  $nodes = @{}
  $nodes[$Drive.ToLower()] = $rootNode
  foreach ($path in [SMScan]::KeepFolders($result, [long]($MinNode * $BytesPerGiB))) {
    $node = New-Node (Split-Path $path -Leaf) $path ([math]::Round($result.Tree[$path] / $BytesPerGiB, 2))
    $allowed[$path] = $result.Tree[$path]
    if ($result.PathRule.ContainsKey($path)) {
      $r = $ruleById[$result.PathRule[$path]]
      $node.v = $r.verdict; $node.w = $r.why
      if (@($r.paths).Count -eq 1) { $node.n = $r.label }
    } elseif ($folderNotes.ContainsKey($path)) { $node.w = $folderNotes[$path] }
    Set-Act $node
    $nodes[$path.ToLower()] = $node
    $parent = $path
    do {
      $parent = $parent.Substring(0, $parent.LastIndexOf('\'))
      $pn = $nodes[$parent.ToLower()]
    } while (-not $pn -and $parent.Contains('\'))
    if (-not $pn) { $pn = $rootNode }
    [void]$pn.c.Add($node)
  }
  foreach ($f in $result.RootFiles.GetEnumerator()) {
    $size = [math]::Round($f.Value / $BytesPerGiB, 2)
    if ($size -lt $MinNode) { continue }
    $node = New-Node $f.Key "$Drive\$($f.Key)" $size
    $node.f = 1
    $allowed[$node.p] = $f.Value
    if ($f.Key -ieq 'hiberfil.sys') { $node.v = 'Review'; $node.w = 'Hibernation file. Run powercfg /h off as administrator to remove it, which also turns off Hibernate and Fast Startup.' }
    elseif ($f.Key -ieq 'pagefile.sys') { $node.v = 'Keep'; $node.w = 'Windows virtual memory. Leave it alone.' }
    elseif ($f.Key -ieq 'swapfile.sys') { $node.v = 'Keep'; $node.w = 'Windows memory file. Leave it alone.' }
    Set-Act $node
    [void]$rootNode.c.Add($node)
  }
  foreach ($node in @($nodes.Values)) {
    if ($node.c.Count -gt 0) {
      $rest = [math]::Round($node.s - ($node.c | Measure-Object s -Sum).Sum, 2)
      if ($rest -ge $MinNode) { [void]$node.c.Add((New-Node 'Other files' $node.p $rest)) }
    }
  }

  $items = New-Object System.Collections.ArrayList
  $sizes = @{}
  foreach ($r in $rules) {
    $bytes = [long]0
    if ($result.RuleSizes.ContainsKey($r.id)) { $bytes = $result.RuleSizes[$r.id] }
    $size = [math]::Round($bytes / $BytesPerGiB, 2)
    $sizes[$r.id] = $size
    if ($size -lt 0.01 -or $r.verdict -eq 'Keep') { continue }
    $all = @($result.PathRule.GetEnumerator() | Where-Object { $_.Value -eq $r.id -and $result.PathSizes.ContainsKey($_.Key) -and $result.PathSizes[$_.Key] -gt 0 } |
      Sort-Object { $result.PathSizes[$_.Key] } -Descending)
    $locs = @($all | Select-Object -First 40 | ForEach-Object {
      $allowed[$_.Key] = $result.PathSizes[$_.Key]
      $loc = [pscustomobject]@{ p=$_.Key; gb=[math]::Round($result.PathSizes[$_.Key] / $BytesPerGiB, 2); f=0; d=[SMServer]::ActionFor($_.Key); g=0 }
      $loc
    })
    [void]$items.Add([pscustomobject]@{ id=$r.id; label=$r.label; gb=$size; verdict=$r.verdict; why=$r.why; act=$r.act; mode=$r.mode; count=$all.Count; paths=@($locs) })
  }
  $hib = $result.RootFiles.Keys | Where-Object { $_ -ieq 'hiberfil.sys' } | Select-Object -First 1
  if ($hib) {
    $hgb = [math]::Round($result.RootFiles[$hib] / $BytesPerGiB, 2)
    [void]$items.Add([pscustomobject]@{ id='hiberfil'; label='Hibernation file'; gb=$hgb; verdict='Review'; why='Run powercfg /h off as administrator to remove it. This also turns off Hibernate and Fast Startup.'; act='none'; mode='recycle'; count=1; paths=@([pscustomobject]@{ p="$Drive\$hib"; gb=$hgb; f=1; d=''; g=0 }) })
  }

  # Restore points can use many gigabytes that no folder scan can see. Windows only reports it to administrators.
  $shadowGb = $null
  if ($isAdmin) {
    try {
      $vol = Get-CimInstance Win32_Volume -Filter "DriveLetter='$Drive'" -ErrorAction Stop
      $ss = Get-CimInstance Win32_ShadowStorage -ErrorAction Stop | Where-Object { $_.Volume.DeviceID -eq $vol.DeviceID }
      if ($ss) { $shadowGb = [math]::Round((($ss | Measure-Object UsedSpace -Sum).Sum) / $BytesPerGiB, 2); $sizes['shadow'] = $shadowGb }
    } catch {}
  }

  $removeCommand = {
    param([string[]]$ids, [int]$limit)
    $found = @($result.PathRule.GetEnumerator() | Where-Object { $ids -contains $_.Value -and $result.PathSizes.ContainsKey($_.Key) } | Sort-Object { $result.PathSizes[$_.Key] } -Descending | Select-Object -First $limit | ForEach-Object { $_.Key })
    if (-not $found.Count) { return '' }
    $quoted = ($found | ForEach-Object { "'" + ($_ -replace "'", "''") + "'" }) -join ",`r`n  "
    return "Remove-Item -LiteralPath $quoted -Recurse -Force"
  }

  $binRoom = [SMDelete]::BinRoom($Drive)
  $data = [ordered]@{
    drive = $Drive
    isSystem = $isSystem
    isAdmin = $isAdmin
    health = $health
    scannedAt = (Get-Date).ToString('d MMM yyyy, h:mm tt')
    seconds = [int]$sw.Elapsed.TotalSeconds
    totalGb = [math]::Round($disk.Size / $BytesPerGiB, 1)
    freeGb = [math]::Round($disk.FreeSpace / $BytesPerGiB, 1)
    usedGb = [math]::Round(($disk.Size - $disk.FreeSpace) / $BytesPerGiB, 1)
    countedGb = [math]::Round($result.Total / $BytesPerGiB, 1)
    files = $result.Files
    unreadable = $result.Unreadable
    sizes = $sizes
    shadowGb = $shadowGb
    binRoomGb = $(if ($binRoom -ge 0) { [math]::Round($binRoom / $BytesPerGiB, 2) } else { $binRoom })
    logFile = $logFile
    items = @($items)
    tree = $rootNode
    buildCommand = (& $removeCommand @('build','target') 40)
    appCommand = (& $removeCommand @('vsix','appcache') 10)
  }
  $json = $data | ConvertTo-Json -Depth 40 -Compress
  $static = $template.Replace('/*__DATA__*/null', $json).Replace('/*__SERVER__*/null', 'null')
  $out = Join-Path $here 'DriveLens-Report.html'
  try { [IO.File]::WriteAllText($out, $static, (New-Object Text.UTF8Encoding($false))) }
  catch { $out = Join-Path $env:TEMP 'DriveLens-Report.html'; [IO.File]::WriteAllText($out, $static, (New-Object Text.UTF8Encoding($false))) }
  Write-Host ("  Done in {0} seconds. {1} GB free of {2} GB." -f $data.seconds, $data.freeGb, $data.totalGb) -ForegroundColor Green
  return [pscustomobject]@{ Json = $json; File = $out; Allowed = $allowed }
}

function Set-Served($build) {
  $server = '{"token":"' + [SMServer]::Token + '","version":' + [SMServer]::Version + '}'
  [SMServer]::SetAllowed($build.Allowed)
  [SMServer]::Html = $template.Replace('/*__DATA__*/null', $build.Json).Replace('/*__SERVER__*/null', $server)
}

# Checks the delete engine and the protection rules on throwaway folders. Exit code 0 means all passed.
function Invoke-SelfTest {
  $failures = 0
  function Assert-True([bool]$ok, [string]$what) {
    if ($ok) { Write-Host "  ok    $what" -ForegroundColor Green }
    else { Write-Host "  FAIL  $what" -ForegroundColor Red; $script:testFailures++ }
  }
  $script:testFailures = 0
  # Throwaway folders go at the drive root: nothing inside the DriveLens folder may be deleted.
  $base = Join-Path ([IO.Path]::GetPathRoot($here)) (".drivelens-selftest-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
  $outside = Join-Path ([IO.Path]::GetTempPath()) ("drivelens-sentinel-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
  try {
    Write-Host ''
    Write-Host '  DriveLens self-test' -ForegroundColor Cyan
    # 1. Permanent delete removes everything, including read-only files and deep folders,
    #    but only unlinks a junction and never touches what it points to.
    $tree = Join-Path $base 'tree'
    New-Item -ItemType Directory -Force "$tree\a", "$tree\deep\x\y\z", $outside | Out-Null
    Set-Content "$tree\a\one.txt" ('x' * 100)
    Set-Content "$tree\a\readonly.txt" 'r'
    (Get-Item "$tree\a\readonly.txt").IsReadOnly = $true
    Set-Content "$tree\deep\x\y\z\deep.txt" 'd'
    Set-Content "$outside\keep.txt" 'must survive'
    cmd /c mklink /J "$tree\link" "$outside" | Out-Null
    Assert-True (Test-Path "$tree\link\keep.txt") 'the test junction points at the sentinel folder'
    [SMDelete]::DeleteTree($tree, $false, 0)
    Assert-True (-not (Test-Path -LiteralPath $tree)) 'delete removes the folder and everything in it'
    Assert-True (Test-Path "$outside\keep.txt") 'delete never follows a junction'

    # 2. Clearing keeps the folder, and cleanold keeps files changed in the last day.
    $cache = Join-Path $base 'cache'
    New-Item -ItemType Directory -Force "$cache\old", "$cache\new" | Out-Null
    Set-Content "$cache\old\stale.bin" 'old'
    (Get-Item "$cache\old\stale.bin").LastWriteTime = (Get-Date).AddDays(-3)
    (Get-Item "$cache\old").LastWriteTime = (Get-Date).AddDays(-3)
    Set-Content "$cache\new\fresh.bin" 'new'
    [SMDelete]::DeleteTree($cache, $true, 24)
    Assert-True (Test-Path -LiteralPath $cache) 'clearing keeps the folder itself'
    Assert-True (-not (Test-Path "$cache\old\stale.bin")) 'clearing old files removes files older than a day'
    Assert-True (Test-Path "$cache\new\fresh.bin") 'clearing old files keeps files changed today'
    [SMDelete]::DeleteTree($cache, $true, 0)
    Assert-True ((Test-Path -LiteralPath $cache) -and -not (Get-ChildItem -LiteralPath $cache -Force)) 'clearing empties the folder'

    # 3. A whole job reports what it did and writes the log.
    $job = Join-Path $base 'job'
    New-Item -ItemType Directory -Force $job | Out-Null
    Set-Content "$job\f.txt" ('y' * 1000)
    $log = Join-Path $base 'test.log'
    $items = New-Object 'System.Collections.Generic.List[string[]]'
    $items.Add([string[]]@('delete', $job))
    $sum = [SMDelete]::RunNow($items, $Drive, $log) | ConvertFrom-Json
    Assert-True ($sum.ok -and $sum.files -ge 1 -and $sum.bytes -ge 1000 -and $sum.failed -eq 0) 'a job counts the files and bytes it deleted'
    Assert-True ((Test-Path $log) -and ((Get-Content $log -Raw) -match 'delete')) 'a job writes the deletion log'

    # 4. The protection rules refuse system, personal and container folders.
    $denied = @("$Drive\", $Drive, $win, "$win\System32", "$Drive\Program Files", "$Drive\ProgramData\Microsoft", $u, $la, $ra,
      "$la\Google", "$u\Documents", "$u\Desktop", "$u\Downloads", (Split-Path $u), $here, (Split-Path $here), "$Drive\pagefile.sys",
      "$Drive\System Volume Information", "$base\..\Windows")
    foreach ($p in $denied) { if ($p) { Assert-True ([SMServer]::ActionFor($p) -eq '') "refuses $p" } }
    New-Item -ItemType Directory -Force "$here\.selftest-inside" | Out-Null
    Assert-True ([SMServer]::ActionFor("$here\.selftest-inside") -eq '') 'refuses anything inside the DriveLens folder'
    Remove-Item -LiteralPath "$here\.selftest-inside" -Force
    New-Item -ItemType Directory -Force "$base\project\.git\objects", "$base\project\src" | Out-Null
    Assert-True ([SMServer]::ActionFor("$base\project\.git") -eq '') 'refuses a .git folder'
    Assert-True ([SMServer]::ActionFor("$base\project\.git\objects") -eq '') 'refuses anything inside a .git folder'
    Assert-True ([SMServer]::ActionFor("$base\project\src") -eq 'remove') 'allows an ordinary folder'
    Assert-True ([SMServer]::ActionFor("$base\missing") -eq '') 'refuses a path that does not exist'
    cmd /c mklink /J "$base\project\linked" "$outside" | Out-Null
    Assert-True ([SMServer]::ActionFor("$base\project\linked") -eq '') 'refuses a junction'
    $acts = New-Object 'System.Collections.Generic.Dictionary[string,string]'
    $acts["$base\project\src"] = 'clean'
    $acts["$base\project"] = 'none'
    [SMServer]::SetRules($acts)
    Assert-True ([SMServer]::ActionFor("$base\project\src") -eq 'clean') 'a flagged folder gets its rule action'
    Assert-True ([SMServer]::ActionFor("$base\project") -eq '') 'a rule without an action is refused'
    [SMServer]::SetRules((New-Object 'System.Collections.Generic.Dictionary[string,string]'))
    $room = [SMDelete]::BinRoom($Drive)
    Assert-True ($room -ge -2) "reads the Recycle Bin room ($room bytes; -1 unknown, -2 deletes immediately)"
  } catch {
    Write-Host "  FAIL  $($_.Exception.Message)" -ForegroundColor Red
    $script:testFailures++
  } finally {
    if (Test-Path -LiteralPath $base) { [SMDelete]::DeleteTree($base, $false, 0) }
    if (Test-Path -LiteralPath $outside) { [SMDelete]::DeleteTree($outside, $false, 0) }
  }
  Write-Host ''
  if ($script:testFailures) { Write-Host "  $($script:testFailures) check(s) failed." -ForegroundColor Red; return 1 }
  Write-Host '  All checks passed.' -ForegroundColor Green
  return 0
}

# Every deletion is written here: when, how, what and how much.
$logFile = Join-Path $here 'DriveLens-Deletions.log'
try { [IO.File]::AppendAllText($logFile, '') } catch { $logFile = Join-Path $env:TEMP 'DriveLens-Deletions.log' }
[SMServer]::SetProtected($protExact, $protTrees, $protNames)
[SMServer]::DrivePath = $Drive
[SMServer]::LogPath = $logFile

if ($SelfTest) { exit (Invoke-SelfTest) }

$build = Invoke-Build

if ($NoServer) {
  if (-not $NoOpen) { Start-Process $build.File }
  return
}

[SMServer]::Token = [Guid]::NewGuid().ToString('N')
Set-Served $build
[SMServer]::Start()
$url = "http://127.0.0.1:$([SMServer]::Port)/"
Write-Host ''
Write-Host "  Dashboard: $url" -ForegroundColor Cyan
Write-Host '  Keep this window open while you use the dashboard.'
Write-Host '  It closes by itself about a minute after you close the page.'
if (-not $NoOpen) { Start-Process $url }

$wasDeleting = $false
while ($true) {
  Start-Sleep -Milliseconds 300
  if ([SMDelete]::Running) {
    if (-not $wasDeleting) { Write-Host '  Deleting what you confirmed in the dashboard...' -ForegroundColor Yellow }
    $wasDeleting = $true
    continue
  }
  if ($wasDeleting) {
    $wasDeleting = $false
    Write-Host ("  Delete finished. {0} GB free now. Log: {1}" -f [math]::Round([SMDelete]::FreeBytes($Drive) / $BytesPerGiB, 1), $logFile) -ForegroundColor Green
  }
  if ([SMServer]::RescanRequested) {
    [SMServer]::Scanning = $true
    [SMServer]::RescanRequested = $false
    try {
      $build = Invoke-Build
      [SMServer]::Version = [SMServer]::Version + 1
      Set-Served $build
    } catch {
      [SMServer]::ScanError = $_.Exception.Message
      Write-Host "  Rescan failed: $($_.Exception.Message)" -ForegroundColor Red
    } finally {
      [SMServer]::Scanning = $false
    }
  }
  if (-not [SMServer]::Scanning -and [SMServer]::IdleSeconds() -gt 75) { break }
}
Write-Host '  The dashboard was closed. Goodbye.'
