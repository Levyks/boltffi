# Derives and packs the add-on, then builds one image from it and the JVM jar, with PGO like
# the others. Needs the images from run-bench.ps1 first.
param([string]$GraalVmHome = $env:GRAALVM_HOME, [switch]$Quick)
$ErrorActionPreference = 'Stop'
$out = Join-Path (Split-Path $PSScriptRoot -Parent) 'build'
. (Join-Path $PSScriptRoot '..\..\..\..\examples\platforms\java-graalvm\scripts\common.ps1')
Initialize-VsEnvironment
$image = Join-Path $GraalVmHome 'bin\native-image.cmd'
$common = @('--no-fallback', '-J-Xmx6g', '-cp', "$out\consumer;$out\addon\ffi_bench.jar;$out\addon\ffi_bench-native-static-windows-x86_64.jar")
$main = 'io.example.ffibench.BenchMain'
function Invoke-Logged([string]$Log, [scriptblock]$Command) {
    & $Command *> "$out\$Log"
    if ($LASTEXITCODE -ne 0) { Get-Content "$out\$Log" -Tail 50 | Write-Host; throw "failed, see $out\$Log" }
}
$jvmClasses = "$out\jvm-classes"
$sources = "$out\addon\src\io\example\ffibench"
Invoke-Logged 'addon-make.log' { & python "$PSScriptRoot\make_addon.py" "$out\..\rust\generated" io.example.ffibench ffi_bench "$out\addon" }
New-Item -ItemType Directory -Force "$out\addon\classes" | Out-Null
$files = @(Get-ChildItem $sources -Filter *.java | ForEach-Object FullName)
Invoke-Logged 'addon-javac.log' { & "$GraalVmHome\bin\javac.exe" -nowarn -cp $jvmClasses -d "$out\addon\classes" @files }
$system = @(Select-String -Path "$out\static-image\native-image.args" -Pattern 'NativeLinkerOption=(\w+)\.lib' | ForEach-Object { $_.Matches[0].Groups[1].Value })
$archive = (Get-ChildItem "$out\static-image\native" -Recurse -Filter ffi_bench.lib | Sort-Object LastWriteTime | Select-Object -Last 1).FullName
Invoke-Logged 'addon-pack.log' { & python "$PSScriptRoot\pack_addon.py" $jvmClasses "$out\addon" io.example.ffibench ffi_bench windows-x86_64 $archive @system }
if ($Quick) { Invoke-Logged 'addon-quick.log' { & $image @common '-Ob' '-o' "$out\addon-quick" $main }; return }
Invoke-Logged 'addon-instrumented.log' { & $image @common '--pgo-instrument' '-o' "$out\addon-instrumented" $main }
Invoke-Logged 'addon-train.log' { & "$out\addon-instrumented.exe" "-XX:ProfilesDumpFile=$out\addon.iprof" train }
Invoke-Logged 'addon.log' { & $image @common "--pgo=$out\addon.iprof" '-o' "$out\addon-image" $main }
