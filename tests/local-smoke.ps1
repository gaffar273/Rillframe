# Exercises local inference against the installed FilmCraft with generated media.
$ErrorActionPreference = 'Stop'
$engine = (Resolve-Path (Join-Path $PSScriptRoot '..\dist\app\cutline-engine.exe')).Path
$qa = Join-Path $env:TEMP ('Cutline-smoke-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $qa | Out-Null
function Request-Engine($request) {
    $lines = $request | ConvertTo-Json -Depth 8 -Compress | & $engine
    foreach ($line in $lines) {
        $result = $line | ConvertFrom-Json
        if ($result.event) { Write-Host $result.event }
        elseif ($result.ok) { return $result.result }
        else { throw $result.error }
    }
    throw 'Engine returned no result'
}
$info = Request-Engine @{cmd='discover'}
$cli = Join-Path (Split-Path $info.filmcraft) 'filmcraft-cli.exe'
$fixture = Join-Path $qa 'Source.fcproj'
$source = Join-Path $qa 'Intro.mp4'
@(
    '{"id":"file.newSequence","params":{"name":"Source","width":320,"height":180,"fps":24}}'
    '{"id":"graphics.newText","params":{"text":"Intro","time":0,"seconds":3,"size":36}}'
) | & $cli --save-as $fixture run - | Out-Null
if ($LASTEXITCODE) { throw 'Fixture generation failed' }
& $cli --project $fixture export $source --format h264 | Out-Null
if ($LASTEXITCODE) { throw 'Fixture render failed' }
$hash = (Get-FileHash -LiteralPath $source).Hash
$session = Join-Path $qa 'Edit'
$null = Request-Engine @{cmd='create';session=$session;name='Smoke edit'}
$null = Request-Engine @{cmd='add';session=$session;paths=@($source)}
$state = Request-Engine @{cmd='run';session=$session;config=@{mode='local';gguf=$info.ggufs[0];server=$info.server};brief='Place the first two seconds of Intro.mp4 at the beginning. Add a timeline marker named Interview at 1 second.'}
if ($state.task -or $state.timeline.duration -ne 2 -or $state.timeline.markers.Count -ne 1 -or $state.timeline.markers[0].text -cne 'Interview' -or $state.timeline.markers[0].at -ne 1 -or !$state.timeline.clips) {
    throw "Timeline differs from the brief. Inspect $session"
}
if ($hash -ne (Get-FileHash -LiteralPath $source).Hash) { throw 'Source bytes changed' }
Write-Host "Verified local model, two-second cut, marker and source bytes. Session at $session"
