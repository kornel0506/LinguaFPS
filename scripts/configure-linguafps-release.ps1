param(
 [string]$Repo = 'kornel0506/LinguaFPS',
 [Parameter(Mandatory)][string]$ReviewerLogin,
 [string]$Gh = 'src-tauri/target/linguafps-production/tools/bin/gh.exe',
 [string]$ProtectedKey = 'src-tauri/target/linguafps-production/signing-key.dpapi',
 [string]$PublicKey = 'src-tauri/target/linguafps-production/update-public.pem'
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$ghPath = (Resolve-Path -LiteralPath $Gh).Path
& $ghPath auth status --hostname github.com
$repoInfo = & $ghPath api "repos/$Repo" | ConvertFrom-Json
if (!$repoInfo.permissions.admin -or $repoInfo.private) {
    throw 'The approved release repository must be public and the CLI account must have admin access.'
}
$reviewer = & $ghPath api "users/$ReviewerLogin" | ConvertFrom-Json
$actor = & $ghPath api user | ConvertFrom-Json
if ($reviewer.id -eq $actor.id) { throw 'Choose a different reviewer so that self-review can be disabled.' }
$environment = @{
    wait_timer = 0
    prevent_self_review = $true
    reviewers = @(@{ type = 'User'; id = $reviewer.id })
    deployment_branch_policy = @{ protected_branches = $false; custom_branch_policies = $true }
} | ConvertTo-Json -Depth 5 -Compress
$endpoint = "repos/$Repo/environments/linguafps-production"
$configured = $environment | & $ghPath api --method PUT $endpoint --input - | ConvertFrom-Json
$reviewRule = $configured.protection_rules | Where-Object type -eq 'required_reviewers'
if (!$reviewRule.prevent_self_review -or !($reviewRule.reviewers | Where-Object { $_.reviewer.id -eq $reviewer.id })) {
    throw 'GitHub did not apply the requested approval protection.'
}
$rules = & $ghPath api "$endpoint/deployment-branch-policies" | ConvertFrom-Json
if (!($rules.branch_policies | Where-Object { $_.name -eq $repoInfo.default_branch -and $_.type -eq 'branch' })) {
    & $ghPath api --method POST "$endpoint/deployment-branch-policies" -f "name=$($repoInfo.default_branch)" -f 'type=branch' --silent
}
$rules = & $ghPath api "$endpoint/deployment-branch-policies" | ConvertFrom-Json
if (@($rules.branch_policies).Count -ne 1 -or $rules.branch_policies[0].name -ne $repoInfo.default_branch) {
    throw 'Unexpected environment deployment branches. Review the existing rules before setting the signing secret.'
}
& $ghPath variable set LINGUAFPS_RELEASE_REPO --repo $Repo --body $repoInfo.full_name
Get-Content -LiteralPath $PublicKey -Raw | & $ghPath variable set LINGUAFPS_UPDATE_PUBLIC_KEY --repo $Repo

# Feed the private key directly to gh. It is encrypted by gh for the environment and
# never passed on a command line or written as a plaintext file.
Add-Type -AssemblyName System.Security
$key = [Security.Cryptography.ProtectedData]::Unprotect(
    [IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $ProtectedKey).Path), $null,
    [Security.Cryptography.DataProtectionScope]::CurrentUser
)
$rsa = [Security.Cryptography.RSA]::Create()
try {
    try { $rsa.ImportPkcs8PrivateKey($key,[ref]$null) } finally { [Array]::Clear($key) }
    $rsa.ExportPkcs8PrivateKeyPem() | & $ghPath secret set LINGUAFPS_UPDATE_SIGNING_KEY --repo $Repo --env linguafps-production
} finally { $rsa.Dispose() }
Write-Output 'The protected production environment and update keys are configured.'
