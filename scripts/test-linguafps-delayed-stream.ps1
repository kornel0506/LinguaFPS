param(
    [string]$PushFpsExe = 'src-tauri/target/pushfps-dev-deps/build-v143/PushFPS.exe',
    [string]$ResultRoot = 'src-tauri/target/delayed-stream-tests',
    [ValidateSet('baseline','1s','3s','3s-dlss')][string[]]$Cases = @('baseline','1s','3s','3s-dlss')
)
$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path $PushFpsExe).Path
$root = (New-Item -ItemType Directory -Force $ResultRoot).FullName
$run = (New-Item -ItemType Directory (Join-Path $root (Get-Date -Format 'yyyyMMdd-HHmmssfff'))).FullName
$source = Join-Path $root 'timed-subtitles-audio-1440p60.mp4'
if (!(Test-Path $source)) {
    $text = "drawtext=fontfile='C\:/Windows/Fonts/arial.ttf':fontsize=53:fontcolor=white:borderw=4:x=(w-tw)/2:y=h*0.83"
    $video = "drawbox=x=0:y=ih*0.75:w=iw:h=ih*0.25:color=0x293644:t=fill"
    $video += ",drawbox=x=120:y=120:w=200:h=120:color=white:t=fill:enable='between(t,6,6.20)'"
    $video += ",${text}:text='We should get out of here before sunrise.':enable='between(t,3,7)'"
    $video += ",${text}:text='Do you have the keys?':enable='between(t,7.3,8.5)'"
    $video += ",${text}:text='I have a better idea.':enable='between(t,9,13)'"
    $audio = 'aevalsrc=0.36*sin(2*PI*880*t)*between(t\,6\,6.2):s=48000:d=17'
    ffmpeg -y -hide_banner -loglevel error -f lavfi -i 'testsrc2=s=2560x1440:r=60:d=17' -f lavfi -i $audio -vf $video -threads 2 -c:v libx264 -preset ultrafast -crf 20 -pix_fmt yuv420p -c:a aac $source
    if ($LASTEXITCODE) { throw 'Fixture creation failed' }
}

$names = 'VEYRA_LOG_FILE','VEYRA_TEST_TRANSLATION_OLLAMA','VEYRA_TEST_TRANSLATION_MODEL','VEYRA_TEST_TRANSLATION_ENABLED','VEYRA_TEST_TRANSLATION_FG','VEYRA_TEST_DELAYED_STREAM'
$prior = @{}
$names | ForEach-Object { $prior[$_] = [Environment]::GetEnvironmentVariable($_,'Process') }
function Get-FreePort {
    $socket = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $socket.Start()
    try { return $socket.LocalEndpoint.Port } finally { $socket.Stop() }
}
$player = $null
$listener = $null
$mock = $null
$smi = $null
try {
    $mockPort = Get-FreePort
    $mockFile = Join-Path $run 'mock.py'
    @"
import json, sys, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

class Handler(BaseHTTPRequestHandler):
    def send(self, value):
        value = json.dumps(value, ensure_ascii=False).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', len(value))
        self.end_headers()
        self.wfile.write(value)

    def do_GET(self):
        self.send({'models': [{'name': 'qwen3:4b'}]})

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        content = request['messages'][-1]['content']
        try:
            values = json.loads(content)
            hint = str(values.get('text', values.get('source', content))).lower()
        except (ValueError, AttributeError):
            hint = content.strip().splitlines()[-1].lower()
        print('cue', hint, file=sys.stderr, flush=True)
        answer = 'Jobb ötletem van.'
        if 'sunrise' in hint:
            answer = 'Hajnal előtt húzzunk innen.'
        if 'keys' in hint:
            time.sleep(1.7)
            answer = 'Nálad vannak a kulcsok?'
        self.send({'model':'qwen3:4b','done':True,'message':{'role':'assistant',
            'content':json.dumps({'translation':answer}, ensure_ascii=False)}})

ThreadingHTTPServer(('127.0.0.1', int(sys.argv[1])), Handler).serve_forever()
"@ | Set-Content -Encoding UTF8 $mockFile
    $mock = Start-Process (Get-Command python.exe).Source -WindowStyle Hidden -PassThru -ArgumentList @('-u',('"' + $mockFile + '"'),$mockPort) -RedirectStandardError (Join-Path $run 'mock.log')
    $env:VEYRA_TEST_TRANSLATION_OLLAMA = "http://127.0.0.1:$mockPort"
    $env:VEYRA_TEST_TRANSLATION_MODEL = 'qwen3:4b'
    $env:VEYRA_TEST_DELAYED_STREAM = '1'
    $env:VEYRA_TEST_TRANSLATION_ENABLED = '1'
    $results = foreach ($case in $Cases) {
        $profile = (New-Item -ItemType Directory (Join-Path $run $case)).FullName
        $delay = switch ($case) { 'baseline' {0} '1s' {1000} default {3000} }
        $port = Get-FreePort
        $server = "rtmp://127.0.0.1:$port/live"
        $target = ConvertTo-Json -Compress -InputObject @(@{id='loopback-test'; enabled=$true; platform='custom'; server=$server})
        @{streamTargets=$target;streamWidth=2560;streamHeight=1440;streamFps=60;streamBitrateKbps=20000;streamAudio=$true} | ConvertTo-Json | Set-Content (Join-Path $profile 'qml-preferences.v1.json')
        @{options=@{delayedStream=($delay -gt 0);streamDelayMs=$delay;coverMode=3}} | ConvertTo-Json | Set-Content (Join-Path $profile 'video-translation.json')
        $env:VEYRA_LOG_FILE = Join-Path $profile 'app.log'
        $env:VEYRA_TEST_TRANSLATION_FG = if ($case -eq '3s-dlss') {'dlss'} else {$null}
        $capture = Join-Path $profile 'capture.flv'
        $listener = Start-Process (Get-Command ffmpeg.exe).Source -WindowStyle Hidden -PassThru -ArgumentList @(
            '-hide_banner','-loglevel','warning','-listen','1','-i',"$server/linguafps",'-map','0','-c','copy','-y',('"' + $capture + '"')
        ) -RedirectStandardError (Join-Path $profile 'rtmp.log')
        if (Get-Command nvidia-smi -ErrorAction SilentlyContinue) {
            $smi = Start-Process (Get-Command nvidia-smi).Source -WindowStyle Hidden -PassThru -ArgumentList @(
                '--query-gpu=memory.used,utilization.gpu,utilization.encoder','--format=csv,noheader,nounits','-lms','1000'
            ) -RedirectStandardOutput (Join-Path $profile 'gpu.csv')
        }
        $player = Start-Process $exe -WorkingDirectory (Split-Path $exe) -PassThru -ArgumentList @(
            '--data-dir', ('"' + $profile + '"'), '--no-update-check', '--page','pro','--size','1280x800',
            '--exit-after','19000', ('"' + $source + '"')
        )
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $peakRam = 0L
        $cpuStart = $null
        $cpuEnd = 0.0
        $sampleStart = 0.0
        $sampleEnd = 0.0
        while (!$player.WaitForExit(1000)) {
            if ($clock.Elapsed.TotalSeconds -gt 26) { throw "$case player timed out" }
            $player.Refresh()
            if ($player.HasExited) { break }
            $peakRam = [math]::Max($peakRam, $player.WorkingSet64)
            if ($clock.Elapsed.TotalSeconds -ge 7 -and $clock.Elapsed.TotalSeconds -le 17) {
                try { $cpu = $player.TotalProcessorTime.TotalSeconds } catch { continue }
                if ($null -eq $cpuStart) {
                    $cpuStart = $cpu
                    $sampleStart = $clock.Elapsed.TotalSeconds
                }
                $cpuEnd = $cpu
                $sampleEnd = $clock.Elapsed.TotalSeconds
            }
        }
        $cpuPercent = if ($sampleEnd -gt $sampleStart) {
            [math]::Round(100*($cpuEnd-$cpuStart)/($sampleEnd-$sampleStart)/[Environment]::ProcessorCount,2)
        }
        if ($smi -and !$smi.HasExited) { Stop-Process -Id $smi.Id }
        if (!$listener.WaitForExit(5000)) { Stop-Process -Id $listener.Id }
        if (!(Test-Path $capture)) { throw "No RTMP output for $case. Logs in $profile" }
        $probe = ffprobe -v error -show_streams -show_packets -show_format -of json $capture | ConvertFrom-Json
        $video = @($probe.packets | Where-Object codec_type -eq 'video')
        $audio = @($probe.packets | Where-Object codec_type -eq 'audio')
        $duration = [double]($video[-1].pts_time) - [double]($video[0].pts_time)
        $log = Get-Content $env:VEYRA_LOG_FILE
        [pscustomobject]@{
            Case=$case; DelayMs=$delay; VideoFrames=$video.Count; AudioPackets=$audio.Count
            AppPeakWorkingSetMiB=[math]::Round($peakRam/1MB,1); AppMachineCpuPercent=$cpuPercent
            MeasuredVideoFps=[math]::Round(($video.Count-1)/$duration,2)
            EndAvSkewMs=[math]::Round(1000*([double]($audio[-1].pts_time)-[double]($video[-1].pts_time)),1)
            SubmitFps=@($log | Select-String '\[display-stats\].*presentCalls=(\d+)' | ForEach-Object { [int]$_.Matches[0].Groups[1].Value })
            Stream=@($log | Select-String 'first output age|capacityMiB|live stream closed|ringDrops|device removed' | ForEach-Object Line)
            Capture=$capture
        }
        Start-Sleep -Seconds 2
    }
    ConvertTo-Json -InputObject @($results) -Depth 5 | Set-Content (Join-Path $run 'results.json')
    $results | Format-List
} finally {
    foreach ($process in $player,$listener,$mock,$smi) {
        if ($process -and !$process.HasExited) { Stop-Process -Id $process.Id }
    }
    foreach ($name in $names) { [Environment]::SetEnvironmentVariable($name,$prior[$name],'Process') }
}
