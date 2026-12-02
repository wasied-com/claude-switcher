# login-fixture.ps1 - a stand-in for the sign-in screen of Claude Desktop, for the CI test of login-win.ps1 only.
# A WinForms window titled "Claude" that replays the screens of the real one, with the same labels and ids:
#   cookie banner + "Commencer"  ->  e-mail field (id email) + "Continuer avec l'e-mail"  ->  "lien envoye" sentence,
#   then, 3 s later, the code field (id code) and "Verifier l'adresse e-mail".
# Everything the screen receives is appended to the file given by -Out (`ready`, `email=...`, `code=...`, `verify`).
# -Mode broken: a window with a sentence only (no button, no field) to test the failure path.
# -Mode minimized: the full screens in a window that starts MINIMIZED and, like Chromium, exposes no control while it
# is minimized (2026-12-02: Claude 18 shows only its frame then); `restored` is logged when it comes back, and
# `activated after restore` if anything gave it the focus afterwards (the script must not).
# ASCII only (Windows PowerShell 5.1 reads a script without a BOM as ANSI): accents are written with [char] codes.
param([string]$Mode = 'full', [Parameter(Mandatory)][string]$Out)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$e1 = [string][char]0x00E9   # e acute
function Log { param([string]$l) Add-Content -LiteralPath $Out -Value $l }

$form = New-Object System.Windows.Forms.Form
$form.Text = 'Claude'
$form.Width = 720
$form.Height = 480
$form.StartPosition = 'CenterScreen'
$form.TopMost = $true

function New-Button { param([string]$name, [string]$text, [int]$y)
    $b = New-Object System.Windows.Forms.Button
    $b.Name = $name; $b.Text = $text; $b.AccessibleName = $text
    $b.Left = 40; $b.Top = $y; $b.Width = 320; $b.Height = 36
    $form.Controls.Add($b)
    return $b
}
function New-Field { param([string]$name, [string]$label, [int]$y)
    $t = New-Object System.Windows.Forms.TextBox
    $t.Name = $name; $t.AccessibleName = $label
    $t.Left = 40; $t.Top = $y; $t.Width = 320
    $form.Controls.Add($t)
    return $t
}
function New-Label { param([string]$name, [string]$text, [int]$y)
    $l = New-Object System.Windows.Forms.Label
    $l.Name = $name; $l.Text = $text; $l.AccessibleName = $text
    $l.Left = 40; $l.Top = $y; $l.Width = 600; $l.Height = 24
    $form.Controls.Add($l)
    return $l
}

if ($Mode -eq 'broken') {
    [void](New-Label 'title' 'Something else entirely' 40)
    $form.Add_Shown({ Log 'ready' })
    [void]$form.ShowDialog()
    exit 0
}

$cookies = New-Button 'cookies' 'Accepter tous les cookies' 20
$start = New-Button 'start' 'Commencer' 70
$email = New-Field 'email' 'E-mail' 120
$next = New-Button 'next' ("Continuer avec l'e-mail") 160
$sent = New-Label 'sent' ('Pour continuer, cliquez sur le lien envoy' + $e1 + ' ' + [char]0x00E0 + ' the address') 220
$code = New-Field 'code' ('Saisissez le code de v' + $e1 + 'rification') 260
$verify = New-Button 'verify' ("V" + $e1 + "rifier l'adresse e-mail") 300
foreach ($c in $email, $next, $sent, $code, $verify) { $c.Visible = $false }

if ($Mode -eq 'minimized') {
    # No control while minimized; the first screen (cookie banner, Commencer) appears when the window is restored.
    $script:wasRestored = $false
    $form.TopMost = $false
    $form.WindowState = 'Minimized'
    $form.Add_Resize({
            if ($form.WindowState -eq 'Minimized') { return }
            if (-not $script:wasRestored) {
                $script:wasRestored = $true
                $cookies.Visible = $true; $start.Visible = $true
                Log 'restored'
                $probe.Start()
            }
        })
    # 300 ms after the restore (the script waits 1.5 s before its first read), is this window the foreground one?
    # The Activated events are logged too, but they also come from the UIA proxy of WinForms buttons, whose Invoke
    # gives the button the focus before clicking it (Chromium's own provider does not): only this probe is the verdict.
    Add-Type -Namespace Fixture -Name Fg -MemberDefinition '[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();'
    $probe = New-Object System.Windows.Forms.Timer
    $probe.Interval = 300
    $probe.Add_Tick({ $probe.Stop(); Log ('foreground after restore: ' + $(if ([Fixture.Fg]::GetForegroundWindow() -eq $form.Handle) { 'yes' } else { 'no' })) })
    $form.Add_Activated({ if ($script:wasRestored) { Log 'activated after restore' } else { Log 'activated while minimized' } })
    $cookies.Visible = $false; $start.Visible = $false
}

# Each handler logs FIRST: hiding the clicked button moves the focus, which activates the form (an artifact of this
# stand-in), and the log must show that activation after the click, not before it.
$cookies.Add_Click({ Log 'cookies'; $cookies.Visible = $false })
$start.Add_Click({ Log 'start'; $start.Visible = $false; $email.Visible = $true; $next.Visible = $true })
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 3000
$timer.Add_Tick({ $timer.Stop(); $code.Visible = $true; $verify.Visible = $true; Log 'code field shown' })
$next.Add_Click({
        Log ('email=' + $email.Text)
        $email.Visible = $false; $next.Visible = $false; $sent.Visible = $true
        $timer.Start()
    })
$code.Add_TextChanged({ Log ('code=' + $code.Text) })
$verify.Add_Click({ Log 'verify' })
$form.Add_Shown({ Log 'ready' })
[void]$form.ShowDialog()
