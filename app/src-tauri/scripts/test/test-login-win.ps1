# test-login-win.ps1 - CI test of login-win.ps1 on a Windows runner: a real UI Automation run against a stand-in window
# (login-fixture.ps1) that replays the sign-in screens of Claude Desktop. It proves the script's sequence and its
# contract (RESULT lines, exit codes, code through STDIN) with real UIA patterns; the Chromium-specific parts (tree wake-up,
# covered window) are only proven on the real app.
# ASCII only. Usage (from anywhere): pwsh -File test-login-win.ps1
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $PSCommandPath
$login = Join-Path (Split-Path -Parent $here) 'login-win.ps1'
$fixture = Join-Path $here 'login-fixture.ps1'
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('login-test-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $tmp | Out-Null
$hostExe = (Get-Process -Id $PID).Path
$failures = New-Object System.Collections.ArrayList

function Check { param([bool]$ok, [string]$what)
    if ($ok) { Write-Output "ok   $what" } else { Write-Output "FAIL $what"; [void]$failures.Add($what) }
}

# 1. The script parses and is ASCII only (Windows PowerShell 5.1 reads a script without a BOM as ANSI).
$errors = $null; $tokens = $null
[void][System.Management.Automation.Language.Parser]::ParseFile($login, [ref]$tokens, [ref]$errors)
Check ($errors.Count -eq 0) 'login-win.ps1 parses'
$bytes = [System.IO.File]::ReadAllBytes($login)
Check (-not ($bytes | Where-Object { $_ -gt 127 })) 'login-win.ps1 is ASCII only'

function Start-Fixture { param([string]$mode)
    $out = Join-Path $tmp ("events-$mode.txt")
    New-Item -ItemType File -Path $out -Force | Out-Null
    $p = Start-Process -FilePath $hostExe -PassThru -ArgumentList @('-NoProfile', '-Sta', '-ExecutionPolicy', 'Bypass', '-File', $fixture, '-Mode', $mode, '-Out', $out)
    for ($i = 0; $i -lt 60; $i++) {
        if ((Get-Content -LiteralPath $out -ErrorAction SilentlyContinue) -contains 'ready') { break }
        Start-Sleep -Milliseconds 500
    }
    Start-Sleep -Seconds 1
    return [pscustomobject]@{ Proc = $p; Out = $out }
}

function Invoke-Login { param([string[]]$loginArgs, [string]$stdin = $null)
    $common = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $login, '-ProcessName', $script:procName, '-ProcessPattern', '.') + $loginArgs
    if ($null -ne $stdin) { $o = $stdin | & $hostExe @common 2>&1 } else { $o = & $hostExe @common 2>&1 }
    $code = $LASTEXITCODE
    $text = ($o | ForEach-Object { "$_" }) -join "`n"
    Write-Output '--- output of login-win.ps1 ---'
    Write-Output $text
    Write-Output "--- exit code $code ---"
    return [pscustomobject]@{ Code = $code; Text = $text; Last = (($o | ForEach-Object { "$_" } | Where-Object { $_ }) | Select-Object -Last 1) }
}

try {
    # 2. The whole path: cookies, Commencer, e-mail, Continuer, the sentence, the code field that comes 3 s later.
    $fx = Start-Fixture 'full'
    $script:procName = $fx.Proc.ProcessName
    $r = Invoke-Login @('-Phase', 'email', '-Email', 'someone@example.test', '-Budget', '100')
    Check ($r.Code -eq 0 -and $r.Last -eq 'RESULT SENT') 'phase email ends with RESULT SENT'
    $events = @(Get-Content -LiteralPath $fx.Out)
    Check ($events -contains 'cookies') 'the cookie banner was accepted'
    Check ($events -contains 'start') 'Commencer was pressed'
    Check ($events -contains 'email=someone@example.test') 'the address reached the field and Continuer was pressed'
    $r = Invoke-Login @('-Phase', 'code', '-Budget', '50') '123456'
    Check ($r.Code -eq 0 -and $r.Last -eq 'RESULT TYPED') 'phase code ends with RESULT TYPED'
    Check ($r.Text -notmatch '123456') 'the code is never printed'
    $events = @(Get-Content -LiteralPath $fx.Out)
    Check ($events -contains 'code=123456') 'the code reached the field'
    Check ($events -contains 'verify') 'the verify button was pressed'
    Stop-Process -Id $fx.Proc.Id -Force -ErrorAction SilentlyContinue

    # 3. A window without the sign-in screen fails cleanly, in bounded time.
    $fx = Start-Fixture 'broken'
    $script:procName = $fx.Proc.ProcessName
    $started = Get-Date
    $r = Invoke-Login @('-Phase', 'email', '-Email', 'someone@example.test', '-Budget', '14')
    Check ($r.Code -eq 1 -and $r.Last -like 'RESULT FAIL*') 'a missing sign-in screen is RESULT FAIL, exit 1'
    # The exact verdict, not a crash further on (2026-12-02: a diagnostic line leaked into the return value of
    # Wait-Screen, so the script went on and died on a null method).
    Check ($r.Last -eq 'RESULT FAIL sign-in screen not seen') 'the failure names the missing screen'
    Check ($r.Text -match 'not seen: sign-in screen') 'the not seen diagnostic is printed'
    Check ($r.Text -notmatch '(?i)null|expression') 'no null method error'
    Check (((Get-Date) - $started).TotalSeconds -lt 60) 'the failure comes within the budget'
    Stop-Process -Id $fx.Proc.Id -Force -ErrorAction SilentlyContinue

    # 4. A MINIMIZED window (no control in its tree, like Chromium) is restored without activation and the path goes on.
    $fx = Start-Fixture 'minimized'
    $script:procName = $fx.Proc.ProcessName
    $r = Invoke-Login @('-Phase', 'email', '-Email', 'someone@example.test', '-Budget', '100')
    Check ($r.Code -eq 0 -and $r.Last -eq 'RESULT SENT') 'a minimized window: phase email ends with RESULT SENT'
    $events = @(Get-Content -LiteralPath $fx.Out)
    Write-Output ('fixture events: ' + ($events -join ' | '))
    Check ($events -contains 'restored') 'the minimized window was restored'
    # The restore itself takes no focus: the next event is the click on the banner, and the foreground did not move.
    # (The WinForms stand-in activates itself afterwards when an invoked button hides itself: a fixture artifact.)
    $i = [array]::IndexOf($events, 'restored')
    Check ($i -ge 0 -and $events[$i + 1] -eq 'cookies') 'the restore did not activate the window'
    Check ($r.Text -match 'restored without activation \(foreground kept\)') 'the foreground stayed where it was'
    Check ($events -contains 'email=someone@example.test') 'a minimized window: the address reached the field'
    Check ($r.Text -match 'restored without activation') 'the restore is printed'
    Stop-Process -Id $fx.Proc.Id -Force -ErrorAction SilentlyContinue

    # 5. Bad input is refused before anything is touched.
    $r = Invoke-Login @('-Phase', 'email', '-Email', 'not-an-address')
    Check ($r.Last -like 'RESULT FAIL*') 'a bad address is refused'
    $r = Invoke-Login @('-Phase', 'code') 'x'
    Check ($r.Last -like 'RESULT FAIL*') 'a bad code format is refused'
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
if ($failures.Count) { Write-Output ("FAILED: " + ($failures -join '; ')); exit 1 }
Write-Output 'all login-win checks passed'
exit 0
