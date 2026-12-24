# Installs, uses, updates and uninstalls the app the way a player would, with a
# made-up VALORANT folder. It deletes settings, so it runs only on GitHub's machines.
param([string]$Setup, [string]$Version, [string]$Pictures)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'This test runs only on GitHub.' }

$local = $env:LOCALAPPDATA
$app = "$local\Programs\Match Ready"
$exe = "$app\match-ready.exe"
$own = "$local\MatchReady"
$links = @("$([Environment]::GetFolderPath('Programs'))\Match Ready.lnk",
           "$([Environment]::GetFolderPath('Desktop'))\Match Ready.lnk")
$account = 'aaaaaaaa-1111-2222-3333-444444444444'
$game = "$local\VALORANT\Saved\Config"
$file = "$game\$account-xx\WindowsClient\GameUserSettings.ini"
$quiet = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'

function Check([string]$what, [bool]$ok) {
  if (-not $ok) { throw "FAILED: $what" }
  "ok  $what"
}
function Entries {
  @('HKCU:', 'HKLM:', 'HKLM:\SOFTWARE\WOW6432Node' | ForEach-Object {
    $root = if ($_ -like '*WOW*') { $_ } else { "$_\SOFTWARE" }
    Get-ItemProperty "$root\Microsoft\Windows\CurrentVersion\Uninstall\*" -ErrorAction SilentlyContinue |
      Where-Object { $_.PSObject.Properties['DisplayName'] -and $_.DisplayName -like 'Match Ready*' }
  })
}
function Install([string]$file = $Setup) { (Start-Process $file ($quiet + '/TASKS=desktopicon') -Wait -PassThru).ExitCode }
function Uninstall { (Start-Process "$app\unins000.exe" $quiet -Wait -PassThru).ExitCode }
function App([string]$arguments) { (Start-Process $exe $arguments -Wait -PassThru).ExitCode }
function Is-Installed { (Test-Path $exe) -and (Entries).Count -eq 1 -and -not ($links | Where-Object { -not (Test-Path $_) }) }
function Text { [IO.File]::ReadAllText($file) }
function Write-Game([string]$text) { (Get-Item $file).IsReadOnly = $false; [IO.File]::WriteAllText($file, $text) }
function Is-Locked { (Get-Item $file).IsReadOnly }
function Check-Gone {
  for ($i = 0; $i -lt 50 -and (Test-Path $app); $i++) { Start-Sleep -Milliseconds 200 }
  Check 'program folder is gone' (-not (Test-Path $app))
  Check 'settings and history are gone' (-not (Test-Path $own))
  Check 'shortcuts are gone' (-not ($links | Where-Object { Test-Path $_ }))
  Check 'entry in Settings > Apps is gone' ((Entries).Count -eq 0)
}
function Open-App {
  $p = Start-Process $exe -PassThru
  for ($i = 0; $i -lt 50; $i++) { $p.Refresh(); if ($p.MainWindowHandle -ne 0) { return $p }; Start-Sleep -Milliseconds 200 }
  throw 'FAILED: the window did not open'
}
function Close-App($p) {
  [void]$p.CloseMainWindow()
  if (-not $p.WaitForExit(10000)) { $p.Kill(); throw 'FAILED: the window did not close' }
}
# A picture of the screen, to look at later.
function Picture([string]$name) {
  Add-Type -AssemblyName System.Drawing, System.Windows.Forms
  $size = [Windows.Forms.SystemInformation]::VirtualScreen
  $picture = [Drawing.Bitmap]::new($size.Width, $size.Height)
  [Drawing.Graphics]::FromImage($picture).CopyFromScreen($size.Location, [Drawing.Point]::Empty, $size.Size)
  $picture.Save("$Pictures\$name.png")
}

New-Item -ItemType Directory -Force $Pictures, "$game\WindowsClient", (Split-Path $file) | Out-Null
[IO.File]::WriteAllText("$game\WindowsClient\RiotLocalMachine.ini", "[UserInfo]`r`nLastKnownUser=$account`r`n")
$names = 'ViewDistance', 'AntiAliasing', 'Shadow', 'GlobalIllumination', 'Reflection', 'PostProcess', 'Texture', 'Effects', 'Foliage', 'Shading'
$before = "[Something]`r`nbUseVSync=False`r`n`r`n[ScalabilityGroups]`r`n" + (($names | ForEach-Object { "sg.${_}Quality=3`r`n" }) -join '') + "`r`n"
[IO.File]::WriteAllText($file, $before)

'--- install'
Check 'setup succeeds' ((Install) -eq 0)
Check 'program, shortcuts and one entry in Settings > Apps' (Is-Installed)
$entry = (Entries)[0]
Check "version $Version for this user only" ($entry.DisplayVersion -eq $Version -and $entry.PSPath -like '*HKEY_CURRENT_USER*')

'--- a new user opens it and removes it again'
$window = Open-App
Start-Sleep 4
Picture 'window'
Close-App $window
Check 'uninstall succeeds' ((Uninstall) -eq 0)
Check-Gone
Check 'the settings file was not touched' ((Text) -ceq $before -and -not (Is-Locked))

# Version 1.0 had "Low graphics", which locks the settings file. Later versions only undo it.
$first = "$env:RUNNER_TEMP\MatchReady-1.0.0.exe"
Invoke-WebRequest 'https://github.com/isumenuka/match-ready/releases/download/v1.0.0/MatchReady-Setup.exe' -OutFile $first
Check 'version 1.0.0 is the published one' ((Get-FileHash $first).Hash -eq 'ba8f55b37dcb9c51374cab6602fe92b6c44fa849a26e341765139afe4322045b')
function Install-First {
  Check 'setup of version 1.0.0 succeeds' ((Install $first) -eq 0)
  Check 'its low graphics works' ((App '--low-graphics') -eq 0)
  Check 'six lines are low and the file is locked' (([regex]::Matches((Text), 'Quality=0')).Count -eq 6 -and (Is-Locked))
}

'--- low graphics from version 1.0'
Install-First
$low = Text
$settings = [IO.File]::ReadAllText("$own\config.json")

'--- while the app is open'
$window = Open-App
Check 'update stops' ((Install) -ne 0)
Check 'uninstall stops' ((Uninstall) -ne 0)
Check 'everything is still there' ((Is-Installed) -and (Is-Locked) -and -not $window.HasExited)
Close-App $window

'--- update'
Check 'setup succeeds' ((Install) -eq 0)
Check 'the new version is installed' ((Entries)[0].DisplayVersion -eq $Version)
Check 'setup itself changes no settings' ([IO.File]::ReadAllText("$own\config.json") -ceq $settings -and (Text) -ceq $low -and (Is-Locked))

'--- a settings file that cannot be changed back'
Write-Game 'something else'
Check 'uninstall stops' ((Uninstall) -ne 0)
Check 'nothing was removed' ((Is-Installed) -and (Test-Path "$own\game-settings-*.ini") -and (Text) -ceq 'something else')
$asking = Start-Process "$app\unins000.exe" '/SILENT' -PassThru
Start-Sleep 5
Picture 'uninstall-question'
Get-Process | Where-Object { $_.Id -eq $asking.Id -or $_.ProcessName -like '_unins*' -or $_.ProcessName -like '_iu*' } | Stop-Process -Force
Start-Sleep 1
Check 'still nothing was removed' (Is-Installed)
Write-Game $low
(Get-Item $file).IsReadOnly = $true

'--- uninstall brings the old graphics back'
Check 'uninstall succeeds' ((Uninstall) -eq 0)
Check-Gone
Check 'the settings file is the same as before' ((Text) -ceq $before -and -not (Is-Locked))

'--- so does opening the new version'
Install-First
Check 'setup succeeds' ((Install) -eq 0)
$window = Open-App
Start-Sleep 4
Picture 'after-update'
Close-App $window
Check 'the settings file is the same as before' ((Text) -ceq $before -and -not (Is-Locked))
Check 'nothing is left to undo' (-not (Test-Path "$own\game-settings-*.ini"))
Check 'uninstall succeeds' ((Uninstall) -eq 0)
Check-Gone
Check 'the settings file is still the same' ((Text) -ceq $before -and -not (Is-Locked))
Remove-Item "$local\VALORANT" -Recurse -Force
'All good.'
