param([string[]]$Models = @('qwen3:4b','gemma3:4b','translategemma:12b'))

$ErrorActionPreference = 'Stop'
$root = (New-Item -ItemType Directory -Force ('src-tauri/target/linguafps-models/' + (Get-Date -Format 'yyyyMMdd-HHmmssfff'))).FullName
$exe = (Resolve-Path 'src-tauri/target/pushfps-dev-deps/build-v143/linguaplay-translation-worker.exe').Path
$ollama = "$env:LOCALAPPDATA/Programs/Ollama/ollama.exe"
$oldHost = $env:OLLAMA_HOST
$oldModels = $env:OLLAMA_MODELS
$oldLoaded = $env:OLLAMA_MAX_LOADED_MODELS
$server = $null
try {
    $probe = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0)
    $probe.Start()
    $env:OLLAMA_HOST = "127.0.0.1:$($probe.LocalEndpoint.Port)"
    $probe.Stop()
    $endpoint = "http://$env:OLLAMA_HOST"
    $env:OLLAMA_MODELS = Join-Path ([Environment]::GetFolderPath('UserProfile')) '.ollama/models'
    $env:OLLAMA_MAX_LOADED_MODELS = '1'
    $server = Start-Process $ollama serve -WindowStyle Hidden -PassThru -RedirectStandardOutput (Join-Path $root 'ollama.log') -RedirectStandardError (Join-Path $root 'ollama-error.log')
    $tags = $null
    for ($i=0; $i -lt 40 -and !$tags; $i++) {
        try { $tags = Invoke-RestMethod "$endpoint/api/tags" -TimeoutSec 1 } catch { Start-Sleep -Milliseconds 250 }
    }
    if (!$tags) { throw 'Ollama did not complete startup.' }
    $output = foreach ($model in $Models) {
        $tag = $tags.models | Where-Object name -eq $model | Select-Object -First 1
        if (!$tag) { Write-Warning "Model missing: $model"; continue }
        $request = @{action='benchmark';provider='ollama';model=$model;endpoint=$endpoint} | ConvertTo-Json -Compress
        $process = [Diagnostics.Process]::new()
        $process.StartInfo.FileName = $exe
        foreach ($arg in @('--translation-worker',$root,'control')) { $process.StartInfo.ArgumentList.Add($arg) }
        $process.StartInfo.UseShellExecute = $false
        $process.StartInfo.RedirectStandardInput = $true
        $process.StartInfo.RedirectStandardOutput = $true
        $process.StartInfo.CreateNoWindow = $true
        $null = $process.Start()
        try {
            $read = $process.StandardOutput.ReadToEndAsync()
            $process.StandardInput.WriteLine($request)
            $process.StandardInput.Close()
            if (!$process.WaitForExit(90000)) {
                $process.Kill()
                $reply = @{error='90-second model budget exceeded'}
            } else {
                $reply = $read.GetAwaiter().GetResult() | ConvertFrom-Json
            }
            if (!$reply) { throw "Model benchmark returned no result: $model" }
        } finally { $process.Dispose() }
        $running = (Invoke-RestMethod "$endpoint/api/ps" -TimeoutSec 2).models | Where-Object name -eq $model | Select-Object -First 1
        [pscustomobject]@{Model=$model; FileBytes=$tag.size; LoadedBytes=$running.size; VramBytes=$running.size_vram; Result=$reply}
        $null = Invoke-RestMethod "$endpoint/api/generate" -Method Post -ContentType 'application/json' -Body (@{model=$model;keep_alive=0} | ConvertTo-Json -Compress) -TimeoutSec 5
    }
    ConvertTo-Json -InputObject @($output) -Depth 8 | Set-Content (Join-Path $root 'results.json')
    Get-Content (Join-Path $root 'results.json')
    Write-Output $root
} finally {
    if ($server -and !$server.HasExited) { Stop-Process -Id $server.Id }
    $env:OLLAMA_HOST = $oldHost
    $env:OLLAMA_MODELS = $oldModels
    $env:OLLAMA_MAX_LOADED_MODELS = $oldLoaded
}
