# Opens the built .exe with a small project, compiles it and takes a picture of the screen.
$ErrorActionPreference = 'Stop'
$exe = Resolve-Path 'target/release/latex-editor.exe'
$project = Join-Path $env:RUNNER_TEMP 'window check'
New-Item -ItemType Directory -Force $project, 'window' | Out-Null
Copy-Item -Recurse -Force 'templates/article/*', 'templates/references.bib' $project
try { Set-DisplayResolution -Width 1920 -Height 1080 -Force } catch { Write-Host "Screen size unchanged: $_" }

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
function Save-Screen($name) {
    $area = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $picture = New-Object System.Drawing.Bitmap $area.Width, $area.Height
    $drawing = [System.Drawing.Graphics]::FromImage($picture)
    $drawing.CopyFromScreen($area.Location, [System.Drawing.Point]::Empty, $area.Size)
    $picture.Save((Join-Path (Resolve-Path 'window') $name))
}

$app = Start-Process $exe -ArgumentList "`"$project`"" -PassThru -RedirectStandardError 'window/errors.txt'
$null = $app.Handle
Start-Sleep 12
Save-Screen 'opened.png'
if (-not $app.HasExited) {
    $null = (New-Object -ComObject WScript.Shell).AppActivate($app.Id)
    Start-Sleep 1
    [System.Windows.Forms.SendKeys]::SendWait('{F5}')
    Start-Sleep 30
    Save-Screen 'compiled.png'
}
Get-Content 'window/errors.txt'
$app.Refresh()
if ($app.HasExited) { throw "The app closed by itself with code $($app.ExitCode)" }
if ($app.MainWindowHandle -eq 0) { throw 'The app runs but shows no window' }
Write-Host "Window: $($app.MainWindowTitle)"
$app.Kill()
