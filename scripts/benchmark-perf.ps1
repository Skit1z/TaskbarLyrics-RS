param(
    [Parameter(Mandatory=$true)][string]$Executable,
    [Parameter(Mandatory=$true)][string]$OutputDirectory,
    [string[]]$Scenarios=@('background','lyrics','settings'),
    [int]$WarmupSeconds=5,
    [int]$Samples=12
)
$ErrorActionPreference='Stop'
$Executable=(Resolve-Path -LiteralPath $Executable).Path
$OutputDirectory=[IO.Path]::GetFullPath($OutputDirectory)
New-Item -ItemType Directory -Force $OutputDirectory | Out-Null
$logical=[Environment]::ProcessorCount
$results=@()
foreach($scenario in $Scenarios){
    $profile=Join-Path $OutputDirectory ('profile-'+$scenario)
    $configDir=Join-Path $profile 'taskbar-lyrics-rs'
    New-Item -ItemType Directory -Force $configDir | Out-Null
    [IO.File]::WriteAllText((Join-Path $configDir 'config.json'),'{"floating_mode":false,"spectrum_mode":0,"tool_window_theme":"Dark","lyric_policy":{"primary":2,"searching":0,"instrumental":2,"not_found":2}}',[Text.UTF8Encoding]::new($false))
    # Animated fixture needs the regular lyric policy; no external media/network work occurs in this preview.
    if($scenario -eq 'background-static'){
        [IO.File]::WriteAllText((Join-Path $configDir 'config.json'),'{"floating_mode":false,"show_cover":false,"enable_control_panel":false,"spectrum_mode":0,"tool_window_theme":"Dark","lyric_policy":{"primary":2,"searching":0,"instrumental":2,"not_found":2}}',[Text.UTF8Encoding]::new($false))
    }
    if($scenario -eq 'lyrics'){[IO.File]::WriteAllText((Join-Path $configDir 'config.json'),'{"floating_mode":false,"spectrum_mode":0,"tool_window_theme":"Dark"}',[Text.UTF8Encoding]::new($false))}
    $info=[Diagnostics.ProcessStartInfo]::new($Executable)
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    $info.RedirectStandardError=$true
    $info.RedirectStandardOutput=$true
    $info.WorkingDirectory=Split-Path $Executable
    $info.Arguments=switch($scenario){'background'{''};'background-static'{''};'lyrics'{'--preview-lyrics'};'settings'{'--preview-settings'};default{throw "Unknown scenario: $scenario"}}
    $info.EnvironmentVariables['APPDATA']=$profile
    $info.EnvironmentVariables['LOCALAPPDATA']=$profile
    $info.EnvironmentVariables['TLR_PERF_TRACE']='1'
    $info.EnvironmentVariables['TL_PREVIEW_SETTINGS_WIDTH']='1180'
    $process=[Diagnostics.Process]::Start($info)
    $errorText=$process.StandardError.ReadToEndAsync()
    $outputText=$process.StandardOutput.ReadToEndAsync()
    try {
        Start-Sleep -Seconds $WarmupSeconds
        $process.Refresh()
        if($process.HasExited){throw "Scenario $scenario exited: $($process.ExitCode)"}
        $initialThreads=@{}
        foreach($thread in $process.Threads){try{$initialThreads[$thread.Id]=$thread.TotalProcessorTime.TotalSeconds}catch{}}
        $lastCpu=$process.TotalProcessorTime.TotalSeconds
        $clock=[Diagnostics.Stopwatch]::StartNew()
        $previous=$clock.Elapsed.TotalSeconds
        $rows=@()
        for($sample=0;$sample -lt $Samples;$sample++){
            Start-Sleep -Milliseconds 1000
            $gpu=@(Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUProcessMemory -Filter "Name LIKE 'pid_$($process.Id)_%'" -ErrorAction SilentlyContinue)
            $process.Refresh()
            if($process.HasExited){throw "Scenario $scenario exited during sampling"}
            $now=$clock.Elapsed.TotalSeconds
            $cpu=$process.TotalProcessorTime.TotalSeconds
            $rows+= [pscustomobject]@{
                elapsed_seconds=[Math]::Round($now,3)
                cpu_percent=[Math]::Round(100*($cpu-$lastCpu)/($now-$previous)/$logical,4)
                core_percent=[Math]::Round(100*($cpu-$lastCpu)/($now-$previous),3)
                working_set_mb=[Math]::Round($process.WorkingSet64/1MB,2)
                private_mb=[Math]::Round($process.PrivateMemorySize64/1MB,2)
                gpu_dedicated_mb=if($gpu.Count){[Math]::Round(($gpu|Measure-Object DedicatedUsage -Sum).Sum/1MB,2)}else{$null}
                gpu_shared_mb=if($gpu.Count){[Math]::Round(($gpu|Measure-Object SharedUsage -Sum).Sum/1MB,2)}else{$null}
                gpu_committed_mb=if($gpu.Count){[Math]::Round(($gpu|Measure-Object TotalCommitted -Sum).Sum/1MB,2)}else{$null}
                threads=$process.Threads.Count
            }
            $lastCpu=$cpu; $previous=$now
        }
        $threadUsage=@()
        foreach($thread in $process.Threads){try{
            $before=if($initialThreads.ContainsKey($thread.Id)){$initialThreads[$thread.Id]}else{0}
            $threadUsage+=[pscustomobject]@{id=$thread.Id;cpu_seconds=[Math]::Round($thread.TotalProcessorTime.TotalSeconds-$before,4)}
        }catch{}}
        $summary=[ordered]@{top_threads=@($threadUsage|Sort-Object cpu_seconds -Descending|Select-Object -First 5);scenario=$scenario;pid=$process.Id;executable=$Executable;logical_processors=$logical;warmup_seconds=$WarmupSeconds;samples=$rows}
        foreach($metric in @('cpu_percent','core_percent','working_set_mb','private_mb','gpu_dedicated_mb','gpu_shared_mb','gpu_committed_mb','threads')){
            $values=@($rows | Where-Object {$null -ne $_.$metric} | ForEach-Object {$_.$metric})
            $summary[$metric+'_mean']=if($values.Count){[Math]::Round(($values|Measure-Object -Average).Average,3)}else{$null}
            $summary[$metric+'_peak']=if($values.Count){($values|Measure-Object -Maximum).Maximum}else{$null}
        }
        $results += [pscustomobject]$summary
        $summary|ConvertTo-Json -Depth 6|Set-Content -Encoding utf8 (Join-Path $OutputDirectory ($scenario+'.json'))
        [pscustomobject]$summary|Select-Object scenario,cpu_percent_mean,working_set_mb_mean,private_mb_mean,gpu_dedicated_mb_mean,gpu_shared_mb_mean,threads_mean|Format-Table
    } finally {
        if(-not $process.HasExited){$process.Kill();$process.WaitForExit()}
        [IO.File]::WriteAllText((Join-Path $OutputDirectory ($scenario+'.stderr.log')), $errorText.GetAwaiter().GetResult())
        $process.Dispose()
    }
}
$results|ConvertTo-Json -Depth 7|Set-Content -Encoding utf8 (Join-Path $OutputDirectory 'results.json')
