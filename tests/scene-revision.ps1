# Real local vision model and FilmCraft, six opaque source names.
param([string]$GGUF, [string]$Server, [switch]$LongTimeline)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$engine = $env:CUTLINE_ENGINE
if (!$engine) { $engine = Join-Path $root 'dist/app/cutline-engine.exe' }
$engine = (Resolve-Path -LiteralPath $engine).Path
$qa = Join-Path $env:TEMP ('Rillframe-scene-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -Type Directory $qa
$session = Join-Path $qa 'Edit'
function Engine($request) {
    $request.session = $session
    $lines = $request | ConvertTo-Json -Compress -Depth 9 | & $engine
    foreach ($line in $lines) {
        $msg = $line | ConvertFrom-Json
        if ($msg.event) { Write-Host $msg.event }
        elseif ($msg.ok) { return $msg.result }
        else { throw $msg.error }
    }
    throw 'Engine returned no result'
}
$info = Engine @{cmd='discover'}
$cli = Join-Path (Split-Path $info.filmcraft) 'filmcraft-cli.exe'
if (!$GGUF) { $GGUF = $info.ggufs[0] }
if (!$Server) { $Server = $info.server }
$config = @{mode='local';server=$Server;gguf=$GGUF;analyzeFootage=$true}
$labels = @('ARRIVAL','GARDEN','WINDOW','ANSWER','LETTER','DEPARTURE')
$paths = for ($i=0; $i -lt $labels.Count; $i++) {
    $project = Join-Path $qa ("title-$i.fcproj")
    $source = Join-Path $qa ("C00$i.mp4")
    @(
        @{id='file.newSequence';params=@{name='Slate';width=640;height=360;fps=24}}
        @{id='graphics.newText';params=@{text=$labels[$i];time=0;seconds=4;size=78}}
    ) | ForEach-Object { $_ | ConvertTo-Json -Compress -Depth 5 } | & $cli --save-as $project run - | Out-Null
    if ($LASTEXITCODE) { throw 'Cannot create source' }
    & $cli --project $project export $source --format h264 | Out-Null
    if ($LASTEXITCODE) { throw 'Cannot render source' }
    $source
}
$duration = if ($LongTimeline) {14400} else {12}
$anchor = $duration - 7
$movedAt = $duration - 4
if ($LongTimeline) {
    $native = Join-Path $qa 'Long timeline.fcproj'
    $pool = Join-Path $qa 'Bin.fcproj'
    @(
        @{id='file.newSequence';params=@{name='Four hours';width=640;height=360;fps=24}}
        @{id='file.import';params=@{paths=@($paths[0..3])}}
    ) | ForEach-Object { $_ | ConvertTo-Json -Compress -Depth 5 } | & $cli --save-as $pool run - | Out-Null
    if ($LASTEXITCODE) { throw 'Failed to import long timeline fixture' }
    $inventory = & $cli --compact --project $pool inspect project | ConvertFrom-Json
    $ids = @($inventory.root.children | Where-Object type -eq 'Movie' | ForEach-Object item)
    if ($ids.Count -ne 4) {throw 'Expected four movie sources'}
    # Seed native track items once, then repeat them in the synthetic fixture.
    # Building thousands of fixture placements through FilmCraft's interactive
    # undo stack would benchmark undo snapshots instead of the editing workflow.
    @{id='timeline.place';params=@{items=$ids;frame=0;track='V1';audioTrack='A1'}} |
        ConvertTo-Json -Compress -Depth 5 | & $cli --project $pool --save-as $native run - | Out-Null
    if ($LASTEXITCODE) { throw 'Cannot seed timeline fixture' }
    $fixture = Get-Content -LiteralPath $native -Raw | ConvertFrom-Json
    $seq = $fixture.project.items.([string]$fixture.view.active_sequence).kind.Sequence
    $startId = [int]$fixture.project.next_id
    foreach ($track in @($seq.video_tracks[0],$seq.audio_tracks[0])) {
        $templates = @($track.items)
        if ($templates.Count -ne 4) {throw 'Expected four linked placements per track'}
        $track.items = @(for ($i=0;$i -lt 3600;$i++) {
            $copy = $templates[$i % 4].PSObject.Copy()
            $copy.start = [long]$i * [long]$copy.duration
            $copy.link = $startId + 3*$i
            $copy.id = $copy.link + $(if ($track.kind -eq 'Video') {1} else {2})
            $copy
        })
    }
    $fixture.project.next_id = $startId+10800
    [IO.File]::WriteAllText($native, ($fixture | ConvertTo-Json -Depth 45 -Compress))
    $null = Engine @{cmd='create';name='Four hours';existing=$native}
} else {
    $null = Engine @{cmd='create';name='Revision proof'}
    $r = Engine @{cmd='add';paths=@($paths[0..3])}
    $null = Engine @{cmd='edit';action=@{op='format';width=640;height=360;fps=24}}
    $id = $r.timeline.media[0].id
    foreach ($at in @(0,4,8)) {
        $null = Engine @{cmd='edit';action=@{op='place';item=$id;at=$at;duration=4}}
    }
}
$r = Engine @{cmd='add';paths=@($paths[4..5])}
$selected = ($r.timeline.clips | Where-Object { $_.track -eq 'V1' -and $_.start -eq ($anchor-1) }).id
$wanted = ($r.timeline.media | Where-Object { $_.name -eq 'C004.mp4' }).id
$base = $r.head
$audio = @($r.timeline.clips | Where-Object { $_.track -eq 'A1' })
if (!$audio.Count) { throw 'Fixture is missing its linked audio' }
$brief = 'Place a one-second picture-only cutaway showing the word LETTER here at the playhead. Preserve the underlying sound and sequence length.'
$r = Engine @{cmd='run';plan_only=$true;brief=$brief;config=$config;focus=@{at=$anchor;clip=$selected;revision=$base}}
if ($r.head -ne $base -or $r.task.operations -notcontains 'cutaway') { throw "Unexpected plan at $qa" }
$preview = Engine @{cmd='preview_plan';config=$config}
if (!(Test-Path -LiteralPath $preview.path) -or (Engine @{cmd='status'}).head -ne $base) { throw 'Preview modified the saved project or has no playable file' }
$r = Engine @{cmd='accept_plan';preview=$preview.preview}
$shot = @($r.timeline.clips | Where-Object { $_.track -ne 'V1' -and $_.track.StartsWith('V') })
if ($shot.Count -ne 1 -or $shot[0].item -ne $wanted -or $shot[0].start -ne $anchor -or $shot[0].end -ne ($anchor+1)) { throw "Wrong source, occurrence or range at $qa" }
$afterAudio = @($r.timeline.clips | Where-Object { $_.track -eq 'A1' })
if (($audio | ConvertTo-Json -Depth 12) -ne ($afterAudio | ConvertTo-Json -Depth 12) -or $r.timeline.duration -ne $duration -or $r.head -ne $base+1) { throw 'Underlying audio or approved cut changed' }
$originalRevision = $r.head
$occurrence = $shot[0].id
$null = Engine @{cmd='edit';action=@{op='grade';clip=$occurrence;controls=@{contrast=14.0}}}
$r = Engine @{cmd='edit';action=@{op='move';clip=$occurrence;at=$movedAt;track=$shot[0].track}}
$beforeSwap = ($r.timeline.clips | Where-Object { $_.id -eq $occurrence })
$nextItem = ($r.timeline.media | Where-Object { $_.name -eq 'C002.mp4' }).id
$brief = 'Swap the picture in this selected cutaway for the source showing the word WINDOW, starting one second into that source. Keep the timing, effects, sound, and ending.'
$r = Engine @{cmd='run';plan_only=$true;brief=$brief;config=$config;focus=@{at=($movedAt+0.5);clip=$occurrence;revision=$r.head}}
if ($r.task.operations -notcontains 'replace_picture') { throw 'The revision plan did not target the existing occurrence' }
$preview = Engine @{cmd='preview_plan';config=$config}
$r = Engine @{cmd='accept_plan';preview=$preview.preview}
$swap = ($r.timeline.clips | Where-Object { $_.id -eq $occurrence })
if ($swap.item -ne $nextItem -or $swap.sourceIn -ne 1 -or $swap.start -ne $movedAt -or $swap.end -ne ($movedAt+1) -or
    ($swap.effects | ConvertTo-Json -Depth 12) -ne ($beforeSwap.effects | ConvertTo-Json -Depth 12) -or
    $r.timeline.duration -ne $duration -or ($audio | ConvertTo-Json -Depth 12) -ne (($r.timeline.clips | Where-Object { $_.track -eq 'A1' }) | ConvertTo-Json -Depth 12)) { throw "Retake failed at $qa" }
$null = Engine @{cmd='restore';index=$originalRevision}
$null = Engine @{cmd='restore';index=$base}
Write-Host "Verified six-source selection, preview, retake and recovery on a $duration-second timeline at $qa"
