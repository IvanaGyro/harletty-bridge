<#
.SYNOPSIS
  Phase 6, test 3': a blind, level-matched preference test between the stream's
  own 7.1 mix and the engine's render of the Atmos stream
  (docs/plan-media-foundation-decoder.md, "Still to measure").

.DESCRIPTION
  Conditions, all through the installed decoder and the default render endpoint:
    R  presentation 2 at 7.1    (the reference)
    A  presentation 3 at 7.1
    B  presentation 3 at 7.1.4
  1. Calibration: each condition's passage is played with `--measure`, which
     records a WASAPI loopback of what reaches the headphones. A and B get a
     `render.master_gain` that puts their level within -ToleranceDb of R's.
  2. Two blind pair tests, R against A and R against B, -PerPassage trials per
     passage each. The two are played in random order and you say which you
     would rather listen to. Nothing is revealed until the end.

  With -Identify, step 2 is an ABX test instead: can you tell the reference
  from the other condition at all, once their levels match? Version A (the
  reference) and version B (the other condition) are played once at the
  start, for each passage; then each trial plays only X, which is A or B at
  random, and you say which X was (or replay X, or hear A and B again).
  -Pairs picks the other condition(s): A alone by default.
  -Reference picks version A:
    S  the Atmos objects played through Windows Spatial Sound by the probe
       (--spatial), rendered by the spatial format set in Windows: Windows
       Sonic for Headphones or Dolby Atmos for Headphones must be on. The
       default with -Identify.
    R  presentation 2 at 7.1, as above.

  Needs: the decoder installed, a PowerShell with write access to
  %LOCALAPPDATA%\harletty\mf, a probe built with --measure, and nothing else
  playing sound. Your own mf.yaml / mf-config.yaml in that folder are put back
  at the end.

.EXAMPLE
  .\blind-test-3prime.ps1 -Probe C:\tools\mf-player-probe.exe -File 'C:\Users\me\Downloads\Atmos.mkv'

.EXAMPLE
  .\blind-test-3prime.ps1 -Identify -Probe C:\tools\mf-player-probe.exe -File 'C:\Users\me\Downloads\Atmos.mkv'

  Windows Spatial Sound (version A) against the engine's 7.1 (version B), with
  Windows Sonic for Headphones or Dolby Atmos for Headphones on.

.EXAMPLE
  .\blind-test-3prime.ps1 -Identify -Reference R -Probe C:\tools\mf-player-probe.exe -File 'C:\Users\me\Downloads\Atmos.mkv'

  Presentation 2 (version A) against the engine's 7.1 (version B).
#>
param(
    [Parameter(Mandatory)][string]$Probe,
    [Parameter(Mandatory)][string]$File,
    [int[]]$Passages = @(315, 555),
    [int]$Seconds = 10,
    [int]$PerPassage = 6,
    [double]$ToleranceDb = 0.5,
    [switch]$Identify,
    [ValidateSet('A', 'B')][string[]]$Pairs,
    [ValidateSet('R', 'S')][string]$Reference
)
if (-not $Pairs) { $Pairs = if ($Identify) { @('A') } else { @('A', 'B') } }
if (-not $Reference) { $Reference = if ($Identify) { 'S' } else { 'R' } }
if ($Reference -eq 'S' -and -not $Identify) { throw '-Reference S is for -Identify only.' }
$ErrorActionPreference = 'Stop'

$dir = Join-Path $env:LOCALAPPDATA 'harletty\mf'
$yaml = Join-Path $dir 'mf.yaml'
$cfg = Join-Path $dir 'mf-config.yaml'
$log = Join-Path $dir 'harletty-mf.log'
New-Item -ItemType Directory -Force $dir | Out-Null

$conditions = @{
    R = @{ Pres = 2; Mask = '0x63F';   Channels = 8 }
    A = @{ Pres = 3; Mask = '0x63F';   Channels = 8 }
    B = @{ Pres = 3; Mask = '0x2D63F'; Channels = 12 }
    # Not through the decoder: the probe decodes the objects itself and plays
    # them through Windows Spatial Sound.
    S = @{ Spatial = $true }
}

function Set-Condition([string]$name, [double]$gain) {
    $c = $conditions[$name]
    if ($c.Spatial) { return }
    Set-Content $yaml @('log_level: debug', "speaker_mask: $($c.Mask)")
    Set-Content $cfg @('render:', '  osc: false', "  presentation: $($c.Pres)",
        ('  master_gain: ' + $gain.ToString('0.0', [Globalization.CultureInfo]::InvariantCulture)))
}

function Invoke-Probe([string]$name, [int]$passage, [switch]$Measure) {
    Remove-Item $log -ErrorAction SilentlyContinue
    # Built up, not returned from an `if`: a one-element array returned from
    # an `if` comes back as a plain string, and splatting that passes nothing.
    $probeArgs = [System.Collections.Generic.List[string]]::new()
    $probeArgs.AddRange([string[]]@($File, '--start', "$passage", '--for', "$Seconds"))
    if ($Measure) { $probeArgs.Add('--measure') }
    if ($conditions[$name].Spatial) { $probeArgs.Add('--spatial') }
    $out = & $Probe $probeArgs.ToArray() 2>&1
    Start-Sleep -Milliseconds 500
    return ($out | Out-String)
}

function Get-Level([string]$name, [double]$gain, [int]$passage) {
    Set-Condition $name $gain
    $out = Invoke-Probe $name $passage -Measure
    if ($out -match 'spatial: failed: (.*)') { throw "Windows Spatial Sound: $($Matches[1])" }
    if ($out -match 'MediaFailed') { throw "The probe could not play the file:`n$out" }
    if ($out -match 'position after \d+ s: (\d+(\.\d+)?)s' -and [double]::Parse($Matches[1], [Globalization.CultureInfo]::InvariantCulture) -lt $passage) {
        throw "The file ended at $($Matches[1]) s, before the passage at $passage s. Use a longer file, or other -Passages."
    }
    if (-not $conditions[$name].Spatial -and (Get-Played).Channels -eq 0) {
        throw "The decoder log shows no harletty output: harletty did not decode this file. Use a TrueHD Atmos file (E-AC-3 / DD+ is decoded by Windows' own decoder)."
    }
    if ($out -match 'loopback: total (-?\d+(\.\d+)?) dBFS.*?(\d+) of (\d+) blocks above') {
        if ([int]$Matches[3] -eq 0) { throw "The capture heard no sound (0 usable blocks):`n$out" }
        return [double]::Parse($Matches[1], [Globalization.CultureInfo]::InvariantCulture)
    }
    throw "No loopback level in the probe's output:`n$out"
}

function Get-Played {
    $text = if (Test-Path $log) { Get-Content $log } else { @() }
    $outLine = $text | Where-Object { $_ -match 'output: (\d+) channels' } | Select-Object -Last 1
    $presLine = $text | Where-Object { $_ -match 'presentation' } | Select-Object -Last 1
    [pscustomobject]@{ Channels = if ($outLine -match 'output: (\d+) channels') { [int]$Matches[1] } else { 0 }; Presentation = $presLine }
}

# Whether the last play of `name` played what it should: the decoder's channel
# count from its log, or the probe's Spatial Sound report.
function Test-Played([string]$name, [string]$out) {
    if ($conditions[$name].Spatial) { return [bool]($out -match 'spatial: played') }
    return (Get-Played).Channels -eq $conditions[$name].Channels
}

function Get-PValue([int]$k, [int]$n) {   # one-sided, p = 0.5
    $sum = 0.0
    for ($i = $k; $i -le $n; $i++) {
        $c = 1.0; for ($j = 1; $j -le $i; $j++) { $c = $c * ($n - $i + $j) / $j }
        $sum += $c
    }
    return $sum / [math]::Pow(2, $n)
}

# Keep what was there.
$backups = @{}
foreach ($f in $yaml, $cfg) { if (Test-Path $f) { $backups[$f] = [IO.File]::ReadAllBytes($f) } }
$oldLog = $env:HARLETTY_LOG
$env:HARLETTY_LOG = 'debug'
try {
    # --- 1. calibration ---------------------------------------------------
    Write-Host 'Calibrating levels. Close every other program that makes sound.'
    Read-Host 'Put the headphones on at your usual volume. Press Enter'
    $gain = @{}
    $calibration = @()
    foreach ($p in $Passages) {
        $ref = Get-Level $Reference 0 $p
        foreach ($name in $Pairs) {
            $g = 0.0
            $level = $null
            for ($try = 1; $try -le 4; $try++) {
                $level = Get-Level $name $g $p
                $diff = $ref - $level
                if ([math]::Abs($diff) -le $ToleranceDb) { break }
                $g = [math]::Round($g + $diff, 1)
            }
            if ([math]::Abs($ref - $level) -gt $ToleranceDb) {
                throw "Could not match $name to $Reference at $p s within $ToleranceDb dB ($Reference $ref, $name $level). Is another program playing?"
            }
            $gain["$name/$p"] = $g
            $calibration += [pscustomobject]@{ Passage = $p; Condition = $name; GainDb = $g; LevelDb = $level; ReferenceDb = $ref }
        }
        $gain["$Reference/$p"] = 0.0
    }
    $calibration | Format-Table -AutoSize | Out-String | Write-Host

    # --- 2. the blind trials ----------------------------------------------
    if ($Identify) {
        # ABX: A is the reference, B the other condition, each heard once at
        # the start; then each trial plays only X, one of them at random.
        function Play([string]$name, [int]$passage) {
            Set-Condition $name $gain["$name/$passage"]
            $out = Invoke-Probe $name $passage
            if ($out -match 'spatial: failed: (.*)') { throw "Windows Spatial Sound: $($Matches[1])" }
            return (Test-Played $name $out)
        }
        function Play-AB([string]$pair, [int]$passage) {
            foreach ($step in @(@('A', $Reference), @('B', $pair))) {
                Read-Host "Passage at $passage s. Press Enter to hear $($step[0])"
                if (-not (Play $step[1] $passage)) { throw "$($step[0]) did not play as it should ($($step[1])). Check the decoder log." }
            }
        }
        Read-Host 'Calibration done. First you hear version A and version B of each passage; then each trial plays only X, which is A or B. Press Enter'
        foreach ($pair in $Pairs) { foreach ($p in $Passages) { Play-AB $pair $p } }
        $specs = foreach ($pair in $Pairs) { foreach ($p in $Passages) { 1..$PerPassage | ForEach-Object { [pscustomobject]@{ Pair = $pair; Passage = $p } } } }
        $specs = $specs | Sort-Object { Get-Random }
        $results = @()
        $n = 0
        foreach ($spec in $specs) {
            $n++
            $x = if ((Get-Random -Maximum 2) -eq 0) { 'a' } else { 'b' }
            $versions = @{ a = $Reference; b = $spec.Pair }
            $answer = 'x'
            while ($answer -in 'x', 'p') {
                if ($answer -eq 'p') { Play-AB $spec.Pair $spec.Passage }
                Read-Host "Trial $n of $($specs.Count) (passage at $($spec.Passage) s). Press Enter to hear X"
                # A play that did not do what it should is heard again, not counted.
                $tries = 1
                while (-not (Play $versions[$x] $spec.Passage)) {
                    if (++$tries -gt 3) { throw "X ($($versions[$x])) did not play as it should, three times. Check the decoder log." }
                    Write-Warning 'X did not play as it should. It will be played again.'
                }
                do {
                    $answer = (Read-Host 'Was X  a = A   b = B   x = hear X again   p = hear A and B again').Trim().ToLower()
                } until ($answer -in 'a', 'b', 'x', 'p')
            }
            $results += [pscustomobject]@{
                Trial = $n; Pair = "$Reference vs $($spec.Pair)"; Passage = $spec.Passage
                X = $versions[$x]; Answer = $versions[$answer]; Correct = ($answer -eq $x)
            }
        }
    }
    else {
        $specs = foreach ($pair in $Pairs) { foreach ($p in $Passages) { 1..$PerPassage | ForEach-Object { [pscustomobject]@{ Pair = $pair; Passage = $p } } } }
        $specs = $specs | Sort-Object { Get-Random }
        $results = @()
        $n = 0
        Read-Host 'Calibration done. The test starts now: for each trial you hear two versions of the same passage. Press Enter'
        foreach ($spec in $specs) {
            $n++
            $first, $second = if ((Get-Random -Maximum 2) -eq 0) { 'R', $spec.Pair } else { $spec.Pair, 'R' }
            $answer = 'r'
            while ($answer -eq 'r') {
                Read-Host "Trial $n of $($specs.Count). Press Enter to hear the first version"
                Set-Condition $first $gain["$first/$($spec.Passage)"]
                Invoke-Probe $first $spec.Passage | Out-Null
                $playedFirst = Get-Played
                Start-Sleep -Milliseconds 500
                Set-Condition $second $gain["$second/$($spec.Passage)"]
                Invoke-Probe $second $spec.Passage | Out-Null
                $playedSecond = Get-Played
                do {
                    $answer = (Read-Host 'Which would you rather listen to?  1 = first   2 = second   r = replay both').Trim().ToLower()
                } until ($answer -in '1', '2', 'r')
                # A trial that did not play the intended conditions is heard again, not counted.
                $okChannels = ($playedFirst.Channels -eq $conditions[$first].Channels) -and ($playedSecond.Channels -eq $conditions[$second].Channels)
                if (-not $okChannels -and $answer -ne 'r') {
                    Write-Warning 'The decoder log did not show the expected channel count for this trial. It will be played again.'
                    $answer = 'r'
                }
            }
            $chosen = if ($answer -eq '1') { $first } else { $second }
            $results += [pscustomobject]@{
                Trial = $n; Pair = "R vs $($spec.Pair)"; Passage = $spec.Passage; First = $first; Second = $second
                Preferred = $chosen; ChannelsAsExpected = $okChannels
                FirstLog = $playedFirst.Presentation; SecondLog = $playedSecond.Presentation
            }
        }
    }
}
finally {
    foreach ($f in $yaml, $cfg) {
        if ($backups.ContainsKey($f)) { [IO.File]::WriteAllBytes($f, $backups[$f]) } else { Remove-Item $f -ErrorAction SilentlyContinue }
    }
    $env:HARLETTY_LOG = $oldLog
}

# --- 3. results ---------------------------------------------------------
$calibration | Format-Table -AutoSize
if ($Identify) {
    $results | Format-Table Trial, Pair, Passage, X, Answer, Correct -AutoSize
    foreach ($pair in $Pairs) {
        $trials = @($results | Where-Object { $_.Pair -eq "$Reference vs $pair" })
        $right = @($trials | Where-Object { $_.Correct }).Count
        '{0}: X identified in {1} of {2} trials (one-sided p = {3:N3}; by guessing, half)' -f "$Reference vs $pair", $right, $trials.Count, (Get-PValue $right $trials.Count)
    }
    return
}
$results | Format-Table Trial, Pair, Passage, First, Second, Preferred, ChannelsAsExpected -AutoSize
foreach ($pair in $Pairs) {
    $trials = @($results | Where-Object { $_.Pair -eq "R vs $pair" })
    $wins = @($trials | Where-Object { $_.Preferred -eq $pair }).Count
    '{0}: preferred over R in {1} of {2} trials (one-sided p = {3:N3})' -f $pair, $wins, $trials.Count, (Get-PValue $wins $trials.Count)
}
'Trials whose decoder log did not show the expected channel count: {0}' -f @($results | Where-Object { -not $_.ChannelsAsExpected }).Count
'The plan keeps object rendering if A or B is preferred in 10 or more of 12 trials.'
