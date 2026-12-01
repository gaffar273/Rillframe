param([Parameter(Mandatory=$true)][string]$FFmpeg)
$ErrorActionPreference='Stop'
$root=Split-Path $PSScriptRoot
$engine=Join-Path $root 'dist\app\cutline-engine.exe'
$qa=Join-Path $env:TEMP ('Cutline-hour-'+[guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $qa|Out-Null
$session=Join-Path $qa 'Session'
function Invoke-EditEngine($argsObject) {
    $argsObject.session=$session
    $json=$argsObject|ConvertTo-Json -Depth 8 -Compress
    $r=$json|& $engine|ConvertFrom-Json
    if (!$r.ok){throw $r.error}
    return $r.result
}
$fixture=Join-Path $qa 'base.mp4'
$source=Join-Path $qa 'Hour source.mp4'
& $FFmpeg -v error -i (Join-Path $root 'desktop\Sample\Sintel.mp4') -ss 12 -t 8 -vf 'scale=320:180,fps=12' -c:v libx264 -g 12 -c:a aac -ar 48000 $fixture
if ($LASTEXITCODE){throw 'Cannot prepare fixture'}
& $FFmpeg -v error -stream_loop -1 -i $fixture -t 3600 -map 0:v -map 0:a -c copy $source
if ($LASTEXITCODE){throw 'Cannot prepare hour-long source'}
$hash=(Get-FileHash $source).Hash
$null=Invoke-EditEngine @{cmd='create';name='Hour sequence'}
$r=Invoke-EditEngine @{cmd='add';paths=@($source)}
$null=Invoke-EditEngine @{cmd='edit';action=@{op='format';width=320;height=180;fps=12}}
$item=$r.timeline.media[0].id
$r=Invoke-EditEngine @{cmd='edit';action=@{op='place';item=$item;at=0;duration=3600}}
$null=Invoke-EditEngine @{cmd='edit';action=@{op='split';at=3590}}
$r=Invoke-EditEngine @{cmd='status'}
$c=($r.timeline.clips|Where-Object {$_.track -eq 'V1' -and $_.start -eq 3590}).id
$audio=($r.timeline.clips|Where-Object {$_.track -eq 'A1' -and $_.start -eq 3590}).id
$original=Invoke-EditEngine @{cmd='preview';seconds=3594}
$null=Invoke-EditEngine @{cmd='edit';action=@{op='grade';clip=$c;controls=@{exposure=1.1;temperature=20;contrast=15.0}}}
$null=Invoke-EditEngine @{cmd='edit';action=@{op='effect';clip=$c;effect='gaussian_blur';parameter='blurriness';value=9}}
$null=Invoke-EditEngine @{cmd='edit';action=@{op='gain';clip=$audio;db=-4}}
$graded=Invoke-EditEngine @{cmd='preview';seconds=3594}
if ((Get-FileHash $original.path).Hash -eq (Get-FileHash $graded.path).Hash) {throw 'Rendered grade did not change the frame'}
$r=Invoke-EditEngine @{cmd='status'}
if ($r.timeline.duration -ne 3600){throw 'Sequence duration is incorrect'}
"Hour sequence verified. Rendering 43,200 frames in FilmCraft. QA folder $qa"
$clock=[Diagnostics.Stopwatch]::StartNew()
$out=Invoke-EditEngine @{cmd='export'}
$info=Invoke-EditEngine @{cmd='discover'}
$probe=& (Join-Path (Split-Path $info.filmcraft) 'filmcraft-cli.exe') probe $out.path | ConvertFrom-Json
if ([Math]::Abs(($probe.duration/254016000000)-3600) -gt 0.12 -or !$probe.audio_streams -or (Get-FileHash $source).Hash -ne $hash){throw 'Final media verification failed'}
[pscustomobject]@{seconds=$probe.duration/254016000000;width=$probe.video.width;height=$probe.video.height;elapsed_seconds=$clock.Elapsed.TotalSeconds;file=$out.path}|ConvertTo-Json
