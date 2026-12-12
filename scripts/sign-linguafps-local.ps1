param(
 [Parameter(Mandatory)][string]$ReleaseDir,
 [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
 [string]$ProtectedKey = 'src-tauri/target/linguafps-production/signing-key.dpapi',
 [string]$PublicKey = 'src-tauri/target/linguafps-production/update-public.pem'
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Security
$root = (Resolve-Path -LiteralPath $ReleaseDir).Path
$installer = "LinguaFPS-Setup-$Version-x64.exe"
$names = @($installer) + @(Get-ChildItem -LiteralPath $root -File -Filter '*-source.zip' | Sort-Object Name | ForEach-Object Name)
$sums = ($names | ForEach-Object {
    $file = Join-Path $root $_
    '{0}  {1}' -f (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant(), $_
}) -join "`n"
$data = [Text.Encoding]::ASCII.GetBytes("$sums`n")
$key = [Security.Cryptography.ProtectedData]::Unprotect(
    [IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $ProtectedKey).Path), $null,
    [Security.Cryptography.DataProtectionScope]::CurrentUser
)
$signer = [Security.Cryptography.RSA]::Create()
$verifier = [Security.Cryptography.RSA]::Create()
try {
    try { $signer.ImportPkcs8PrivateKey($key,[ref]$null) } finally { [Array]::Clear($key) }
    $verifier.ImportFromPem((Get-Content -LiteralPath $PublicKey -Raw))
    $algorithm = [Security.Cryptography.HashAlgorithmName]::SHA256
    $padding = [Security.Cryptography.RSASignaturePadding]::Pss
    $signature = $signer.SignData($data,$algorithm,$padding)
    if (!$verifier.VerifyData($data,$signature,$algorithm,$padding)) { throw 'Signing key and verification key do not match.' }
    [IO.File]::WriteAllBytes((Join-Path $root 'SHA256SUMS.txt'),$data)
    [IO.File]::WriteAllBytes((Join-Path $root 'SHA256SUMS.txt.sig'),$signature)
} finally { $verifier.Dispose(); $signer.Dispose() }
Write-Output "Installer checksum signed and verified for $Version."
