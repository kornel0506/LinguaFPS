param(
 [string]$Installer = 'release/LinguaFPS-Setup-0.2.0-x64.exe',
 [string]$Previous = 'release/LinguaFPS-Setup-0.1.1-x64.exe'
)
$ErrorActionPreference = 'Stop'
$root = (New-Item "src-tauri/target/update-test-$([guid]::NewGuid().ToString('N'))" -ItemType Directory).FullName
$appDir = Join-Path $root 'Installed App'
$dataDir = (New-Item (Join-Path $root 'settings') -ItemType Directory).FullName
$helper = (Resolve-Path 'scripts/Install-LinguaFpsUpdate.ps1').Path
$setup = (Resolve-Path $Installer).Path
$oldSetup = (Resolve-Path $Previous).Path
$process = Start-Process -FilePath $oldSetup -WindowStyle Hidden -PassThru -ArgumentList @('/S','/SMOKETEST',"/D=$appDir")
if (!$process.WaitForExit(90000) -or $process.ExitCode) { throw 'Could not install the preceding release.' }

# The preceding installer predates the in-app updater. Add only its test install marker.
Set-Content -LiteralPath (Join-Path $appDir '.linguafps-install') -Value '0.1.1'
$profileFile = Join-Path $dataDir 'video-translation.json'
Set-Content -LiteralPath $profileFile -Value '{"options":{"streamDelayMs":3000,"delayedStream":true,"provider":"ollama","model":"qwen3:4b"}}'
$secretFile = Join-Path $dataDir 'dpapi-test.bin'
Add-Type -AssemblyName System.Security
$scope = [Security.Cryptography.DataProtectionScope]::CurrentUser
$value = [Text.Encoding]::UTF8.GetBytes('test-token')
[IO.File]::WriteAllBytes($secretFile,[Security.Cryptography.ProtectedData]::Protect($value,$null,$scope))
$dbFile = Join-Path $dataDir 'memory.sqlite'
python -c 'import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.execute("create table history (text)"); c.execute("insert into history values (?)",("sample",)); c.commit()' $dbFile
if ($LASTEXITCODE) { throw 'Could not create SQLite fixture.' }
$hash = (Get-FileHash -LiteralPath $setup).Hash
$exe = Join-Path $appDir 'LinguaFPS.exe'
$before = (Get-FileHash -LiteralPath $exe).Hash
$hashes = @(Get-FileHash -LiteralPath $profileFile,$secretFile,$dbFile | ForEach-Object Hash)

$failed = $false
try { & $helper -Installer $setup -InstallDir $appDir -ExpectedHash ('0'*64) -WaitForPid 0 -Test }
catch { $failed = $_.Exception.Message -like '*verified installer changed*' }
if (!$failed -or (Get-FileHash -LiteralPath $exe).Hash -ne $before) { throw 'Invalid update modified the original installation.' }

$stagingFailure = Join-Path $root 'invalid-executable.exe'
[IO.File]::WriteAllText($stagingFailure,'This is an invalid test artifact.')
$failed = $false
try { & $helper -Installer $stagingFailure -InstallDir $appDir -ExpectedHash (Get-FileHash $stagingFailure).Hash -WaitForPid 0 -Test }
catch { $failed = $true }
if (!$failed -or (Get-FileHash -LiteralPath $exe).Hash -ne $before) { throw 'Staging failure modified the original installation.' }

& $helper -Installer $setup -InstallDir $appDir -ExpectedHash $hash -WaitForPid 0 -Test
if ((Get-FileHash -LiteralPath $exe).Hash -eq $before) { throw 'The verified update did not replace the executable.' }
if ((Compare-Object $hashes @(Get-FileHash -LiteralPath $profileFile,$secretFile,$dbFile | ForEach-Object Hash))) {
    throw 'The update changed user data.'
}
$old = @(Get-ChildItem $root -Directory -Force -Filter '.linguafps-backup-*')
if ($old.Count -ne 1 -or (Get-FileHash -LiteralPath (Join-Path $old[0].FullName 'LinguaFPS.exe')).Hash -ne $before) {
    throw 'Recovery copy is missing or damaged.'
}
$clear = [Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($secretFile),$null,$scope)
if ([Text.Encoding]::UTF8.GetString($clear) -ne 'test-token') { throw 'The saved credential no longer decrypts.' }
Write-Output "Verified update, failure recovery and preservation of settings, DPAPI and SQLite passed. $root"
