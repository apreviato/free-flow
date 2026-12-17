# From a source folder to a working FreeFlow on Windows.
#
#   powershell -ExecutionPolicy Bypass -File scripts\install.ps1
#
# Makes .venv in this folder with the pinned dependencies, the microphone and
# on-device speech, builds the desktop app and client when Rust is installed,
# and adds FreeFlow to your Start menu. Nothing is installed system-wide, and no
# model is downloaded: `freeflow setup` does that, and asks first. Needs Python
# 3.11 or newer.
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Python = Join-Path $Root ".venv\Scripts\python.exe"
$Cli = Join-Path $Root ".venv\Scripts\freeflow.exe"

function Invoke-Checked([string]$What, [scriptblock]$Run) {
    & $Run
    if ($LASTEXITCODE -ne 0) { throw "$What failed (exit code $LASTEXITCODE); see the output above" }
}

Write-Host "==> Python brain (.venv)"
if (-not (Test-Path $Python)) {
    $made = $false
    # On-device speech has wheels for 3.12 and 3.13 only: prefer those.
    foreach ($version in "3.13", "3.12", "3.14", "3.11") {
        if (-not (Get-Command py -ErrorAction SilentlyContinue)) { break }
        & py "-$version" -c "pass" 2>$null
        if ($LASTEXITCODE -eq 0) {
            Invoke-Checked "creating .venv" { & py "-$version" -m venv (Join-Path $Root ".venv") }
            $made = $true
            break
        }
    }
    if (-not $made) {
        if (-not (Get-Command python -ErrorAction SilentlyContinue)) {
            throw "Python 3.11 or newer is missing. Install it with: winget install Python.Python.3.13"
        }
        Invoke-Checked "Python 3.11 or newer" { & python -c "import sys; sys.exit(sys.version_info < (3, 11))" }
        Invoke-Checked "creating .venv" { & python -m venv (Join-Path $Root ".venv") }
    }
}
$extras = "voice"
& $Python -c "import sys; sys.exit(not (3, 12) <= sys.version_info[:2] < (3, 14))"
if ($LASTEXITCODE -eq 0) { $extras = "voice,local-stt" }
Invoke-Checked "pip" { & $Python -m pip install --quiet --disable-pip-version-check -e "$Root[$extras]" }
Invoke-Checked "the brain" { & $Cli --version }

Write-Host "==> Desktop app and client (Rust)"
$App = $null
if (Get-Command cargo -ErrorAction SilentlyContinue) {
    $manifest = Join-Path $Root "clients\Cargo.toml"
    # cargo reports progress on stderr, which must not stop this script.
    $ErrorActionPreference = "Continue"
    & cargo build --locked --release --manifest-path $manifest -p freeflow-windows -p freeflow-app
    $ErrorActionPreference = "Stop"
    if ($LASTEXITCODE -eq 0) {
        $built = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root "clients\target" }
        # Next to the venv's Python, where the app and `freeflow run` look.
        # A running app keeps its file locked: quit it from the tray first.
        foreach ($name in "freeflow-windows.exe", "freeflow-app.exe") {
            Copy-Item -Force (Join-Path $built "release\$name") (Join-Path $Root ".venv\Scripts\$name")
        }
        $App = Join-Path $Root ".venv\Scripts\freeflow-app.exe"
        $link = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path ([Environment]::GetFolderPath("Programs")) "FreeFlow.lnk"))
        $link.TargetPath = $App
        $link.Description = "Say or write what your computer should do"
        $link.Save()
    } else {
        Write-Host "    the app did not build; the freeflow command works without it (see clients\windows\README.md)"
    }
} else {
    Write-Host "    skipped: Rust is not installed (https://rustup.rs). The freeflow command works without it."
}

Write-Host ""
Write-Host "Ready. Next:"
if ($App) { Write-Host "    FreeFlow in the Start menu                         the app: type or say a task" }
Write-Host "    .venv\Scripts\freeflow setup                       choose or download a local model"
Write-Host "    .venv\Scripts\freeflow run --text `"...`"            show what it would do"
Write-Host "    .venv\Scripts\freeflow run --live --text `"...`"     do it"
