<#
.SYNOPSIS
Compares the GraalVM static binding with dynamic JNI for every FFI shape.
Both executables are Native Image builds with PGO and the same consumer source.
#>
param(
    [string]$GraalVmHome = $env:GRAALVM_HOME,
    [string]$Boltffi,
    # Rebuild only what changed: all, static, jni or none.
    [ValidateSet('all', 'static', 'jni', 'none')][string]$Build = 'all',
    [int]$Runs = 5,
    [string]$Filter = ''
)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$repo = (Resolve-Path (Join-Path $root '..\..\..')).Path
. (Join-Path $repo 'examples\platforms\java-graalvm\scripts\common.ps1')
Initialize-VsEnvironment
$graal = Resolve-GraalVmHome -Requested $GraalVmHome
$env:GRAALVM_HOME = $graal
$env:JAVA_HOME = $graal
$boltffiPath = Resolve-Boltffi -Requested $Boltffi -RepoRoot $repo
$out = Join-Path $root 'build'
$generated = Join-Path $root 'rust\generated'
$source = Join-Path $root 'java\io\example\ffibench\BenchMain.java'
New-Item -ItemType Directory -Force -Path $out | Out-Null

function Assert-Exit([string]$What, [string]$Log) {
    if ($LASTEXITCODE -ne 0) {
        if ($Log) { Get-Content $Log -Tail 60 | Write-Host }
        throw "$What failed with exit code $LASTEXITCODE"
    }
}

if ($Build -ne 'none') {
    Push-Location (Join-Path $root 'rust')
    try {
        & $boltffiPath pack java --release --experimental *> (Join-Path $out 'pack.log')
        Assert-Exit 'boltffi pack' (Join-Path $out 'pack.log')
    } finally { Pop-Location }

    # Compile the consumer once against the JNI artifact, then reuse the bytecode.
    $jvmClasses = Join-Path $out 'jvm-classes'
    Remove-Item -Recurse -Force $jvmClasses -ErrorAction SilentlyContinue
    $jvmSources = @(Get-ChildItem (Join-Path $generated 'jvm\io') -Recurse -Filter *.java | ForEach-Object FullName)
    & (Join-Path $graal 'bin\javac') --release 17 -nowarn -d $jvmClasses @jvmSources
    Assert-Exit 'javac bindings' $null
    Copy-Item -Recurse (Join-Path $generated 'jvm\native') $jvmClasses
    $consumer = Join-Path $out 'consumer'
    Remove-Item -Recurse -Force $consumer -ErrorAction SilentlyContinue
    & (Join-Path $graal 'bin\javac') --release 21 -nowarn -cp $jvmClasses -d $consumer $source
    Assert-Exit 'javac consumer' $null

    # Dynamic JNI needs reachability metadata for every class its glue looks up.
    $metadata = Join-Path $jvmClasses 'META-INF\native-image\ffi-bench'
    & (Join-Path $graal 'bin\java') "-agentlib:native-image-agent=config-output-dir=$metadata" -cp "$consumer;$jvmClasses" io.example.ffibench.BenchMain check *> (Join-Path $out 'agent.log')
    Assert-Exit 'HotSpot check with tracing agent' (Join-Path $out 'agent.log')
}

$variants = [ordered]@{}
if ($Build -in 'all', 'jni') {
    $variants.jni = @('-cp', "$consumer;$jvmClasses", '-H:IncludeResources=native/.*')
}
if ($Build -in 'all', 'static') {
    $image = Join-Path $out 'static-image'
    $jar = Get-ChildItem (Join-Path $generated 'graalvm\static') -Filter *.jar | Select-Object -First 1
    $classpathFile = Join-Path $out 'classpath.txt'
    [System.IO.File]::WriteAllText($classpathFile, "$consumer;$jvmClasses")
    & $boltffiPath java-image-classpath --manifest (Join-Path $generated 'graalvm\manifest.json') --output $image --classpath-file $classpathFile
    Assert-Exit 'java-image-classpath' $null
    $variants.static = @("@$(Join-Path $image 'native-image.args')")
}

# The two images build side by side; nothing is being measured yet.
$jobs = foreach ($name in $variants.Keys) {
    $arguments = $variants[$name]
    Start-ThreadJob -Name $name -ArgumentList $name, $arguments, $out, $graal -ScriptBlock {
        param($name, $arguments, $out, $graal)
        $ErrorActionPreference = 'Stop'
        $nativeImage = Join-Path $graal 'bin\native-image.cmd'
        $main = 'io.example.ffibench.BenchMain'
        $common = @('--no-fallback', '-J-Xmx6g') + $arguments
        $instrumented = Join-Path $out "$name-instrumented"
        & $nativeImage @common '--pgo-instrument' '-o' $instrumented $main *> "$out\$name-instrumented.log"
        if ($LASTEXITCODE -ne 0) { throw "$name instrumented build failed, see $out\$name-instrumented.log" }
        $profile_ = Join-Path $out "$name.iprof"
        & "$instrumented.exe" "-XX:ProfilesDumpFile=$profile_" train *> "$out\$name-train.log"
        if ($LASTEXITCODE -ne 0) { throw "$name training failed, see $out\$name-train.log" }
        & $nativeImage @common "--pgo=$profile_" '-o' (Join-Path $out $name) $main *> "$out\$name.log"
        if ($LASTEXITCODE -ne 0) { throw "$name build failed, see $out\$name.log" }
    }
}
if ($jobs) { $jobs | Receive-Job -Wait -AutoRemoveJob }

foreach ($name in 'jni', 'static') {
    # A bound also catches a process that finishes its work but never exits.
    $check = Start-Process -FilePath (Join-Path $out "$name.exe") -ArgumentList check -NoNewWindow -PassThru -RedirectStandardOutput "$out\$name-check.log" -RedirectStandardError "$out\$name-check.err.log"
    $null = $check.Handle
    if (-not $check.WaitForExit(60000)) { $check.Kill(); throw "$name correctness check did not exit" }
    if ($check.ExitCode -ne 0) { Get-Content "$out\$name-check.err.log" -Tail 60 | Write-Host; throw "$name correctness check failed" }
}

# Other programs can slow a pass down by half. The cheapest call is timed around
# every pass, always with the same executable, and a pass is dropped when that
# probe was more than 15% slower than the best probe seen.
function Measure-Probe {
    $line = & (Join-Path $out 'jni.exe') run 'primitive/noop' 2>$null | Where-Object { $_ -like 'RESULT,*' }
    [double]::Parse($line.Split(',')[2], [cultureinfo]::InvariantCulture)
}
$passes = @()
$kept = @()
$probe = Measure-Probe
$best = $probe
while ($kept.Count -lt $Runs -and $passes.Count -lt 3 * $Runs) {
    $pass = @{ worst = $probe; lines = @{} }
    $order = if ($passes.Count % 2) { 'static', 'jni' } else { 'jni', 'static' }
    foreach ($name in $order) {
        $pass.lines[$name] = & (Join-Path $out "$name.exe") run $Filter 2>$null
        Assert-Exit "$name run" $null
        $probe = Measure-Probe
        $pass.worst = [math]::Max($pass.worst, $probe)
        $best = [math]::Min($best, $probe)
    }
    $passes += $pass
    $kept = @($passes | Where-Object { $_.worst -le 1.15 * $best })
}
Write-Host ("kept {0} of {1} passes, best probe {2:N2} ns" -f $kept.Count, $passes.Count, $best)
if ($kept.Count -lt $Runs) { Write-Warning 'The machine was too busy for the requested number of clean passes.' }
if (-not $kept.Count) { throw 'no clean pass' }

$samples = @{}
foreach ($pass in $kept) {
    foreach ($name in 'jni', 'static') {
        foreach ($line in $pass.lines[$name]) {
            if ($line -notlike 'RESULT,*') { continue }
            $parts = $line.Split(',')
            if (-not $samples.Contains($parts[1])) { $samples[$parts[1]] = @{ jni = @(); static = @() } }
            $samples[$parts[1]][$name] += [double]::Parse($parts[2], [cultureinfo]::InvariantCulture)
        }
    }
}
function Get-Median([double[]]$Values) { ($Values | Sort-Object)[[int][math]::Floor($Values.Count / 2)] }
$rows = foreach ($scenario in $samples.Keys | Sort-Object) {
    $jni = Get-Median $samples[$scenario].jni
    $static = Get-Median $samples[$scenario].static
    [pscustomobject]@{
        scenario = $scenario
        jni_ns = [math]::Round($jni, 2)
        static_ns = [math]::Round($static, 2)
        speedup = [math]::Round($jni / $static, 2)
        # Whether the slowest static pass still beat the fastest JNI pass.
        clear = ($samples[$scenario].static | Measure-Object -Maximum).Maximum -lt ($samples[$scenario].jni | Measure-Object -Minimum).Minimum
    }
}
$csv = @('scenario,jni_ns,static_ns,speedup,clear') + @($rows | ForEach-Object {
    [string]::Format([cultureinfo]::InvariantCulture, '{0},{1},{2},{3},{4}', $_.scenario, $_.jni_ns, $_.static_ns, $_.speedup, $_.clear)
})
$csv | Set-Content (Join-Path $out 'results.csv')
$csv | ConvertFrom-Csv | Format-Table -AutoSize | Out-String -Width 120 | Write-Host
Write-Host ("static faster in {0} of {1}" -f @($rows | Where-Object speedup -gt 1).Count, @($rows).Count)
Write-Host ("clear of noise in {0}" -f @($rows | Where-Object clear).Count)
