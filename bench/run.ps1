# Times Shoko against NanaZip (7z on PATH) on fixed test sets.
# Never touches Defender settings. To measure without it, exclude -Root yourself and run again.
param(
    [string]$Root = (Join-Path $PSScriptRoot 'data'),
    [string]$Shoko = (Join-Path $PSScriptRoot '..\target\release\shoko.exe'),
    [double]$Scale = 1.0,
    [string[]]$Sets = @('single', 'media', 'small'),
    [switch]$Keep
)
$ErrorActionPreference = 'Stop'
$Shoko = (Resolve-Path $Shoko).Path
New-Item -ItemType Directory -Force $Root | Out-Null
$Root = (Resolve-Path $Root).Path

# Repeatable data: fixed seeds. "Text" is word salad that compresses roughly like logs or source code.
function New-TestFile([string]$Path, [long]$Size, [Random]$Rng, [double]$Text) {
    $noise = [byte[]]::new(1MB)
    $f = [IO.File]::Create($Path)
    try {
        while ($Size -gt 0) {
            # 200 text blocks used in rotation: repeats are 200 MB+ apart, beyond the window of every tool here.
            if ($Rng.NextDouble() -lt $Text) { $block = Get-TextBlock ($script:TextUsed++ % 200) }
            else { $block = $noise; $Rng.NextBytes($block) }
            $n = [int][Math]::Min($Size, $block.Length)
            $f.Write($block, 0, $n); $Size -= $n
        }
    } finally { $f.Dispose() }
}

$seed = [Random]::new(1)
$Words = 1..20000 | ForEach-Object { -join (1..$seed.Next(2, 11) | ForEach-Object { [char](97 + $seed.Next(26)) }) }

$TextBlocks = @{}
$TextUsed = 0
function Get-TextBlock([int]$Index) {
    if (-not $TextBlocks.ContainsKey($Index)) {
        $sb = [Text.StringBuilder]::new(1MB + 64)
        while ($sb.Length -lt 1MB) { [void]$sb.Append($Words[$seed.Next($Words.Length)]).Append(' ') }
        $TextBlocks[$Index] = [Text.Encoding]::ASCII.GetBytes($sb.ToString(0, 1MB))
    }
    , $TextBlocks[$Index]
}

function New-TestSet([string]$Name) {
    $dir = Join-Path $Root $Name
    if (Test-Path (Join-Path $Root "$Name.ready")) { return $dir }
    Write-Host "Generating $Name..."
    New-Item -ItemType Directory -Force $dir | Out-Null
    $rng = [Random]::new(42)
    switch ($Name) {
        'single' { New-TestFile "$dir\disk.img" ([long](10GB * $Scale)) $rng 0.5 }
        'media' { foreach ($i in 1..([int](400 * $Scale))) { New-TestFile "$dir\clip$i.mp4" ($rng.Next(5MB, 45MB)) $rng 0 } }
        'small' {
            $pool = [byte[]][Text.Encoding]::ASCII.GetBytes((1..400000 | ForEach-Object { $Words[$rng.Next($Words.Length)] }) -join ' ')
            foreach ($i in 0..([int](100000 * $Scale) - 1)) {
                $sub = "$dir\d$([Math]::Floor($i / 500))"
                if ($i % 500 -eq 0) { New-Item -ItemType Directory -Force $sub | Out-Null }
                $n = $rng.Next(100, 20000)
                $s = [IO.File]::Create("$sub\f$i.txt"); $s.Write($pool, $rng.Next($pool.Length - $n), $n); $s.Dispose()
            }
        }
    }
    New-Item "$Root\$Name.ready" | Out-Null
    $dir
}

function Measure-Tool([string]$Exe, [string[]]$Arguments) {
    $w = [Diagnostics.Stopwatch]::StartNew()
    & $Exe @Arguments | Out-Null
    $w.Stop()
    if ($LASTEXITCODE -ne 0) { throw "$Exe $Arguments failed with $LASTEXITCODE" }
    $w.Elapsed.TotalSeconds
}

$results = foreach ($set in $Sets) {
    $dir = New-TestSet $set
    $bytes = (Get-ChildItem $dir -Recurse -File | Measure-Object Length -Sum).Sum
    # Read everything once so every tool starts with the same warm file cache.
    Get-ChildItem $dir -Recurse -File | ForEach-Object { $s = $_.OpenRead(); $s.CopyTo([IO.Stream]::Null, 4MB); $s.Dispose() }
    $runs = @(
        @{ Tool = 'Shoko zip'; File = 'a.zip'; Exe = $Shoko; Make = @('zip', '--quiet'); Ours = $true }
        @{ Tool = 'NanaZip zip'; File = 'b.zip'; Exe = '7z'; Make = @('a', '-tzip', '-bso0', '-bsp0') }
        @{ Tool = 'Shoko fast'; File = 'a.tar.zst'; Exe = $Shoko; Make = @('fast', '--quiet'); Ours = $true }
        @{ Tool = 'NanaZip 7z+zstd'; File = 'z.7z'; Exe = '7z'; Make = @('a', '-t7z', '-m0=zstd', '-mx3', '-mmt32', '-bso0', '-bsp0') }
        @{ Tool = 'Shoko 7z'; File = 'a.7z'; Exe = $Shoko; Make = @('7z', '--quiet'); Ours = $true }
        @{ Tool = 'NanaZip 7z'; File = 'b.7z'; Exe = '7z'; Make = @('a', '-t7z', '-bso0', '-bsp0') }
    )
    foreach ($r in $runs) {
        $file = Join-Path $Root "$set-$($r.File)"
        $out = Join-Path $Root "out-$set"
        if (Test-Path $file) { Remove-Item $file }
        $make = Measure-Tool $r.Exe ($r.Make + @($file, $dir))
        $take = if ($r.Ours) { @('extract', $file, '--to', $out, '--quiet') } else { @('x', $file, "-o$out", '-bso0', '-bsp0') }
        $extract = Measure-Tool $r.Exe $take
        $count = (Get-ChildItem $out -Recurse -File | Measure-Object Length -Sum)
        if ($count.Sum -ne $bytes) { throw "$($r.Tool) unpacked $($count.Sum) bytes, expected $bytes" }
        Remove-Item $out -Recurse -Force
        [pscustomobject]@{
            Set = $set; Tool = $r.Tool; 'Create s' = [Math]::Round($make, 2); 'Extract s' = [Math]::Round($extract, 2)
            'Size %' = [Math]::Round((Get-Item $file).Length * 100 / $bytes, 1)
        }
        if (-not $Keep) { Remove-Item $file }
    }
}
$results | Format-Table -AutoSize | Out-String -Width 120
