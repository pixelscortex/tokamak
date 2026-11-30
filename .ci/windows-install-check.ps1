# Installs a published Windows desktop build the way a member does, opens it,
# and checks that the app and its Runner behave as an installed program.
#
#   pwsh .ci/windows-install-check.ps1 <installer.exe> <evidence folder>
#
# The evidence folder receives a screenshot and the Runner's log tail.
param(
  [Parameter(Mandatory)][string]$Installer,
  [Parameter(Mandatory)][string]$Evidence
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Evidence | Out-Null

function Wait-Until([string]$What, [int]$Seconds, [scriptblock]$Check) {
  $deadline = (Get-Date).AddSeconds($Seconds)
  while ((Get-Date) -lt $deadline) {
    $value = & $Check
    if ($value) { return $value }
    Start-Sleep -Milliseconds 500
  }
  throw "Timed out after $Seconds s waiting for: $What"
}

function Get-Named([string]$Name) {
  Get-CimInstance Win32_Process -Filter "Name = '$Name'"
}

# 1. Install without prompts. NSIS installs for the current user by default.
$install = Start-Process -FilePath $Installer -ArgumentList '/S' -Wait -PassThru
if ($install.ExitCode -ne 0) { throw "Installer exited with $($install.ExitCode)" }

$uninstallKeys = @(
  'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*',
  'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*'
)
$entry = Get-ItemProperty $uninstallKeys -ErrorAction SilentlyContinue |
  Where-Object { $_.DisplayName -eq 'Tokamaq' } | Select-Object -First 1
if (-not $entry) { throw 'Tokamaq is not registered as an installed program' }
$folder = $entry.InstallLocation.Trim('"')
Write-Output "Installed $($entry.DisplayName) $($entry.DisplayVersion) in $folder"
Get-ChildItem $folder | Format-Table Name, Length

# 2. The Runner and plugin host must sit beside the app.
$sidecars = 'tokamaq-runner.exe', 'tokamaq-plugin-host.exe'
foreach ($name in $sidecars) {
  if (-not (Test-Path (Join-Path $folder $name))) { throw "$name is missing from the install" }
}
$app = Get-ChildItem $folder -Filter *.exe |
  Where-Object { $_.Name -notin $sidecars -and $_.Name -notlike 'uninstall*' } |
  Select-Object -First 1
if (-not $app) { throw 'The app executable is missing from the install' }

# 3. Open the app. It must stay up, show a window and start its Runner.
$process = Start-Process -FilePath $app.FullName -PassThru
$runner = Wait-Until 'the app to start its Runner' 60 {
  if ($process.HasExited) { throw "The app exited with $($process.ExitCode)" }
  Get-Named 'tokamaq-runner.exe' | Where-Object ParentProcessId -eq $process.Id
}
Write-Output "Runner process $($runner.ProcessId) started by app process $($process.Id)"

$window = Wait-Until 'the app window' 60 {
  $process.Refresh()
  if ($process.HasExited) { throw "The app exited with $($process.ExitCode)" }
  if ($process.MainWindowHandle -ne 0) { $process.MainWindowTitle + ' ' }
}
Write-Output "Window title: $window"

# The Runner publishes runner.json once its store is locked and it is serving.
$data = Join-Path $env:LOCALAPPDATA 'pixelscortex'
$published = Wait-Until 'the Runner to publish runner.json' 60 {
  Get-ChildItem $data -Recurse -Filter runner.json -ErrorAction SilentlyContinue | Select-Object -First 1
}
Write-Output "Runner published $($published.FullName)"

# The Runner is a console program. A window of its own would be a visible terminal.
if ((Get-Process -Id $runner.ProcessId).MainWindowHandle -ne 0) {
  throw 'The Runner opened a console window'
}

# Let the first screen render, then keep a picture of it.
Start-Sleep -Seconds 10
try {
  Add-Type -AssemblyName System.Windows.Forms, System.Drawing
  $bounds = [System.Windows.Forms.SystemInformation]::VirtualScreen
  $bitmap = [System.Drawing.Bitmap]::new($bounds.Width, $bounds.Height)
  $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
  $graphics.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
  $bitmap.Save((Join-Path $Evidence 'desktop.png'))
  Write-Output 'Saved a screenshot of the desktop'
} catch {
  Write-Warning "No screenshot: $_"
}
Get-ChildItem $data -Recurse -Filter *.log -ErrorAction SilentlyContinue | ForEach-Object {
  Get-Content $_.FullName -Tail 200 | Set-Content (Join-Path $Evidence $_.Name)
}
$process.Refresh()
if ($process.HasExited) { throw "The app exited with $($process.ExitCode)" }
if (-not (Get-Process -Id $runner.ProcessId -ErrorAction SilentlyContinue)) {
  throw 'The Runner stopped while the app was open'
}

# 4. Use the window buttons in the top strip, as a person would.
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$automation = [System.Windows.Automation.AutomationElement]
$frame = $automation::FromHandle($process.MainWindowHandle)
function Press([string]$Name) {
  $named = [System.Windows.Automation.PropertyCondition]::new($automation::NameProperty, $Name)
  $button = Wait-Until "the $Name button" 30 {
    $frame.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $named)
  }
  $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
}
function Wait-State([string]$State) {
  Wait-Until "the window to be $State" 10 {
    $pattern = $frame.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern)
    "$($pattern.Current.WindowVisualState)" -eq $State
  } | Out-Null
  Write-Output "Window is $State"
}
Press 'Maximize or restore'; Wait-State 'Maximized'
Press 'Maximize or restore'; Wait-State 'Normal'
Press 'Minimize'; Wait-State 'Minimized'
# Close asks plugins whether work is running. Nothing is, so the app quits.
Press 'Close'
Wait-Until 'Close to quit the app and its Runner' 20 {
  $process.Refresh()
  $process.HasExited -and -not ($sidecars | ForEach-Object { Get-Named $_ })
} | Out-Null
Write-Output 'Close quit the app and stopped the Runner'

# 5. Open it again and end only the app, as a crash would. Its job object must take the Runner too.
$process = Start-Process -FilePath $app.FullName -PassThru
Wait-Until 'the app to start its Runner again' 60 {
  if ($process.HasExited) { throw "The app exited with $($process.ExitCode)" }
  Get-Named 'tokamaq-runner.exe' | Where-Object ParentProcessId -eq $process.Id
} | Out-Null
Stop-Process -Id $process.Id -Force
Wait-Until 'the Runner and plugin host to stop with the app' 20 {
  -not ($sidecars | ForEach-Object { Get-Named $_ })
} | Out-Null
Write-Output 'The Runner stopped with the app'

# 6. Uninstall, and confirm the program is gone.
$uninstaller = Get-ChildItem $folder -Filter 'uninstall*.exe' | Select-Object -First 1
if (-not $uninstaller) { throw 'The uninstaller is missing from the install' }
# NSIS uninstallers copy themselves to a temp folder; _?= makes this one wait.
$removal = Start-Process -FilePath $uninstaller.FullName -ArgumentList '/S', "_?=$folder" -Wait -PassThru
if ($removal.ExitCode -ne 0) { throw "Uninstaller exited with $($removal.ExitCode)" }
if (Test-Path $app.FullName) { throw 'The app is still present after uninstalling' }
Write-Output 'Uninstalled'
