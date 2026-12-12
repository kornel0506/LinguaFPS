param([Parameter(Mandatory)][string]$Destination)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$dest = (New-Item $Destination -ItemType Directory -Force).FullName
$sources = (New-Item (Join-Path $dest 'corresponding-source') -ItemType Directory -Force).FullName
$work = (New-Item (Join-Path $env:RUNNER_TEMP 'linguafps-dependency-work') -ItemType Directory -Force).FullName

function Get-VerifiedFile($Url, $Path, $Sha256) {
    if (([uri]$Url).Scheme -ne 'https' -or $Sha256 -notmatch '^[a-fA-F0-9]{64}$') { throw 'Expected HTTPS and SHA-256.' }
    Invoke-WebRequest $Url -OutFile $Path
    if ((Get-FileHash $Path).Hash -ine $Sha256) { throw "Dependency checksum mismatch for $Url" }
}
function Checkout-Dependency($Url, $Revision, $Path, $Expected) {
    git init -q $Path
    git -C $Path fetch -q --depth 1 $Url $Revision
    git -C $Path checkout -q --detach FETCH_HEAD
    $actual = git -C $Path rev-parse HEAD
    if ($actual -ne $Expected) { throw "Unexpected source revision for $Url" }
    Write-Output "$Url $actual"
}

Checkout-Dependency 'https://github.com/NVIDIA/DLSS.git' 'refs/tags/v310.7.0' (Join-Path $dest 'dlss') 'a291cc7d2cc642a51566f3dfd5376f635cd1b284'
Checkout-Dependency 'https://github.com/FFmpeg/nv-codec-headers.git' 'refs/tags/n13.0.19.0' (Join-Path $dest 'nv-codec-headers') 'e844e5b26f46bb77479f063029595293aa8f812d'
$vcpkg = Join-Path $work 'vcpkg'
Checkout-Dependency 'https://github.com/microsoft/vcpkg.git' '30ef65cad98f08e7197c9a1656fbd871bcb72f2d' $vcpkg '30ef65cad98f08e7197c9a1656fbd871bcb72f2d'
& "$vcpkg/bootstrap-vcpkg.bat" -disableMetrics
$env:VCPKG_DEFAULT_BINARY_CACHE = (New-Item (Join-Path $work 'cache') -ItemType Directory -Force).FullName
Push-Location $vcpkg
try {
    # A cached binary alone cannot recreate the patched source tree. Force a source build
    # whenever no already-audited dependency bundle is supplied.
    & "$vcpkg/vcpkg.exe" install 'ffmpeg[core,avcodec,avformat,avfilter,swresample,swscale]:x64-windows' --classic --binarysource=clear
} finally { Pop-Location }
$ffmpeg = (New-Item (Join-Path $dest 'ffmpeg') -ItemType Directory).FullName
foreach ($part in 'bin','include','lib','share') { Copy-Item "$vcpkg/installed/x64-windows/$part" $ffmpeg -Recurse }
# vcpkg checks source archive hashes in the port recipes. Ship the exact extracted/patched
# sources from the same build and the pinned recipes that selected all transitive libraries.
$sourcePaths = @('ports','triplets','scripts','LICENSE.txt','bootstrap-vcpkg.bat','bootstrap-vcpkg.sh')
foreach ($package in 'ffmpeg','zlib','bzip2','liblzma','openssl','dav1d','iconv','libiconv') {
    if (Test-Path "$vcpkg/buildtrees/$package/src") {
        $sourcePaths += "buildtrees/$package/src"
    }
}
foreach ($package in Get-ChildItem "$vcpkg/installed/x64-windows/share" -Directory) {
    $relative = "buildtrees/$($package.Name)/src"
    if ((Test-Path (Join-Path $vcpkg $relative)) -and $relative -notin $sourcePaths) { $sourcePaths += $relative }
}
if (!(Test-Path "$vcpkg/buildtrees/ffmpeg/src")) { throw 'Matching FFmpeg source tree was not retained.' }
python (Join-Path $PSScriptRoot 'archive-linguafps-dependency-source.py') $vcpkg (Join-Path $sources 'ffmpeg-vcpkg-source.zip') @sourcePaths

$qtName = 'qt-everywhere-src-6.8.3.zip'
$qtUrl = "https://download.qt.io/archive/qt/6.8/6.8.3/single/$qtName"
$qtHash = '51acbdb32aa5e74cd8f7a2b30acef90739369ad10b665a2d4dd7ba446c1069b0'
Get-VerifiedFile $qtUrl (Join-Path $sources 'qt-6.8.3-source.zip') $qtHash

# Preserve all of the build inputs' hashes so the complete runner-generated bundle can be reproduced.
$manifest = Join-Path $dest 'SHA256SUMS.txt'
Get-ChildItem $dest -Recurse -File | Where-Object { $_.FullName -notmatch '[\\/]\.git[\\/]' } |
    Sort-Object FullName | ForEach-Object {
        "$((Get-FileHash $_.FullName).Hash.ToLowerInvariant())  $([IO.Path]::GetRelativePath($dest,$_.FullName).Replace('\','/'))"
    } | Set-Content $manifest -Encoding ascii
