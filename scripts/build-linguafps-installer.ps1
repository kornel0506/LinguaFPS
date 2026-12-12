param(
    [string]$BuildDir = 'src-tauri/target/pushfps-dev-deps/build-480',
    [string]$SourceDir = 'src-tauri/target/pushfps-480-linguafps',
    [ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version = '0.2.0',
    [string]$OutputDir = 'release',
    [string]$MakeNsis = "$env:LOCALAPPDATA/tauri/NSIS-3.13/makensis.exe"
)

$ErrorActionPreference = 'Stop'
$workspace = Split-Path $PSScriptRoot
$source = (Resolve-Path $SourceDir).Path
$build = (Resolve-Path $BuildDir).Path
$output = (New-Item -ItemType Directory -Force $OutputDir).FullName
$work = (New-Item -ItemType Directory (Join-Path $workspace ('src-tauri/target/linguafps-package-' + [guid]::NewGuid().ToString('N')))).FullName
$stage = (New-Item -ItemType Directory (Join-Path $work 'files')).FullName

Copy-Item (Join-Path $build 'PushFPS.exe') (Join-Path $stage 'LinguaFPS.exe')
Copy-Item (Join-Path $build 'qt.conf') $stage
Copy-Item (Join-Path $workspace 'src-tauri/target/release/linguaplay.exe') (Join-Path $stage 'linguaplay-translation-worker.exe')
Get-ChildItem $build -File -Filter '*.dll' | Copy-Item -Destination $stage
foreach ($folder in 'qml','shaders','assets','media','iconengines','imageformats','networkinformation','platforms','styles','tls') {
    $item = Join-Path $build $folder
    if (Test-Path $item) { Copy-Item $item $stage -Recurse }
}
foreach ($folder in 'runtime/experimental','runtime/config','runtime_local/amd','runtime_local/intel') {
    $from = Join-Path $build $folder
    if (!(Test-Path $from)) { continue }
    $to = (New-Item -ItemType Directory -Force (Join-Path $stage $folder)).FullName
    if ($folder -eq 'runtime/experimental') {
        Get-ChildItem $from -File -Filter '*.dll' | Copy-Item -Destination $to
        foreach ($extra in 'dlssg-kernels','dlssg-lite','fallback-dlssg-310.7') {
            $item = Join-Path $from $extra
            if (Test-Path $item) { Copy-Item $item $to -Recurse }
        }
    } else {
        Get-ChildItem $from | Copy-Item -Destination $to -Recurse
    }
}
foreach ($item in 'LICENSE','NOTICE.md','THIRD_PARTY_NOTICES.md','licenses') {
    Copy-Item (Join-Path $source $item) $stage -Recurse
}
Copy-Item (Join-Path $workspace 'docs/pushfps-dev/VIDEO-TRANSLATION-V2.md') (Join-Path $stage 'Translation.md')

Copy-Item (Join-Path $PSScriptRoot 'Install-LinguaFpsUpdate.ps1') $stage
$installManifest = Join-Path $work 'install.nsh'
$uninstallManifest = Join-Path $work 'uninstall.nsh'
$directories = Get-ChildItem $stage -Recurse -Directory | Sort-Object FullName
$files = Get-ChildItem $stage -Recurse -File
$installCommands = foreach ($group in ($files | Group-Object DirectoryName)) {
    $relative = [IO.Path]::GetRelativePath($stage,$group.Name)
    if ($relative -eq '.') { 'SetOutPath "$INSTDIR"' }
    else { 'SetOutPath "$INSTDIR\{0}"' -f $relative }
    foreach ($file in $group.Group) { 'File "{0}"' -f $file.FullName }
}
$uninstallCommands = @(
    foreach ($file in $files) { 'Delete "$INSTDIR\{0}"' -f [IO.Path]::GetRelativePath($stage,$file.FullName) }
    foreach ($folder in ($directories | Sort-Object {$_.FullName.Length} -Descending)) {
        'RMDir "$INSTDIR\{0}"' -f [IO.Path]::GetRelativePath($stage,$folder.FullName)
    }
)
[IO.File]::WriteAllLines($installManifest,[string[]]$installCommands)
[IO.File]::WriteAllLines($uninstallManifest,[string[]]$uninstallCommands)
$installer = Join-Path $output "LinguaFPS-Setup-$Version-x64.exe"
$temporaryInstaller = Join-Path $work "LinguaFPS-Setup-$Version-x64.exe"
& $MakeNsis /V2 "/DVERSION=$Version" "/DOUTPUT=$temporaryInstaller" "/DAPP_ICON=$(Join-Path $source 'assets/veyra.ico')" "/DINSTALL_MANIFEST=$installManifest" "/DUNINSTALL_MANIFEST=$uninstallManifest" (Join-Path $PSScriptRoot 'linguafps-installer.nsi')
if ($LASTEXITCODE) { throw "NSIS exited with code $LASTEXITCODE" }
[IO.File]::Move($temporaryInstaller,$installer,$true)
Get-Item $installer
