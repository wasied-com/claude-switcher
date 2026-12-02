# login-win.ps1 - drives the sign-in screen of the Claude Desktop app (Windows) through UI Automation.
#
# Port of the recipe PROVEN by the claude-account-switch skill (switch-win.ps1 + switch-pc.sh): the Chromium
# accessibility tree is woken with WM_GETOBJECT, the first read after a launch only sees the frame (so the screen is
# reread until the element shows up), buttons are pressed through their UIA patterns (mouse as a last resort), text goes
# through ValuePattern (keyboard as a last resort). It NEVER clicks "Se deconnecter" and never touches a captcha.
#
# ASCII only: Windows PowerShell 5.1 reads a script without a BOM as ANSI (the app also writes it with a BOM). The
# accents of the French labels are matched with a dot.
#
# Contract (used by app/src-tauri/src/ui_driver/windows.rs):
#   -Phase email -Email <address>   from the launched app to the "check your mail" screen -> RESULT SENT
#   -Phase code                     the code is read from STDIN (never an argument), typed and validated -> RESULT TYPED
# Output: free diagnostic lines, never a secret; the LAST line is `RESULT SENT`, `RESULT TYPED` or `RESULT FAIL <why>`.
# Exit code 0 with a RESULT SENT/TYPED, 1 otherwise. Every line goes straight to the process stdout ([Console]::Out),
# NEVER through the pipeline: a Write-Output inside a function becomes part of its return value (2026-12-02: the
# "not seen" line of Wait-Screen made its $null result truthy, so a missing field crashed later on a null method
# instead of failing with "e-mail field not seen").
param(
    [Parameter(Mandatory)][ValidateSet('email', 'code')][string]$Phase,
    [string]$Email = '',
    # Which processes are the app (path pattern) and which window is its main one (title pattern). The defaults are the
    # MSIX and the per-user installs; the CI test points them at a stand-in window.
    [string]$ProcessName = 'claude',
    [string]$ProcessPattern = '\\WindowsApps\\Claude_|\\AnthropicClaude\\',
    [string]$WindowPattern = 'Claude',
    # Seconds the whole phase may take.
    [int]$Budget = 0
)
$ErrorActionPreference = 'Stop'
if ($Budget -le 0) { $Budget = if ($Phase -eq 'email') { 100 } else { 50 } }
$script:Deadline = (Get-Date).AddSeconds($Budget)

function Out-Line { param([string]$line) [Console]::Out.WriteLine($line); [Console]::Out.Flush() }
function Say { param([string]$m) Out-Line ((Get-Date -Format 'HH:mm:ss') + ' ' + $m) }
function Done { param([string]$text, [int]$code) Out-Line "RESULT $text"; exit $code }
function Fail { param([string]$why) Done "FAIL $why" 1 }
function Expired { return ((Get-Date) -gt $script:Deadline) }

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms
if (-not ('LoginNative' -as [type])) {
    Add-Type @'
using System; using System.Runtime.InteropServices;
public class LoginNative {
  public delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern IntPtr SendMessageTimeout(IntPtr h,int m,IntPtr w,IntPtr l,int f,int t,out IntPtr r);
  [DllImport("user32.dll")] public static extern bool EnumChildWindows(IntPtr h, EnumProc cb, IntPtr p);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, System.Text.StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
  [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint a, uint b, bool f);
  [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, int dx, int dy, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
  [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, System.Text.StringBuilder s, int n);
}
'@
}

function Get-AppProcs {
    @(Get-Process -Name $ProcessName -ErrorAction SilentlyContinue | Where-Object {
            $p = $null; try { $p = $_.Path } catch { }
            $p -and ($p -match $ProcessPattern)
        })
}

# Visible top-level windows of the app, with their titles.
function Get-AppWindows {
    $pids = @(Get-AppProcs | ForEach-Object { $_.Id })
    $found = New-Object System.Collections.ArrayList
    $cb = [LoginNative+EnumProc]{
        param($h, $p)
        $q = 0
        [void][LoginNative]::GetWindowThreadProcessId($h, [ref]$q)
        if (($pids -contains [int]$q) -and [LoginNative]::IsWindowVisible($h)) {
            $sb = New-Object System.Text.StringBuilder 256
            [void][LoginNative]::GetWindowText($h, $sb, 256)
            if ($sb.Length -gt 0) { [void]$found.Add([pscustomobject]@{ H = $h; T = $sb.ToString() }) }
        }
        return $true
    }
    [void][LoginNative]::EnumWindows($cb, [IntPtr]::Zero)
    return $found
}

# Chromium builds no accessibility tree for a window another window covers (2026-11-08, 2026-11-11): put the app on top
# WITHOUT activating it (flags NOSIZE|NOMOVE|NOACTIVATE|SHOWWINDOW). Removed when the sign-in is typed, or by the window
# disappearing with the app.
function Set-Topmost { param([bool]$on)
    foreach ($w in @(Get-AppWindows)) {
        $after = if ($on) { [IntPtr](-1) } else { [IntPtr](-2) }
        $flags = if ($on) { 0x0053 } else { 0x0013 }
        [void][LoginNative]::SetWindowPos($w.H, $after, 0, 0, 0, 0, $flags)
    }
}

# A MINIMIZED Chromium window has no web content in its accessibility tree, and the tree does not come back while it
# stays minimized: only the frame (14 to 16 nodes, no Chrome_RenderWidgetHostHWND child), whatever WM_GETOBJECT is
# sent. Measured 2026-12-02 on Claude 18.19841 (wasiedpc, fresh app, concierge stopped): minimized before the first
# read = 16 nodes for good; after ShowWindow(SW_SHOWNOACTIVATE) = 185 nodes within 10 s. That was the failure on a
# user's PC whose Claude window sat minimized on the sign-in page. Restored WITHOUT activation: no focus is taken.
function Restore-Minimized {
    foreach ($w in @(Get-AppWindows)) {
        if ([LoginNative]::IsIconic($w.H)) {
            $fg = [LoginNative]::GetForegroundWindow()
            [void][LoginNative]::ShowWindow($w.H, 4)
            $moved = if ([LoginNative]::GetForegroundWindow() -eq $fg) { 'foreground kept' } else { 'foreground moved' }
            Say ('window was minimized, restored without activation (' + $moved + '): ' + $w.T)
        }
    }
}

# A Chromium window that another window COVERS is "occluded": its page is hidden (its Chrome_RenderWidgetHostHWND child
# is gone), the sign-in page stays on its splash and the tree holds only the frame. Measured 2026-12-02: on a user's PC
# a maximized Discord on the same screen covered Claude (15 nodes, no such child, page on "si-desk-splash"); on
# pcportable, TOPMOST alone did not bring the page back in 10 s, while a minimize then restore, neither activating
# (SW_SHOWMINNOACTIVE then SW_SHOWNOACTIVATE), did within 3 s and left the foreground where it was. Only done when the
# page child is missing on two reads in a row (a window someone is typing in keeps its focus), at most once per 15 s
# and 4 times per run.
$script:Uncovered = 0
$script:HiddenReads = 0
$script:UncoveredAt = [datetime]::MinValue
function Get-ClassName { param($h)
    $sb = New-Object System.Text.StringBuilder 128
    [void][LoginNative]::GetClassName($h, $sb, 128)
    return $sb.ToString()
}
function Test-PageShown { param($h)
    $script:pageShown = $false
    $cb = [LoginNative+EnumProc]{
        param($c, $p)
        if ((Get-ClassName $c) -eq 'Chrome_RenderWidgetHostHWND' -and [LoginNative]::IsWindowVisible($c)) { $script:pageShown = $true }
        return $true
    }
    [void][LoginNative]::EnumChildWindows($h, $cb, [IntPtr]::Zero)
    return $script:pageShown
}
function Show-Occluded { param($win)
    if ((Get-ClassName $win.H) -notlike 'Chrome_WidgetWin_*') { return }
    if ([LoginNative]::IsIconic($win.H) -or (Test-PageShown $win.H)) { $script:HiddenReads = 0; return }
    # Two reads in a row without the page (about 3 s apart): a page still loading right after a launch is not covered.
    $script:HiddenReads++
    if ($script:HiddenReads -lt 2) { return }
    if ($script:Uncovered -ge 4 -or ((Get-Date) - $script:UncoveredAt).TotalSeconds -lt 15) { return }
    $script:Uncovered++
    $script:UncoveredAt = Get-Date
    $fg = [LoginNative]::GetForegroundWindow()
    [void][LoginNative]::SetWindowPos($win.H, [IntPtr](-1), 0, 0, 0, 0, 0x0053)
    [void][LoginNative]::ShowWindow($win.H, 7)
    Start-Sleep -Milliseconds 400
    [void][LoginNative]::ShowWindow($win.H, 4)
    $moved = if ([LoginNative]::GetForegroundWindow() -eq $fg) { 'foreground kept' } else { 'foreground moved' }
    Start-Sleep -Milliseconds 1500
    Say ('page hidden behind another window: minimized and restored without activation (' + $moved + '), page shown: ' + (Test-PageShown $win.H))
}

# The accessibility tree of the main window as flat records (read once, searched many times: COM calls are slow).
function Get-Screen {
    $win = Get-AppWindows | Where-Object { $_.T -match $WindowPattern } | Select-Object -First 1
    if (-not $win) { $win = Get-AppWindows | Select-Object -First 1 }
    if (-not $win) { return $null }
    if ([LoginNative]::IsIconic($win.H)) { Restore-Minimized; Start-Sleep -Milliseconds 1500 }
    Show-Occluded $win
    # Wake the Chromium tree: WM_GETOBJECT to the window AND to each child (concierge, 2026-09-06).
    $children = New-Object System.Collections.ArrayList
    $cb = [LoginNative+EnumProc]{ param($h, $p) [void]$children.Add($h); return $true }
    [void][LoginNative]::EnumChildWindows($win.H, $cb, [IntPtr]::Zero)
    $z = [IntPtr]::Zero
    foreach ($h in (@($win.H) + @($children))) {
        [void][LoginNative]::SendMessageTimeout($h, 0x003D, [IntPtr]::Zero, [IntPtr](-4), 0x2, 2000, [ref]$z)
    }
    Start-Sleep -Milliseconds 1500
    $root = [System.Windows.Automation.AutomationElement]::FromHandle($win.H)
    $all = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
    $nodes = New-Object System.Collections.ArrayList
    for ($i = 0; $i -lt $all.Count; $i++) {
        try {
            $e = $all.Item($i)
            $c = $e.Current
            [void]$nodes.Add([pscustomobject]@{
                    El      = $e
                    Type    = ($c.ControlType.ProgrammaticName -replace 'ControlType\.', '')
                    Name    = ($c.Name -replace "`r?`n", ' ')
                    Id      = [string]$c.AutomationId
                    Enabled = [bool]$c.IsEnabled
                })
        } catch { }
    }
    return [pscustomobject]@{ Window = $win; Nodes = $nodes }
}

# First node whose "name id" matches the pattern (and whose type is $type when given). An empty pattern is refused:
# it would target the first node of the tree (a bug paid for on 2026-10-22).
function Find-Node { param($screen, [string]$pattern, [string]$type = '')
    if ([string]::IsNullOrWhiteSpace($pattern)) { throw 'empty pattern refused' }
    if (-not $screen) { return $null }
    foreach ($n in $screen.Nodes) {
        if ($type -and $n.Type -ne $type) { continue }
        if ((($n.Name + ' ' + $n.Id) -match $pattern)) { return $n }
    }
    return $null
}

# Rereads the screen until $test returns something (the first read after a launch only sees the frame, 14 elements).
function Wait-Screen { param([scriptblock]$test, [int]$seconds, [string]$what)
    $end = (Get-Date).AddSeconds([Math]::Min($seconds, [Math]::Max(1, ($script:Deadline - (Get-Date)).TotalSeconds)))
    $last = $null
    do {
        $s = $null
        try { $s = Get-Screen } catch { Say ('screen read failed: ' + $_.Exception.Message) }
        $last = $s
        if ($s) {
            if (Find-Node $s 'captcha|je ne suis pas un robot|verify you are human' '') { Fail 'captcha' }
            $r = & $test $s
            if ($r) { return $r }
        }
        Start-Sleep -Milliseconds 1500
    } while ((Get-Date) -lt $end)
    $count = if ($last) { $last.Nodes.Count } else { 0 }
    Say "not seen: $what ($count nodes)"
    return $null
}

# Keys must only ever reach the app: share the input queue of the current foreground window for the switch, and prove the
# result before any key (2026-11-07: e-mail typed nowhere). Never an ALT tap, never F24.
function Set-Foreground { param($h)
    for ($i = 0; $i -lt 5; $i++) {
        $q = 0
        $fg = [LoginNative]::GetForegroundWindow()
        $t = [LoginNative]::GetWindowThreadProcessId($fg, [ref]$q)
        $me = [LoginNative]::GetCurrentThreadId()
        $attached = ($t -ne 0) -and [LoginNative]::AttachThreadInput($me, $t, $true)
        [void][LoginNative]::ShowWindow($h, 9)
        [void][LoginNative]::BringWindowToTop($h)
        [void][LoginNative]::SetForegroundWindow($h)
        if ($attached) { [void][LoginNative]::AttachThreadInput($me, $t, $false) }
        Start-Sleep -Milliseconds 500
        if ([LoginNative]::GetForegroundWindow() -eq $h) { return }
    }
    throw 'window not in the foreground: no key sent'
}

# Presses a button: Invoke, ExpandCollapse, Toggle, SelectionItem, then the real mouse at its centre.
function Press { param($screen, $node)
    if (-not $node.Enabled) { throw ('disabled: ' + $node.Name) }
    foreach ($pat in 'Invoke', 'ExpandCollapse', 'Toggle', 'SelectionItem') {
        $o = $null
        $pattern = switch ($pat) {
            'Invoke' { [System.Windows.Automation.InvokePattern]::Pattern }
            'ExpandCollapse' { [System.Windows.Automation.ExpandCollapsePattern]::Pattern }
            'Toggle' { [System.Windows.Automation.TogglePattern]::Pattern }
            'SelectionItem' { [System.Windows.Automation.SelectionItemPattern]::Pattern }
        }
        if ($node.El.TryGetCurrentPattern($pattern, [ref]$o)) {
            switch ($pat) {
                'Invoke' { $o.Invoke() }
                'ExpandCollapse' { $o.Expand() }
                'Toggle' { $o.Toggle() }
                'SelectionItem' { $o.Select() }
            }
            Say ("pressed (" + $pat + "): " + $node.Name)
            return
        }
    }
    [void][LoginNative]::SetForegroundWindow($screen.Window.H)
    Start-Sleep -Milliseconds 300
    $r = $node.El.Current.BoundingRectangle
    [void][LoginNative]::SetCursorPos([int]($r.X + $r.Width / 2), [int]($r.Y + $r.Height / 2))
    Start-Sleep -Milliseconds 150
    [LoginNative]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
    [LoginNative]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
    Say ('pressed (mouse): ' + $node.Name)
}

function Get-Value { param($node)
    try { return [string]($node.El.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value) } catch { return '' }
}

# Types a text into a field: ValuePattern first (no keyboard, no foreground needed: a game or a covering window makes
# SetForegroundWindow fail), keyboard in the field when the value does not stick. True when the field holds the text.
function Enter-Text { param($screen, $node, [string]$text)
    $vp = $null
    if ($node.El.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$vp)) {
        try { $vp.SetValue($text); Start-Sleep -Milliseconds 500 } catch { }
        if ((Get-Value $node) -eq $text) { return $true }
    }
    Set-Foreground $screen.Window.H
    $node.El.SetFocus()
    Start-Sleep -Milliseconds 300
    [System.Windows.Forms.SendKeys]::SendWait('^a')
    Start-Sleep -Milliseconds 100
    [System.Windows.Forms.SendKeys]::SendWait(($text -replace '([+^%~(){}\[\]])', '{$1}'))
    Start-Sleep -Milliseconds 500
    return ((Get-Value $node) -eq $text)
}

# Fields of the sign-in page. The e-mail field is `email`; the code field arrives a few seconds AFTER the "check your
# mail" sentence and may be titled with the word "code" (verification code) or have the id `code`.
$EmailField = '\bemail$'
$CodeField = '(?i)(\bcode$|saisissez le code|verification|v.rification)'
$SentText = '(?i)(lien envoy|cliquez sur le lien|sent you|check your email|v.rifiez votre)'

try {
    if (-not (Get-AppProcs).Count) { Fail 'app not running' }
    Restore-Minimized
    Set-Topmost $true

    if ($Phase -eq 'email') {
        if (-not $Email -or $Email -notmatch '^[^@\s]+@[^@\s]+$') { Fail 'bad address' }
        # Cookie banner and "Commencer" first (when present), then the e-mail field.
        $first = Wait-Screen {
            param($s)
            if ((Find-Node $s '^Commencer\b' 'Button') -or (Find-Node $s $EmailField 'Edit')) { return $s }
        } 70 'sign-in screen (Commencer or e-mail field)'
        if (-not $first) { Fail 'sign-in screen not seen' }
        $banner = Find-Node $first '^Accepter tous les cookies' 'Button'
        if ($banner) { Press $first $banner; Start-Sleep -Seconds 1 }
        $start = Find-Node $first '^Commencer\b' 'Button'
        if (-not $start -and $banner) {
            $again = Get-Screen
            $start = Find-Node $again '^Commencer\b' 'Button'
            if ($start) { $first = $again }
        }
        if ($start) { Press $first $start; Start-Sleep -Seconds 4 }

        $field = Wait-Screen {
            param($s)
            $f = Find-Node $s $EmailField 'Edit'
            if ($f) { return [pscustomobject]@{ Screen = $s; Node = $f } }
        } 40 'e-mail field'
        if (-not $field) { Fail 'e-mail field not seen' }
        if (-not (Enter-Text $field.Screen $field.Node $Email)) { Fail 'e-mail not typed' }
        Say 'e-mail typed (value read back)'
        $next = Find-Node $field.Screen '^Continuer avec l.e-mail' 'Button'
        if (-not $next) { Fail 'continue button not seen' }
        Press $field.Screen $next

        $sent = Wait-Screen {
            param($s)
            if ((Find-Node $s $CodeField 'Edit') -or (Find-Node $s $SentText '')) { return $s }
        } 40 'check your mail screen'
        if (-not $sent) { Fail 'mail screen not seen after sending' }
        Done 'SENT' 0
    }

    # Phase code: the code comes from STDIN and is never printed.
    $code = ([Console]::In.ReadToEnd()).Trim()
    if ($code -notmatch '^[0-9A-Za-z]{4,12}$') { Fail 'bad code format' }
    $field = Wait-Screen {
        param($s)
        $f = Find-Node $s $CodeField 'Edit'
        if ($f) { return [pscustomobject]@{ Screen = $s; Node = $f } }
    } 45 'code field'
    if (-not $field) { Fail 'code field not seen' }
    if (-not (Enter-Text $field.Screen $field.Node $code)) { Fail 'code not typed' }
    Say 'code typed (value read back)'
    $code = $null
    # Since 2026-11-07 the page submits by itself at the 6th digit: the button is gone, and that is NOT a failure.
    try {
        $after = Get-Screen
        $verify = Find-Node $after '^V.rifier l.adresse e-mail' 'Button'
        if ($verify) { Press $after $verify } else { Say 'no verify button (the page validates by itself)' }
    } catch { Say ('verify button not pressed: ' + $_.Exception.Message) }
    Set-Topmost $false
    Done 'TYPED' 0
} catch {
    # The text of an error never holds the code (it is only ever read into $code, which no message uses).
    Fail ('error: ' + ($_.Exception.Message -replace '[\r\n]+', ' '))
}
