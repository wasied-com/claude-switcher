# Real clicks on the tray icon of the app (Windows): the delay from the click to the popover on screen, whether a click
# is lost (no popover), whether a click elsewhere closes it; then the idle cost of the app with every process of its
# webview (after the last closing).
#
#   pwsh tools/measure/tray-click-win.ps1 -App <exe> [-Gaps 65,3,65,65,600] [-Keep 1] [-IdleSeconds 120]
#                                         [-Out tray-click.json] [-Strict]
#
# The app runs as a person has it (live mode, no password yet: the lock screen), the foreground belongs to another
# window (a stand-in for a game or a browser, clicked before each rest), and each opening follows a rest of the next of
# `-Gaps` seconds: the popover's webview is then awake (a few seconds), parked (Windows default, `-Keep 1`) or freed
# (60 s, `-Keep 0`, the way of 0.1.10). The mouse really clicks the icon (SendInput), so the shell gives the app the
# foreground right as it does for a person. The popover is seen by its window (title "Comptes Claude", visible); the
# app's own history (popover-traces.jsonl) is copied in the report.
# `-Strict`: exit 1 when a click is lost or a click elsewhere does not close the popover.
param(
  [Parameter(Mandatory)] [string]$App,
  [int[]]$Gaps = @(65, 3, 65, 65, 600),
  [string]$Keep = "1",
  [int]$IdleSeconds = 120,
  [int]$Settle = 70,
  [string]$Out = "tray-click.json",
  [switch]$Strict
)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class TrayBench {
  delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, int dx, int dy, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr c);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }

  // A visible top-level window of `pid` titled `title`, else IntPtr.Zero (pid 0: any process).
  public static IntPtr Visible(uint pid, string title) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      if ((pid == 0 || p == pid) && IsWindowVisible(h)) {
        var sb = new StringBuilder(256); GetWindowText(h, sb, 256);
        if (sb.ToString() == title) { found = h; return false; }
      }
      return true;
    }, IntPtr.Zero);
    return found;
  }

  public static void Click(int x, int y) {
    SetCursorPos(x, y);
    System.Threading.Thread.Sleep(30);
    mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero);
    System.Threading.Thread.Sleep(40);
    mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero);
  }
}
'@
# Physical pixels everywhere (UI Automation rectangles, cursor).
[void][TrayBench]::SetProcessDpiAwarenessContext([IntPtr]-4)

$Title = "Comptes Claude"
$exe = (Resolve-Path $App).Path
$dataDir = Join-Path $env:APPDATA "net.wasied.claudeswitcher"
New-Item -ItemType Directory -Force $dataDir | Out-Null
foreach ($flag in "welcome-shown", "autostart-set") { Set-Content -Path (Join-Path $dataDir $flag) -Value "1" }
$historyFile = Join-Path $dataDir "popover-traces.jsonl"
Remove-Item $historyFile -ErrorAction SilentlyContinue

function Say($text) { [Console]::Out.WriteLine("$(Get-Date -Format HH:mm:ss.fff) $text") }

# The window in front during the rests: a plain form in its own process.
$standinScript = @'
Add-Type -AssemblyName System.Windows.Forms
$f = New-Object System.Windows.Forms.Form
$f.Text = "Foreground stand-in"; $f.StartPosition = "Manual"; $f.Left = 80; $f.Top = 80; $f.Width = 520; $f.Height = 420
[System.Windows.Forms.Application]::Run($f)
'@
$standinFile = Join-Path ([IO.Path]::GetTempPath()) "tray-click-standin.ps1"
Set-Content -Path $standinFile -Value $standinScript -Encoding utf8
$standin = Start-Process pwsh -PassThru -ArgumentList "-NoProfile", "-File", "`"$standinFile`""
$deadline = (Get-Date).AddSeconds(30)
while ([TrayBench]::Visible(0, "Foreground stand-in") -eq [IntPtr]::Zero) {
  if ((Get-Date) -gt $deadline) { throw "the stand-in window did not show up" }
  Start-Sleep -Milliseconds 200
}
$sh = [TrayBench]::Visible(0, "Foreground stand-in")
$sr = New-Object TrayBench+RECT
[void][TrayBench]::GetWindowRect($sh, [ref]$sr)
$standinPoint = @([int](($sr.Left + $sr.Right) / 2), [int](($sr.Top + $sr.Bottom) / 2))
function Focus-Standin { [TrayBench]::Click($standinPoint[0], $standinPoint[1]) }

$env:CLAUDE_SWITCHER_NO_UPDATE = "1"
$env:CLAUDE_SWITCHER_POPOVER_KEEP = $Keep
# Not `$app`: PowerShell names are case-insensitive, that would be the [string] parameter `-App`.
$proc = Start-Process $exe -PassThru
Say "app pid $($proc.Id), keep=$Keep"
Start-Sleep -Seconds 4

$ae = [System.Windows.Automation.AutomationElement]
$buttons = New-Object System.Windows.Automation.PropertyCondition($ae::ControlTypeProperty, [System.Windows.Automation.ControlType]::Button)
function Find-Button([string]$pattern) {
  $all = $ae::RootElement.FindAll([System.Windows.Automation.TreeScope]::Descendants, $buttons)
  foreach ($e in $all) {
    try {
      $c = $e.Current
      if ($c.Name -like $pattern -and -not $c.IsOffscreen -and $c.BoundingRectangle.Width -gt 0) { return $e }
    } catch {}
  }
  return $null
}

# The icon on the taskbar: promoted out of the overflow area if needed (as `IsPromoted=1` does on the real PCs).
$icon = Find-Button "*$Title*"
if (-not $icon) {
  Get-ChildItem "HKCU:\Control Panel\NotifyIconSettings" -ErrorAction SilentlyContinue | ForEach-Object {
    $p = Get-ItemProperty $_.PSPath
    if ($p.ExecutablePath -and $p.ExecutablePath -like "*claude-switcher.exe") {
      Set-ItemProperty $_.PSPath -Name IsPromoted -Value 1 -Type DWord
      Say "promoted $($_.PSChildName)"
    }
  }
  $deadline = (Get-Date).AddSeconds(15)
  while (-not $icon -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500; $icon = Find-Button "*$Title*" }
}
$viaOverflow = $false
if (-not $icon) {
  # Still hidden: clicked from the overflow flyout each time, as a person with a hidden icon does.
  $chevron = Find-Button "*idden*"
  if (-not $chevron) { $chevron = Find-Button "*hevron*" }
  if (-not $chevron) { Stop-Process -Id $proc.Id -Force; Stop-Process -Id $standin.Id -Force; throw "tray icon not found" }
  $viaOverflow = $true
  Say "the icon is in the overflow area"
}

function Click-Icon {
  if ($viaOverflow) {
    $r = $chevron.Current.BoundingRectangle
    [TrayBench]::Click([int]($r.X + $r.Width / 2), [int]($r.Y + $r.Height / 2))
    Start-Sleep -Milliseconds 800
    $e = Find-Button "*$Title*"
    if (-not $e) { throw "icon not found in the overflow area" }
    $r = $e.Current.BoundingRectangle
  } else {
    $r = $icon.Current.BoundingRectangle
  }
  $sw = [Diagnostics.Stopwatch]::StartNew()
  [TrayBench]::Click([int]($r.X + $r.Width / 2), [int]($r.Y + $r.Height / 2))
  return $sw
}

function Wait-Popover([bool]$visible, [Diagnostics.Stopwatch]$sw, [int]$limitMs) {
  while ($sw.ElapsedMilliseconds -lt $limitMs) {
    $on = [TrayBench]::Visible([uint32]$proc.Id, $Title) -ne [IntPtr]::Zero
    if ($on -eq $visible) { return [math]::Round($sw.Elapsed.TotalMilliseconds, 1) }
    Start-Sleep -Milliseconds 5
  }
  return $null
}

$runs = @()
$i = 0
foreach ($gap in $Gaps) {
  $i++
  Focus-Standin
  Say "run $i : rest $gap s"
  Start-Sleep -Seconds $gap
  $sw = Click-Icon
  $shown = Wait-Popover $true $sw 10000
  $run = [ordered]@{ run = $i; gap = $gap; shownMs = $shown; lost = ($null -eq $shown); secondShownMs = $null; closedMs = $null }
  if ($null -eq $shown) {
    Say "run $i : LOST click (nothing after 10 s), clicking again"
    $sw = Click-Icon
    $run.secondShownMs = Wait-Popover $true $sw 10000
  }
  Start-Sleep -Milliseconds 1500
  if ([TrayBench]::Visible([uint32]$proc.Id, $Title) -ne [IntPtr]::Zero) {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    Focus-Standin
    $run.closedMs = Wait-Popover $false $sw 3000
  }
  Say ("run $i : shown {0} ms (second click {1} ms), closed by a click elsewhere {2} ms" -f $run.shownMs, $run.secondShownMs, $run.closedMs)
  $runs += [pscustomobject]$run
}

Write-Host "history:"
if (Test-Path $historyFile) { Get-Content $historyFile | Write-Host }

# Idle cost after the last closing: the app and every process under it (the WebView2 browser and its children).
function Tree([int]$root) {
  $all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name
  $ids = @($root); $grew = $true
  while ($grew) {
    $grew = $false
    foreach ($p in $all) { if ($ids -contains $p.ParentProcessId -and -not ($ids -contains $p.ProcessId)) { $ids += $p.ProcessId; $grew = $true } }
  }
  return $ids
}
function Sample([int[]]$ids) {
  $out = @{}
  foreach ($id in $ids) {
    $p = Get-Process -Id $id -ErrorAction SilentlyContinue
    if ($p) { $out[$id] = [pscustomobject]@{ name = $p.ProcessName; cpu = $p.TotalProcessorTime.TotalSeconds; ws = $p.WorkingSet64; priv = $p.PrivateMemorySize64 } }
  }
  return $out
}
Say "idle: settle $Settle s, then $IdleSeconds s"
Start-Sleep -Seconds $Settle
$ids = Tree $proc.Id
$a = Sample $ids
$t0 = Get-Date
Start-Sleep -Seconds $IdleSeconds
$b = Sample (Tree $proc.Id)
$wall = ((Get-Date) - $t0).TotalSeconds
$procs = @()
$cpu = 0.0; $ws = 0; $priv = 0
foreach ($id in $b.Keys) {
  $e = $b[$id]
  $used = if ($a.ContainsKey($id)) { $e.cpu - $a[$id].cpu } else { $e.cpu }
  $cpu += $used; $ws += $e.ws; $priv += $e.priv
  $procs += [pscustomobject]@{ pid = $id; name = $e.name; cpuSeconds = [math]::Round($used, 3); workingSetMB = [math]::Round($e.ws / 1e6, 1); privateMB = [math]::Round($e.priv / 1e6, 1) }
}
$idle = [ordered]@{
  seconds = [math]::Round($wall)
  cpuPercent = [math]::Round($cpu / $wall * 100, 4)
  workingSetMB = [math]::Round($ws / 1e6, 1)
  privateMB = [math]::Round($priv / 1e6, 1)
  processes = $procs
}

$history = @()
if (Test-Path $historyFile) { $history = Get-Content $historyFile | ForEach-Object { $_ | ConvertFrom-Json } }
Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
Stop-Process -Id $standin.Id -Force -ErrorAction SilentlyContinue

$lost = @($runs | Where-Object { $_.lost }).Count
$notClosed = @($runs | Where-Object { $null -eq $_.closedMs }).Count
$report = [ordered]@{
  keep = $Keep; viaOverflow = $viaOverflow; os = [Environment]::OSVersion.VersionString
  runs = $runs; lostClicks = $lost; notClosed = $notClosed; idle = $idle; history = $history
}
New-Item -ItemType Directory -Force (Split-Path -Parent ([IO.Path]::GetFullPath($Out))) | Out-Null
$report | ConvertTo-Json -Depth 8 | Set-Content -Path $Out -Encoding utf8
$runs | Format-Table -AutoSize | Out-String | Write-Host
Write-Host ("idle: cpu {0} %, working set {1} MB, private {2} MB, {3} processes" -f $idle.cpuPercent, $idle.workingSetMB, $idle.privateMB, $procs.Count)
$procs | Format-Table -AutoSize | Out-String | Write-Host
Write-Host ("{0} lost click(s), {1} popover(s) not closed by a click elsewhere" -f $lost, $notClosed)
if ($Strict -and ($lost -gt 0 -or $notClosed -gt 0)) { exit 1 }
exit 0
