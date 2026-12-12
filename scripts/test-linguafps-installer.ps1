param([string]$Installer = 'release/LinguaFPS-Setup-0.2.0-x64.exe')

$ErrorActionPreference = 'Stop'
$setup = (Resolve-Path $Installer).Path
$root = (New-Item -ItemType Directory -Force ('src-tauri/target/linguafps-install-test-' + [guid]::NewGuid().ToString('N'))).FullName
$install = Join-Path $root 'Installed App'
$p = Start-Process $setup -PassThru -ArgumentList @('/S','/SMOKETEST',('/D=' + $install))
if (!$p.WaitForExit(80000) -or $p.ExitCode) { throw 'Installation failed.' }
$exe = Join-Path $install 'LinguaFPS.exe'
$worker = Join-Path $install 'linguaplay-translation-worker.exe'
$expected = (Get-FileHash 'src-tauri/target/release/linguaplay.exe').Hash
if ((Get-FileHash $worker).Hash -ne $expected) { throw 'The packaged worker differs from the release build.' }
$helperName = 'Install-LinguaFpsUpdate.ps1'
$expectedHelper = (Get-FileHash -LiteralPath (Join-Path $PSScriptRoot $helperName)).Hash
if ((Get-FileHash -LiteralPath (Join-Path $install $helperName)).Hash -ne $expectedHelper) {
    throw 'The installed update helper differs from the checked-out source.'
}
Write-Output "Installed update helper matches the checked-out source (SHA-256 $expectedHelper)."
$originalLog = $env:VEYRA_LOG_FILE
try {
    $env:VEYRA_LOG_FILE = Join-Path $root 'app.log'
    $p = Start-Process $exe -WorkingDirectory $install -PassThru -ArgumentList @(
        '--data-dir', ('"' + $root + '\settings"'),'--exit-after','4000','--dialog','videoTranslation','--lang','en'
    )
    if (!$p.WaitForExit(25000) -or $p.ExitCode) { throw "Installed application exited with $($p.ExitCode)." }
    if (!(Select-String -Quiet 'open videoTranslation' $env:VEYRA_LOG_FILE)) { throw 'The translation dialog did not open.' }
    if (Select-String -Quiet 'failed to load|TypeError|ReferenceError' $env:VEYRA_LOG_FILE) { throw 'QML reported an error.' }
} finally {
    $env:VEYRA_LOG_FILE = $originalLog
}
$p = Start-Process (Join-Path $install 'Uninstall.exe') -PassThru -ArgumentList '/S'
if (!$p.WaitForExit(30000) -or $p.ExitCode) { throw 'Uninstall failed.' }
$deadline = [DateTime]::UtcNow.AddSeconds(12)
while ((Test-Path $install) -and [DateTime]::UtcNow -lt $deadline) {
    Start-Sleep -Milliseconds 250
}
if (Test-Path $exe) { throw 'The installed executable remained after uninstall.' }
Write-Output "Installation, translation dialog and uninstall passed. Logs: $root"
