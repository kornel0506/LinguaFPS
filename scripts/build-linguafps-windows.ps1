param(
 [Parameter(Mandatory)][string]$Deps,
 [ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version = '0.2.0',
 [ValidatePattern('^([A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+)?$')][string]$ReleaseRepo = '',
 [string]$PublicKeyFile = ''
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$source = (Resolve-Path 'src-tauri/target/pushfps-480-linguafps').Path
$depsPath = (Resolve-Path $Deps).Path
$build = (New-Item 'src-tauri/target/pushfps-dev-deps/build-480' -ItemType Directory -Force).FullName
$config = Join-Path $source 'include/veyra/LinguaFpsReleaseConfig.h'
if ($ReleaseRepo -or $PublicKeyFile) {
    if (!$ReleaseRepo -or !$PublicKeyFile) { throw 'Set the release repository and its public key together.' }
    $pem = (Get-Content -LiteralPath $PublicKeyFile -Raw).Trim()
    if ($pem -notmatch '\A-----BEGIN PUBLIC KEY-----\r?\n[A-Za-z0-9+/=\r\n]+\r?\n-----END PUBLIC KEY-----\z') {
        throw 'Expected an RSA public key in SubjectPublicKeyInfo PEM format.'
    }
    $rsa = [Security.Cryptography.RSA]::Create()
    try { $rsa.ImportFromPem($pem); if ($rsa.KeySize -lt 2048) { throw 'RSA key is too short.' } } finally { $rsa.Dispose() }
    @"
inline constexpr const char* kReleaseRepository = "$ReleaseRepo";
inline constexpr const char* kUpdatePublicKeyPem = R"PEM($pem
)PEM";
"@ | Set-Content -LiteralPath $config -Encoding ascii
} elseif (Test-Path -LiteralPath $config) { Remove-Item -LiteralPath $config }
$qtRoot = if ($env:QT_ROOT_DIR) { $env:QT_ROOT_DIR } else { "$depsPath/qt/6.8.3/msvc2022_64" }
$dxc = "$depsPath/windows-sdk/c/bin/10.0.26100.0/x64/dxc.exe"
if (!(Test-Path $dxc)) {
    $dxc = Get-ChildItem "${env:ProgramFiles(x86)}/Windows Kits/10/bin" -Filter dxc.exe -Recurse |
        Where-Object DirectoryName -match '[\\/]x64$' | Sort-Object FullName -Descending |
        Select-Object -First 1 -ExpandProperty FullName
}
if (!$dxc) { throw 'DXC is missing from the installed Windows SDK.' }
$options = @(
 '-DCMAKE_BUILD_TYPE=Release', "-DVEYRA_DISPLAY_VERSION=$Version",
 "-DCMAKE_PREFIX_PATH=${qtRoot}", '-DVEYRA_BUILD_QML_UI=ON',
 "-DVEYRA_DXC_EXECUTABLE=$dxc",
 '-DLP_FRAME_INPUT_REDUCED_BUILD=ON', '-DVEYRA_ENABLE_LIBDOVI=OFF', '-DVEYRA_ENABLE_DEINTERLACE=OFF',
 '-DVEYRA_ENABLE_EXPERIMENTAL_DLSSNR=ON', '-DVEYRA_ENABLE_D3D12_DEBUG=OFF',
 "-DVEYRA_DLSS_SDK_ROOT=$depsPath/dlss", "-DVEYRA_FFMPEG_ROOT=$depsPath/ffmpeg", "-DVEYRA_NVENC_HEADERS_ROOT=$depsPath/nv-codec-headers"
)
cmake -S $source -B $build -G Ninja @options
cmake --build $build --parallel 6 --target veyra_qml_ui veyra_frame_input_tests veyra_update_checker_tests veyra_update_verify_tests
$qt = "${qtRoot}/bin"
$env:PATH = "$qt;$depsPath/ffmpeg/bin;$env:PATH"
& "$qt/windeployqt.exe" --release --no-translations --qmldir "$source/qml" "$build/PushFPS.exe"
$ffmpegDlls = @(Get-ChildItem "$depsPath/ffmpeg/bin" -Filter "*.dll")
if (!$ffmpegDlls.Count) { throw 'The verified dependency bundle has no FFmpeg DLLs in ffmpeg/bin.' }
$ffmpegDlls | Copy-Item -Destination $build -Force
@("[Paths]","Prefix=.","QmlImports=qml") | Set-Content "$build/qt.conf" -Encoding ASCII
if (Test-Path "$depsPath/redistributable/runtime") {
    Copy-Item "$depsPath/redistributable/runtime" $build -Recurse -Force
}
$env:PATH = "${qtRoot}/bin;$depsPath/ffmpeg/bin;$env:PATH"
foreach ($test in 'veyra_frame_input_tests','veyra_update_checker_tests','veyra_update_verify_tests') {
    $run = Start-Process (Join-Path $build "$test.exe") -WindowStyle Hidden -PassThru
    if (!$run.WaitForExit(60000)) { Stop-Process -Id $run.Id; throw "$test timed out." }
    if ($run.ExitCode -ne 0) { throw "$test failed: $($run.ExitCode)" }
}
npm ci
npm run build
cargo test --manifest-path src-tauri/Cargo.toml --release --locked
cargo build --manifest-path src-tauri/Cargo.toml --release --locked

