param(
    [Parameter(Mandatory)][string]$Installer,
    [Parameter(Mandatory)][string]$InstallDir,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$ExpectedHash,
    [Parameter(Mandatory)][int]$WaitForPid,
    [switch]$Test
)
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath($InstallDir)
$parent = [IO.Directory]::GetParent($root).FullName
$id = [guid]::NewGuid().ToString('N')
$stage = Join-Path $parent ".linguafps-stage-$id"
$backup = Join-Path $parent ".linguafps-backup-$id"
$previousMoved = $false
$newMoved = $false
$exe = Join-Path $root 'LinguaFPS.exe'
try {
    if (!(Test-Path -LiteralPath (Join-Path $root '.linguafps-install')) -or
        !(Test-Path -LiteralPath $exe) -or ([IO.File]::GetAttributes($root) -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'LinguaFPS installation could not be identified.'
    }
    $old = Get-Process -Id $WaitForPid -ErrorAction SilentlyContinue
    if ($old -and !$old.WaitForExit(60000)) { throw 'LinguaFPS did not close in time.' }
    # A detached helper can inherit the old application's working directory.
    # Windows keeps that directory open until the helper leaves it.
    Set-Location -LiteralPath $parent
    [IO.Directory]::SetCurrentDirectory($parent)
    if ((Get-FileHash -LiteralPath $Installer -Algorithm SHA256).Hash -ne $ExpectedHash) { throw 'The verified installer changed.' }
    $setup = Start-Process -FilePath $Installer -WindowStyle Hidden -PassThru -ArgumentList @('/S','/UPDATESTAGE',"/D=$stage")
    if (!$setup.WaitForExit(240000) -or $setup.ExitCode -ne 0) { throw 'Staging the update failed.' }
    foreach ($file in 'LinguaFPS.exe','Uninstall.exe','linguaplay-translation-worker.exe','.linguafps-install','shaders/DelayedSubtitle.dxil') {
        if (!(Test-Path -LiteralPath (Join-Path $stage $file) -PathType Leaf)) { throw "The staged package is missing $file." }
    }
    $probeData = Join-Path ([IO.Path]::GetDirectoryName($Installer)) "probe-$id"
    $probeExe = Join-Path $stage 'LinguaFPS.exe'
    $probe = Start-Process -FilePath $probeExe -WorkingDirectory $stage -WindowStyle Hidden -PassThru -ArgumentList @(
        '--data-dir', ('"' + $probeData + '"'), '--no-update-check', '--exit-after','2500'
    )
    if (!$probe.WaitForExit(30000) -or $probe.ExitCode -ne 0) { throw 'The staged application failed to start.' }
    [IO.Directory]::Move($root,$backup)
    $previousMoved = $true
    [IO.Directory]::Move($stage,$root)
    $newMoved = $true
    if (!$Test) {
        $app = Start-Process -FilePath $exe -WorkingDirectory $root -PassThru
        if ($app.WaitForExit(4000)) { throw 'The updated application closed at startup.' }
        $version = (Get-Content -LiteralPath (Join-Path $root '.linguafps-install') -Raw).Trim()
        try {
            Set-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\LinguaFPS' -Name DisplayVersion -Value $version
        } catch { }
    }
    Write-Output "Update installed. Previous version: $backup"
} catch {
    if ($newMoved) { [IO.Directory]::Move($root,$stage) }
    if ($previousMoved) { [IO.Directory]::Move($backup,$root) }
    if (!$Test) {
        if (Test-Path -LiteralPath $exe) { Start-Process -FilePath $exe -WorkingDirectory $root }
        Add-Type -AssemblyName System.Windows.Forms
        [void][Windows.Forms.MessageBox]::Show("LinguaFPS update failed. The previous installation can be used.`n$($_.Exception.Message)",'LinguaFPS')
    }
    throw
}
