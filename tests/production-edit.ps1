# Exercise real media through the Rillframe engine. Runs in a new isolated project.
param(
    [Parameter(Mandatory=$true)][string[]]$Sources,
    [Parameter(Mandatory=$true)][string]$Phrase,
    [Parameter(Mandatory=$true)][string]$Bed,
    [string]$Session,
    [switch]$ExportProxy
)
$ErrorActionPreference='Stop'
$engine = $env:CUTLINE_ENGINE
if (!$engine) { $engine = Join-Path $PSScriptRoot '..\dist\app\cutline-engine.exe' }
$engine = (Resolve-Path -LiteralPath $engine).Path
if (!$Session) {$Session=Join-Path $env:TEMP ('Rillframe-production-edit-'+[guid]::NewGuid().ToString('N'))}
if (Test-Path -LiteralPath $Session) {throw 'Use a fresh QA session directory'}
function Invoke-Engine($request) {
    $request.session=$Session
    $message=$request | ConvertTo-Json -Depth 12 -Compress | & $engine | Select-Object -Last 1 | ConvertFrom-Json
    if (!$message.ok) {throw $message.error}
    $message.result
}
function Edit($action) {Invoke-Engine @{cmd='edit';action=$action}}
$paths=@($Sources|ForEach-Object {(Resolve-Path -LiteralPath $_).Path})
$bedPath=(Resolve-Path -LiteralPath $Bed).Path
$hashes=@($paths|ForEach-Object {(Get-FileHash -LiteralPath $_).Hash})
if (($hashes|Sort-Object -Unique).Count -ne $paths.Count -or $paths.Count -lt 2) {throw 'Supply at least two distinct source recordings'}
$null=Invoke-Engine @{cmd='create';name='Production workflow'}
$null=Edit @{op='format';width=640;height=360;fps=24}
$state=Invoke-Engine @{cmd='add';paths=@(($paths+@($bedPath))|Select-Object -Unique)}
$start=0.
foreach ($path in $paths) {
    $item=@($state.timeline.media|Where-Object name -eq ([IO.Path]::GetFileName($path)))
    if($item.Count -ne 1){throw 'Use unique filenames in the test fixture'}
    $length=[math]::Floor($item[0].duration*24)/24
    $state=Edit @{op='place';item=$item[0].id;source=0;duration=$length;at=$start;track='V1'}
    $start=$state.timeline.duration
}
$base=$state.head
$duration=$state.timeline.duration
Write-Host "Assembled $($paths.Count) distinct recordings, $duration seconds"
$quotes=Invoke-Engine @{cmd='find_dialogue';phrase=$Phrase;subtitles=$true}
$match=@($quotes.matches)[0]
if (!$match -or $match.end -le $match.start) {throw 'The known spoken phrase was not located'}
$quote=Edit @{op='place';item=$match.item;source=$match.start;duration=($match.end-$match.start);at=$duration;track='V1'}
$placed=$quote.timeline.clips|Where-Object {$_.track -eq 'V1' -and $_.start -ge ($duration-0.05)}|Select-Object -Last 1
if ($placed.item -ne $match.item -or [math]::Abs($placed.sourceIn-$match.start) -gt 0.045) {throw 'Wrong quote placement'}
$state=Invoke-Engine @{cmd='restore';index=$base}
$bedItem=$state.timeline.media|Where-Object name -eq ([IO.Path]::GetFileName($bedPath))
$at=[math]::Floor(($duration-12)*24)/24
$t=$at+3
$meterOnly=Invoke-Engine @{cmd='measure_mix';at=$t;duration=1}
$state=Edit @{op='place_audio';item=$bedItem.id;source=1;at=$at;duration=8;track='A2'}
$meterBoth=Invoke-Engine @{cmd='measure_mix';at=$t;duration=1}
$state=Edit @{op='track_level';track='A2';db=-4}
$meterTrack=Invoke-Engine @{cmd='measure_mix';at=$t;duration=1}
$tail=Invoke-Engine @{cmd='measure_mix';at=($at+6.5);duration=1}
$state=Edit @{op='duck_track';track='A2';at=($at+1);duration=5;fade=0.25;reduction_db=15}
$meterDuck=Invoke-Engine @{cmd='measure_mix';at=$t;duration=1}
$restored=Invoke-Engine @{cmd='measure_mix';at=($at+6.5);duration=1}
if ([math]::Abs($tail.rmsDbfs-$restored.rmsDbfs) -gt 0.01){throw 'Bed level did not return after the duck'}
if ($null -eq $meterBoth.rmsDbfs -or [math]::Abs($meterBoth.rmsDbfs-$meterOnly.rmsDbfs) -lt 0.001 -or
    [math]::Abs($meterBoth.rmsDbfs-$meterTrack.rmsDbfs) -lt 0.001 -or
    [math]::Abs($meterDuck.rmsDbfs-$meterTrack.rmsDbfs) -lt 0.001) {throw 'Rendered audio does not confirm the bed, fader and duck'}
$target=@($state.timeline.clips|Where-Object track -eq V1)[-1]
$ref=6.
$targetTime=$target.start+[math]::Min(9.,($target.end-$target.start)/2)
$before=Invoke-Engine @{cmd='compare_frames';at=$targetTime;reference=$ref}
$state=Edit @{op='match_color';clip=$target.id;at=$targetTime;reference=$ref}
$after=Invoke-Engine @{cmd='compare_frames';at=$targetTime;reference=$ref}
if ([math]::Abs($before.rgbDistance-$after.rgbDistance) -lt 0.000001) {throw 'Reference match did not change the rendered RGB distributions'}
$reopened=Invoke-Engine @{cmd='status'}
if ($reopened.timeline.duration -ne $duration -or $reopened.head -ne $state.head) {throw 'Reopened cut differs'}
if ($ExportProxy) {
    $tools=Invoke-Engine @{cmd='discover'}
    $cli=Join-Path (Split-Path $tools.filmcraft) 'filmcraft-cli.exe'
    $proxy=Join-Path $Session 'review.mp4'
    $settings=@{frameSize=@(320,180);frameRate=@{num=6;den=1}}|ConvertTo-Json -Compress
    & $cli --project $state.file export $proxy --format h264 --settings $settings | Out-Null
    if ($LASTEXITCODE){throw 'Full proxy export failed'}
    $probe=& $cli --compact probe $proxy|ConvertFrom-Json
    if (!$probe.audio_streams -or $probe.video.width -ne 320 -or $probe.video.height -ne 180 -or
        $probe.video.frame_rate.num/$probe.video.frame_rate.den -ne 6 -or
        [math]::Abs($probe.duration/254016000000-$duration) -gt 0.3){throw 'Export picture, duration or audio stream differs'}
}
for($i=0;$i -lt $paths.Count;$i++){if((Get-FileHash -LiteralPath $paths[$i]).Hash -ne $hashes[$i]){throw 'Original source changed'}}
[pscustomobject]@{session=$Session;seconds=$duration;sourceCount=$paths.Count;quoteStart=$match.start;quoteEnd=$match.end;dialogueOnly=$meterOnly.rmsDbfs;withBed=$meterBoth.rmsDbfs;trackFader=$meterTrack.rmsDbfs;ducked=$meterDuck.rmsDbfs;colorBefore=$before.rgbDistance;colorAfter=$after.rgbDistance;exported=[bool]$ExportProxy}|ConvertTo-Json
