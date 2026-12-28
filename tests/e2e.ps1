# The packaged binary, the installer, Scoop and the service on Windows, on a machine that may be thrown away. As an administrator:
#
#   tests/e2e.ps1 DIST     DIST has what packaging/build.sh makes, SHA256SUMS.sig, key.pub, the key that made it, and
#                          riftdoor.json, Scoop's manifest with this machine's address in it.
#                          Port 8008 serves it and 8080 is Riftdoor's server.
param([Parameter(Mandatory)] $dist)
$ErrorActionPreference = 'Stop'
$dir = "$env:ProgramFiles\Riftdoor"
$env:RIFTDOOR_INSECURE = 1
$tmp = New-Item -ItemType Directory "$env:TEMP\rde2e-$PID"

function fail($what) {
  Write-Host "FAILED: $what"
  & "$dir\riftdoor.exe" exit off # or nobody hears of it
  Get-Content "$dir\riftdoor.log", "$dir\status.json", "$tmp\web*", "$tmp\server", "$tmp\server2" -ErrorAction SilentlyContinue | Write-Host
  Get-Service riftdoor -ErrorAction SilentlyContinue | Format-List | Out-String | Write-Host
  exit 1
}
function check($what, [scriptblock] $is) { if (& $is) { Write-Host "ok: $what" } else { fail $what } }
function try_($seconds, $what, [scriptblock] $is) {
  for ($i = 0; $i -lt $seconds; $i++) {
    if (& $is) { Write-Host "ok: $what"; return }
    Start-Sleep 1
  }
  fail $what
}
function rift { # a riftdoor command that must work
  $out = $input | & "$dir\riftdoor.exe" @args
  if ($LASTEXITCODE -ne 0) { fail "riftdoor $args" }
  $out
}
function online { curl.exe -sko NUL -m 5 https://1.1.1.1; $LASTEXITCODE -eq 0 }
# How many filters Windows has stored for the time before its packet filter runs, not whether it uses them. The number is that group's in windows.rs.
function at_boot {
  $kept = (Get-Item HKLM:\SYSTEM\CurrentControlSet\Services\BFE\Parameters\Policy\Persistent\Filter).GetValueNames()
  @($kept -like '{5b0d7c2e-9a41-4f63-8c1d-7269667404*').Count
}
function no_reports { # whether Windows' error reports leave Riftdoor out
  (Get-Item 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting\ExcludedApplications' -ErrorAction SilentlyContinue).Property -contains 'riftdoor.exe'
}
function service_pid { (Get-CimInstance Win32_Service -Filter "Name='riftdoor'").ProcessId }
function address { (Get-NetIPAddress -InterfaceAlias Riftdoor -AddressFamily IPv4 -ErrorAction SilentlyContinue).IPAddress -match '^10\.213\.' }

$started = @()
try {
  $started += Start-Process python "-m http.server 8008 --bind 127.0.0.1 --directory `"$dist`"" -PassThru -RedirectStandardError "$tmp\web" -RedirectStandardOutput "$tmp\web2"
  Start-Sleep 3
  $theirs = (Get-Content -Raw "$PSScriptRoot\..\docs\install.ps1").Replace('https://github.com/backmeupplz/riftdoor/releases/latest/download', 'http://127.0.0.1:8008')
  $ours = $theirs -replace "key = '.*'", "key = '$((Get-Content "$dist\key.pub") -replace '^(\S+ \S+).*', '$1')'"
  check 'files signed by another key are refused' {
    try { Invoke-Expression $theirs; $false } catch { "$_" -match "isn't signed" -and -not (Get-ChildItem $dir) }
  }
  Invoke-Expression $ours
  check 'installed, and on the PATH' { (Get-Command riftdoor).Source -eq "$dir\riftdoor.exe" }
  check 'for new terminals too' { [Environment]::GetEnvironmentVariable('Path', 'Machine') -match 'Riftdoor' }

  $env:RIFTDOOR_ADDR = '127.0.0.1:8080'
  $env:RIFTDOOR_DB = "$tmp\server.db"
  $started += Start-Process "$dir\riftdoor.exe" serve -PassThru -RedirectStandardError "$tmp\server" -RedirectStandardOutput "$tmp\server2"
  Start-Sleep 2
  'correct-horse-battery' | rift signup me@example.com --server http://127.0.0.1:8080 --name win
  check 'only administrators read the key' {
    (Get-Acl "$dir\state.json").Sddl -match '^O:BAG:\S+?D:P(AI)?\(A;;FA;;;SY\)\(A;;FA;;;BA\)$'
  }
  check 'nobody else writes beside it' {
    -not ((Get-Acl $dir).Access | Where-Object {
        # The number is every right to change something.
        "$($_.IdentityReference)" -notmatch 'SYSTEM|Administrators|TrustedInstaller|CREATOR OWNER' -and ([int]$_.FileSystemRights -band 0x500D0156)
      })
  }
  rift install
  try_ 20 'the service has its address' { address }
  check 'a crash is not reported with the keys' { no_reports }
  try_ 20 'everyone sees the status' { (rift status) -match 'win .*10\.213\..*this device' }
  check 'being an exit is refused' { cmd /c 'riftdoor offer-exit on 2>nul'; $LASTEXITCODE -ne 0 }

  $was = service_pid
  Stop-Process -Force $was
  try_ 30 'killed, it comes back' { (service_pid) -notin 0, $was -and (address) }
  $was = service_pid
  Invoke-Expression $ours
  Invoke-Expression $ours # again, with the first one still running
  check 'an update leaves the running one alone' { (service_pid) -eq $was }
  rift install
  try_ 20 'and install starts the new one' { (service_pid) -notin 0, $was -and (address) }

  check 'online, before there is an exit' { (online) -and (at_boot) -eq 0 }
  rift uninstall
  $state = Get-Content -Raw "$dir\state.json" | ConvertFrom-Json
  $state | Add-Member -Force exit (@(7) * 32) # the key of a device that isn't there
  [IO.File]::WriteAllText("$dir\state.json", (ConvertTo-Json -Depth 9 $state))
  rift install
  try_ 20 'with an exit chosen, nothing goes around it' { -not (online) }
  check 'without a complaint' { -not (Select-String 'packet filter' "$dir\riftdoor.log") }
  check 'and nothing will while Windows starts' { (at_boot) -eq 8 }
  $was = service_pid
  Stop-Process -Force $was
  check 'nor when Riftdoor is killed' { -not (online) }
  try_ 30 'nor when it is back' { (service_pid) -notin 0, $was -and (address) -and -not (online) }
  Stop-Service riftdoor
  check 'nor when it is stopped' { -not (online) }

  rift uninstall
  check 'without Riftdoor, everything does' { (online) -and (at_boot) -eq 0 }
  check 'uninstall takes everything back' {
    -not (Get-Service riftdoor -ErrorAction SilentlyContinue) -and -not (no_reports) -and -not (address) -and
    -not (Get-NetFirewallRule -DisplayName Riftdoor -ErrorAction SilentlyContinue) -and
    -not (Select-String rift "$env:SystemRoot\System32\drivers\etc\hosts")
  }
  rift logout
  check 'logout forgets the key' { -not (Test-Path "$dir\state.json") }

  # Scoop's is in the user's folder, so the service has to run a copy.
  Move-Item "$dir\riftdoor.exe" "$dir\riftdoor.old.exe" # the server still runs from it
  curl.exe -fsSL --retry 5 -o "$tmp\scoop.ps1" https://get.scoop.sh
  powershell -NoProfile -ExecutionPolicy Bypass -File "$tmp\scoop.ps1" -RunAsAdmin
  $scoop = "$env:USERPROFILE\scoop"
  cmd /c "$scoop\shims\scoop.cmd" install "$dist\riftdoor.json"
  $exe = "$scoop\apps\riftdoor\current\riftdoor.exe"
  check 'Scoop installs it' { (& "$scoop\shims\riftdoor.exe" version) -match '^riftdoor \d' -and (Test-Path $exe) }
  'correct-horse-battery' | & $exe login me@example.com --server http://127.0.0.1:8080 --name win
  & $exe install
  try_ 20 'and it runs in the background' { address }
  check 'as a copy that only administrators can change' { (Get-Process -Id (service_pid)).Path -eq "$dir\riftdoor.exe" }
  $was = service_pid
  & $exe install
  try_ 20 'after an update too' { (service_pid) -notin 0, $was -and (address) }
  & $exe uninstall
  check 'until it is uninstalled' { -not (Get-Service riftdoor -ErrorAction SilentlyContinue) }
  Write-Host 'all passed'
} finally {
  $started | Stop-Process -Force -ErrorAction SilentlyContinue
}
