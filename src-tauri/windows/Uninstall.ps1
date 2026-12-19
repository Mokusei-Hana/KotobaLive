param(
    [string]$Root = $PSScriptRoot,
    [ValidateSet('Portable','Install','Normal','Full')] [string]$Mode = 'Portable'
)
$ErrorActionPreference = 'Stop'
$standalone = $Mode -eq 'Portable'

function Assert-PlainPath([string]$Path) {
    if ([IO.File]::GetAttributes($Path) -band [IO.FileAttributes]::ReparsePoint) {
        throw "Refusing to traverse link: $Path"
    }
}

# Walk explicitly. Never pass the install root or portable data root to recursive removal.
function Add-Tree([string]$Path, [string]$Kind) {
    Assert-PlainPath $Path
    foreach ($child in [IO.Directory]::EnumerateFileSystemEntries($Path)) {
        $name = [IO.Path]::GetFileName($child)
        if ($Kind -eq 'models' -and $name -notmatch '^ggml-.+\.bin(\.lock|\.part(\.meta)?)?$') { continue }
        if ($Kind -eq 'logs' -and $name -notlike 'kotobalive.log*') { continue }
        if ($Kind -eq 'components' -and $name -notmatch '^(media|\d+\.\d+\.\d+|release\.lock|[0-9a-f]{64}\.bin(\.lock|\.part(\.meta)?)?)$') { continue }
        if ([IO.Directory]::Exists($child)) { Add-Tree $child }
        else { $files.Add($child) }
    }
    $dirs.Add($Path)
}

function Add-Data([string]$Path, [string[]]$Folders) {
    if (!(Test-Path -LiteralPath $Path)) { return }
    Assert-PlainPath $Path
    foreach ($child in [IO.Directory]::EnumerateFileSystemEntries($Path)) {
        $name = [IO.Path]::GetFileName($child)
        if ([IO.Directory]::Exists($child)) {
            if ($name -in $Folders) { Add-Tree $child $name }
        } elseif ($name -match '^(config\.json|updates\.json|(app|dictionaries)\.db(-wal|-shm|-journal)?)$') {
            $files.Add($child)
        }
    }
    $dirs.Add($Path)
}

try {
    $Root = [IO.Path]::GetFullPath($Root)
    Assert-PlainPath $Root
    $exe = [IO.Path]::Combine($Root,'KotobaLive.exe')
    $cache = [IO.Path]::Combine($Root,'.kotoba-update')
    $markers = @('portable','portable.txt' | ForEach-Object { [IO.Path]::Combine($Root,$_) } |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf })
    $portable = $markers.Count -gt 0
    if ($standalone) {
        if (!$portable -or ![IO.File]::Exists($exe) -or $Root -ne $PSScriptRoot) { throw 'Invalid portable folder' }
        Add-Type -AssemblyName System.Windows.Forms
        $choice = [Windows.Forms.MessageBox]::Show(
            "是 / Yes = 完全卸载，删除模型、CUDA、配置和学习数据 / Delete all app data including models and CUDA。$([Environment]::NewLine)否 / No = 普通卸载，保留数据 / Keep data。$([Environment]::NewLine)$Root",
            'KotobaLive', 'YesNoCancel', 'Warning', 'Button3')
        if ($choice -eq 'Cancel') { return }
        $Mode = if ($choice -eq 'Yes') { 'Full' } else { 'Normal' }
    }
    if ($Mode -eq 'Install' -and $portable) { throw 'Choose a folder without a portable installation.' }

    # Tauri's subsequent process check matches by name and can kill another copy.
    foreach ($process in Get-Process -Name KotobaLive,Updater -ErrorAction SilentlyContinue) {
        if (($process.ProcessName -eq 'KotobaLive' -and (!$standalone -or $process.Path -eq $exe)) -or
            $process.Path -eq "$cache\Updater.exe") {
            throw "Close $($process.ProcessName) (PID $($process.Id)) first."
        }
    }

    $files = [Collections.Generic.List[string]]::new()
    $dirs = [Collections.Generic.List[string]]::new()
    $runtime = @('concrt140.dll','msvcp140.dll','msvcp140_1.dll','msvcp140_2.dll',
        'msvcp140_atomic_wait.dll','msvcp140_codecvt_ids.dll','vcruntime140.dll',
        'vcruntime140_1.dll','vcruntime140_threads.dll')
    if (Test-Path -LiteralPath $cache) {
        Assert-PlainPath $cache
        if (Test-Path -LiteralPath "$cache\journal.json") { throw 'Start KotobaLive to recover the interrupted update first.' }
        foreach ($file in [IO.Directory]::EnumerateFiles($cache)) {
            $name = [IO.Path]::GetFileName($file)
            if ($name -in $runtime -or $name -in @('Updater.exe','apply.lock','pending.json','healthy','result') -or
                $name -match '^([0-9a-f]{64}\.bin(\.lock|\.part(\.meta)?)?|\d+\.bak|\.tmp[a-z0-9]{6})$') {
                $files.Add($file)
            }
        }
        $dirs.Add($cache)
    }
    if ($Mode -eq 'Full') {
        $folders = @('models','components','audio_cache','vocab_audio','logs','webview2')
        if ($portable) {
            Add-Data "$Root\data" $folders
        } else {
            Add-Data "$env:APPDATA\com.kotobalive.app" $folders
            Add-Data "$env:LOCALAPPDATA\com.kotobalive.app" @('EBWebView','logs','cache')
        }
    }
    $program = @($runtime + @('LICENSE','BUILTIN_DICT_LICENSE.md','KotobaLive.exe') |
        ForEach-Object { [IO.Path]::Combine($Root,$_) })
    if ($standalone) {
        $program += @("$Root\README.md","$Root\README_ZH.md",$PSCommandPath)
        $program += @($markers | Where-Object { ([IO.FileInfo]$_).Length -eq 0 })
    }
    # Check the whole plan before removing any files, including workers and download locks.
    foreach ($path in $program + $files.ToArray()) {
        if (![IO.File]::Exists($path)) { continue }
        Assert-PlainPath $path
        if ([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReadOnly) { throw "Read-only: $path" }
        [IO.File]::Open($path,'Open','ReadWrite','None').Dispose()
    }
    foreach ($path in $files) { [IO.File]::Delete($path) }
    foreach ($path in $dirs) {
        if (![IO.Directory]::GetFileSystemEntries($path).Length) { [IO.Directory]::Delete($path) }
    }
    if ($standalone) {
        foreach ($path in $program) { [IO.File]::Delete($path) }
    }
} catch {
    if ($standalone) { Add-Type -AssemblyName System.Windows.Forms; [void][Windows.Forms.MessageBox]::Show($_.Exception.Message,'KotobaLive') }
    else { Write-Output $_.Exception.Message }
    exit 1
}
