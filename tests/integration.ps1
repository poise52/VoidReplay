<#
    .\tests\integration.ps1 -Bin .\dist
    .\tests\integration.ps1 -Bin .\dist -Stress
    .\tests\integration.ps1 -Bin .\dist -VideoProfile fast60
    .\tests\integration.ps1 -Bin .\dist -Encoder amf
    .\tests\integration.ps1 -Bin .\dist -ResizeWindow -Encoder amf
    .\tests\integration.ps1 -Bin .\dist -SoakMinutes 30 -OutputRoot D:\VoidTests

    Требуются Windows 10 сборки 19041+ или Windows 11, выбранный H.264-кодировщик, устройство вывода звука, Python 3.10+,
    MSVC x64 и Windows SDK. Не сворачивайте тестовое окно. Оно воспроизводит
    негромкие импульсы. При -Stress вместе с -SoakMinutes запись Session идёт
    всё время. При 20 Мбит/с за 30 минут нужно около 5 ГБ.
    -ResizeWindow меняет размер только тестового окна. Оба клипа должны показать
    движение при 1920×1080 → 1280×960 → 1920×1080 без перезапуска захвата.
#>
[CmdletBinding()]
param(
    [string] $Bin = (Join-Path $PSScriptRoot '..\dist'),
    [switch] $Stress,
    [ValidateSet('normal','fast60','eco')]
    [string] $VideoProfile='normal',
    [ValidateScript({$_ -eq 0 -or ($_ -ge 2 -and $_ -le 350)})]
    [int] $SoakMinutes = 0,
    [string] $OutputRoot,
    [string] $Python = 'python.exe',
    [ValidateSet('auto','nvenc','amf','qsv','cpu')]
    [string] $Encoder = 'auto',
    [switch] $ResizeWindow
)
Set-StrictMode -Version Latest
if ($Stress -and $VideoProfile -ne 'normal') {throw 'Для Stress используется стандартный профиль.'}
if ($ResizeWindow -and ($Stress -or $SoakMinutes)) {throw 'Смена размеров рассчитана на обычный сценарий в 21 с.'}
$ErrorActionPreference = 'Stop'
# Получаем коды возврата явно, включая отрицательные результаты analyze.py.
if (Test-Path variable:PSNativeCommandUseErrorActionPreference) {
    $PSNativeCommandUseErrorActionPreference = $false
}

$root = Split-Path -Parent $PSScriptRoot
$build = if ($OutputRoot) { Join-Path ($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputRoot)) 'build' } else { Join-Path $root 'build' }
$Bin = (Resolve-Path -LiteralPath $Bin).ProviderPath
$app = Join-Path $Bin 'VoidReplay.exe'
if (-not (Test-Path -LiteralPath $app -PathType Leaf)) { $app = Join-Path $Bin 'void-replay.exe' }
$ff = Join-Path $Bin 'ffmpeg.exe'
$probe = Join-Path $Bin 'ffprobe.exe'
$analyzer = Join-Path $PSScriptRoot 'analyze.py'
$metadataReader = Join-Path $PSScriptRoot 'mp4_metadata.py'
foreach ($file in @($app, $ff, $probe, $analyzer, $metadataReader)) {
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { throw "Нет файла $file" }
}
$Python = (Get-Command $Python -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
& $Python -B -c 'import sys; sys.exit(0 if sys.version_info >= (3,10) else 1)'
if ($LASTEXITCODE -ne 0) { throw 'Требуется Python 3.10 или новее.' }

if (-not $OutputRoot) { $OutputRoot = $build }
$base = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputRoot)
$id = 'integration-{0}-{1}' -f (Get-Date -Format 'yyyyMMdd-HHmmss'), [guid]::NewGuid().ToString('N')
$run = Join-Path $base $id
[void][System.IO.Directory]::CreateDirectory($run)
Write-Host "Материалы теста и отчёт сохраняются в $run"
& (Join-Path $PSScriptRoot 'build-fixture.cmd') $build
if ($LASTEXITCODE -ne 0) { throw 'Не удалось собрать тестовое окно.' }
$fixtureExe = Join-Path $build 'fixture.exe'
$tracePath = Join-Path $run 'fixture-trace.csv'
$mode = if ($Stress) { 'stress' } else { $VideoProfile }
$duration = if ($SoakMinutes) { 60 * $SoakMinutes } elseif ($Stress) { 87 } else { 21 }
$expectedClips = if ($Stress) { 20 } else { 2 }
if ($SoakMinutes) { $expectedClips++ }
$failures = [System.Collections.Generic.List[string]]::new()
$checks = [System.Collections.Generic.List[object]]::new()

function Add-TestFailure([string] $Message) {
    $failures.Add($Message)
    Write-Warning $Message
}

function Start-TestChild([string] $Program, [string] $Arguments) {
    # Без оболочки и поиска чужих процессов. Окно fixture открывается без активации.
    $spec = [System.Diagnostics.ProcessStartInfo]::new()
    $spec.FileName = $Program
    $spec.WorkingDirectory = Split-Path -Parent $Program
    $spec.Arguments = $Arguments
    $spec.UseShellExecute = $false
    $spec.CreateNoWindow = $true
    if ($Program -eq $fixtureExe) {
        # Переменная доступна только этому экземпляру тестового окна.
        $spec.EnvironmentVariables['VOIDREPLAY_FIXTURE_TRACE'] = $tracePath
        $spec.EnvironmentVariables.Remove('VOIDREPLAY_FIXTURE_RESIZE')
        if ($ResizeWindow) { $spec.EnvironmentVariables['VOIDREPLAY_FIXTURE_RESIZE'] = '1' }
    }
    return [System.Diagnostics.Process]::Start($spec)
}

function Complete-TestChild([System.Diagnostics.Process] $Child, [bool] $Window) {
    if ($null -eq $Child) { return }
    try {
        if ($Window -and -not $Child.HasExited) { [void]$Child.CloseMainWindow() }
        # Закрытие своего источника даёт записи время корректно завершить MP4.
        $wait = if ($Window) { 30000 } else { 65000 }
        if (-not $Child.WaitForExit($wait)) {
            Add-TestFailure "Дочерний процесс $($Child.Id) не завершился в срок."
            $Child.Kill()
            if (-not $Child.WaitForExit(5000)) { return }
        }
        return $Child.ExitCode
    } finally { $Child.Dispose() }
}

function Test-PacketTimes([string] $VideoPath) {
    # Время в тиках каждого потока. H.264 без B-кадров и AAC не требуют
    # перестановки PTS. Читаем пакеты построчно, включая длинные Session.
    $previous = @{}
    $bad = 0
    $example = ''
    & $probe -v error -show_packets -show_entries packet=stream_index,pts,dts -of csv=p=0 $VideoPath |
        ForEach-Object {
            if ($_ -match '^(\d+),(-?\d+),(-?\d+)(?:,.*)?$') {
                $index = $Matches[1]
                $pts = [long]$Matches[2]
                $dts = [long]$Matches[3]
                if ($previous.ContainsKey($index) -and
                    ($pts -le $previous[$index][0] -or $dts -le $previous[$index][1])) {
                    if (-not $bad) { $example = "поток $index, PTS $pts, DTS $dts" }
                    $bad++
                }
                $previous[$index] = @($pts, $dts)
            } elseif ($_ -match '\S') {
                if (-not $bad) { $example = $_ }
                $bad++
            }
        }
    if ($LASTEXITCODE -ne 0 -or $previous.Count -ne 3) { throw 'Не прочитаны пакеты всех трёх дорожек.' }
    if ($bad) { throw "Нарушена монотонность или отсутствуют PTS/DTS ($bad). Первый случай — $example" }
}

$fixture = $null
$recorder = $null
$fixtureCode = $null
$recorderCode = $null
try {
    $fixture = Start-TestChild $fixtureExe ([string]($duration + 25))
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        Start-Sleep -Milliseconds 100
        $fixture.Refresh()
        if ($fixture.HasExited) { throw 'Тестовое окно преждевременно закрылось.' }
        if ($clock.Elapsed.TotalSeconds -gt 10) { throw 'Тестовое окно не найдено за 10 секунд.' }
    } until ($fixture.MainWindowHandle -ne [IntPtr]::Zero -and $fixture.MainWindowTitle -eq 'VOID Test Pattern')
    $params = '--test-fixture "{0}" {1} {2} {3} {4}' -f $run, $fixture.Id, $mode, ($SoakMinutes * 60), $Encoder
    Write-Host "Захват тестового окна PID $($fixture.Id), режим $mode, кодировщик $Encoder, $duration с."
    $recorder = Start-TestChild $app $params
    if (-not $recorder.WaitForExit(($duration + 120) * 1000)) {
        Add-TestFailure 'Превышено время ожидания завершения записи.'
    }
} catch {
    Add-TestFailure $_.Exception.Message
} finally {
    try { $fixtureCode = Complete-TestChild $fixture $true }
    finally { $recorderCode = Complete-TestChild $recorder $false }
}
if ($fixtureCode -ne 0) { Add-TestFailure "Код fixture.exe — $fixtureCode. Код 2 означает проблему вывода звука, 3 — смены размера окна." }
if (-not (Test-Path -LiteralPath $tracePath -PathType Leaf)) {
    Add-TestFailure 'Нет журнала перерисовки и позиции звука fixture-trace.csv.'
} else {
    Write-Host "Журнал перерисовки и позиции звука в $tracePath"
}
if ($recorderCode -ne 0) {
    Add-TestFailure "Код --test-fixture — $recorderCode. Подробности в $run\.void-test\void.log"
}

$notices = @(Get-Content -LiteralPath "$run\.void-test\void.log" -Encoding UTF8)
$activeEncoder = $null
foreach ($line in $notices) {
    if ($line -match 'TEST encoder requested=(auto|nvenc|amf|qsv|cpu) actual=(nvenc|amf|qsv|cpu) ') {
        if ($Matches[1] -eq $Encoder) { $activeEncoder = $Matches[2] }
    }
}
if (!$activeEncoder -or ($Encoder -ne 'auto' -and $Encoder -ne $activeEncoder)) {
    Add-TestFailure 'Фактический кодировщик не подтверждён или не совпадает с выбранным.'
}
foreach ($notice in 'Запись включена','Запись выключена','Видео сохранено','Сохраняю клип…','Клип сохранён') {
    $expectedCount = if ($notice -in 'Клип сохранён','Сохраняю клип…') { $expectedClips } else { 1 }
    if (@($notices | Where-Object { $_.Contains($notice) }).Count -ne $expectedCount) {
        Add-TestFailure "Не совпало число уведомлений «$notice». Ожидалось $expectedCount."
    }
}

$entries = @(Get-ChildItem -LiteralPath (Join-Path $run 'fixture') -File -Force | Sort-Object Name)
$files = @($entries | Where-Object Extension -eq '.mp4')
foreach ($extra in ($entries | Where-Object Extension -ne '.mp4')) {
    Add-TestFailure "В папке записей остался посторонний файл $($extra.Name)."
}
$pending = @($files | Where-Object Name -like '*.partial.mp4')
$clips = @($files | Where-Object Name -match '_Clip_\d+\.mp4$')
$sessions = @($files | Where-Object Name -match '_Session_\d+\.mp4$')
if ($pending.Count) { Add-TestFailure "Остались незавершённые файлы ($($pending.Count)). Исходники сохранены." }
if ($clips.Count -ne $expectedClips -or $sessions.Count -ne 1) {
    Add-TestFailure "Ожидалось $expectedClips Clip и 1 Session. Получено $($clips.Count) и $($sessions.Count)."
}
foreach ($video in ($files | Where-Object Name -NotLike '*.partial.mp4')) {
    $name = $video.Name
    $path = $video.FullName
    $session = $name -like '*_Session_*'
    $clip = $name -like '*_Clip_*'
    $check = [ordered]@{ name = $name; seconds = $null; marks = $null; decoded = $false; timestamps = $false; sync = @() }
    Write-Host "Проверка $name"
    try {
        $rawMetadata = & $Python -B $metadataReader $path
        if ($LASTEXITCODE -ne 0) { throw 'Ошибка проверки блока UUID с данными VOID.' }
        $embedded = ($rawMetadata -join '') | ConvertFrom-Json
        if ($embedded.name -cne $name) { throw 'Встроенное имя не совпадает с именем записи.' }
        if (($clip -or $session) -and $embedded.game -ne 'fixture.exe') { throw 'Неверное имя игры.' }
        $details = & $probe -v error -show_entries 'format=duration:stream=codec_type,codec_name,width,height,sample_rate,channels' -of json $path
        if ($LASTEXITCODE -ne 0) { throw 'Ошибка ffprobe.' }
        $meta = ($details -join [Environment]::NewLine) | ConvertFrom-Json
        $check.seconds = [double]::Parse($meta.format.duration, [Globalization.CultureInfo]::InvariantCulture)
        $v = @($meta.streams | Where-Object codec_type -eq 'video')
        $a = @($meta.streams | Where-Object codec_type -eq 'audio')
        if ($v.Count -ne 1 -or $v[0].codec_name -ne 'h264' -or $v[0].width -ne 1920 -or $v[0].height -ne 1080) {
            throw 'Ожидалось одно видео H.264 1920×1080.'
        }
        if ($a.Count -ne 2 -or @($a | Where-Object {
            $_.codec_name -ne 'aac' -or $_.channels -ne 2 -or $_.sample_rate -ne '48000'
        }).Count) { throw 'Ожидались две стереодорожки AAC 48 кГц.' }
        if ([math]::Abs($embedded.duration - $check.seconds) -gt 0.001) { throw 'Длительность в UUID отличается от данных ffprobe.' }
        $check.marks = @($embedded.marks).Count
        foreach ($mark in $embedded.marks) {
            if ($mark -lt 0 -or $mark -gt $check.seconds + 0.001) { throw 'Метка за границей файла.' }
        }
        if ($session) {
            $expectedMarks = if ($Stress) { 0 } else { 1 }
            if ($check.marks -ne $expectedMarks) { throw 'Неверное число ручных меток.' }
            if (-not $Stress -and ($check.seconds -lt 7 -or $check.seconds -gt 13)) {
                throw 'Длительность Session не согласуется с паузой в 11–13 с.'
            }
            if ($Stress -and $check.seconds -lt $duration - 5) { throw 'Запись Session завершилась раньше времени.' }
        } elseif ($clip -and $check.marks -ne 1) { throw 'В клипе должна быть одна отметка.' }
        elseif ($clip -and [math]::Abs($embedded.duration - $embedded.marks[0]) -gt 0.1) { throw 'Конец клипа не совпадает с отметкой.' }
    } catch { Add-TestFailure "$name — $($_.Exception.Message)" }
    try {
        Test-PacketTimes $path
        $check.timestamps = $true
    } catch { Add-TestFailure "$name — $($_.Exception.Message)" }
    & $ff -nostdin -v error -xerror -i $path -map 0:v:0 -map 0:a -fps_mode passthrough -enc_time_base:v demux -f null -
    $check.decoded = $LASTEXITCODE -eq 0
    if (-not $check.decoded) { Add-TestFailure "$name — ошибка полного декодирования." }
    # В Session две части соединены через паузу с ожиданием IDR. Для оценки
    # непрерывных импульсов используем только Clip, включая последний при soak.
    if ($clip) {
        if ($ResizeWindow) {
            try {
                $motion = & $Python -B (Join-Path $PSScriptRoot 'check_resize.py') $ff $path
                if ($LASTEXITCODE -ne 0 -or !$motion) { throw 'Не подтверждены движение и обе смены размера окна.' }
                $check.resize = ($motion -join '') | ConvertFrom-Json
                Write-Host "  Смена формата и движение · $($check.resize.aspect -join ' → ')"
            } catch { Add-TestFailure "$name — $($_.Exception.Message)" }
        }
        foreach ($track in 0, 1) {
            try {
                $raw = & $Python -B $analyzer $path --ffmpeg $ff --ffprobe $probe --audio $track --json
                $code = $LASTEXITCODE
                if ($code -notin 0, 1 -or -not $raw) { throw "Анализатор завершился с кодом $code." }
                $result = ($raw -join [Environment]::NewLine) | ConvertFrom-Json
                $check.sync += @{ track = $track; result = $result }
                Write-Host "  A$track · начало $($result.first_ms) мс, конец $($result.last_ms) мс, максимум $($result.max_abs_ms) мс"
                if ($code -ne 0 -or -not $result.pass) { throw 'Потеря сигналов или превышен порог 80 мс.' }
            } catch { Add-TestFailure "$name A$track — $($_.Exception.Message)" }
        }
    }
    $checks.Add($check)
}
$report = [ordered]@{
    mode = $mode; seconds = $duration; fixtureExit = $fixtureCode; appExit = $recorderCode
    requestedEncoder = $Encoder; actualEncoder = $activeEncoder
    resizeWindow = [bool]$ResizeWindow
    fixtureTrace = 'fixture-trace.csv'
    files = $checks.ToArray(); errors = $failures.ToArray(); passed = ($failures.Count -eq 0)
}
$destination = Join-Path $run 'report.json'
$report | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $destination -Encoding UTF8
Write-Host "Отчёт в $destination"
if ($failures.Count) { throw "Проверка не пройдена. Обнаружено ошибок — $($failures.Count)." }
Write-Host 'Сквозная проверка пройдена.'
