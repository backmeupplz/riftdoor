# Riftdoor installer for Windows: irm https://riftdoor.com/install.ps1 | iex
# Puts the latest riftdoor.exe in Program Files\Riftdoor and on the PATH. Run it again to update.
& {
  $ErrorActionPreference = 'Stop'
  $ProgressPreference = 'SilentlyContinue' # the bar makes Windows PowerShell's downloads many times slower

  # The release key: SHA256SUMS must carry its signature, so whoever replaces a release's files can only offer an older
  # release, and an update to one of those is refused.
  $key = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIB+dsBtwksLkxkIk8xB+54L2QUkQ8yYXLb5zE4jYMR/m'
  $base = 'https://github.com/backmeupplz/riftdoor/releases/latest/download'
  if (-not [Environment]::Is64BitProcess) { throw 'This is the 32-bit PowerShell: open the one without (x86) in its name.' }
  $target = switch ($env:PROCESSOR_ARCHITECTURE) {
    'AMD64' { 'x86_64-pc-windows-gnu' }
    'ARM64' { 'aarch64-pc-windows-gnullvm' }
    default { throw "Riftdoor has no binary for $env:PROCESSOR_ARCHITECTURE." }
  }
  $me = New-Object Security.Principal.WindowsPrincipal ([Security.Principal.WindowsIdentity]::GetCurrent())
  if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Riftdoor installs for the whole computer: run this in a terminal opened as administrator.'
  }
  $keygen = "$([Environment]::SystemDirectory)\OpenSSH\ssh-keygen.exe"
  if (-not (Test-Path $keygen)) {
    throw 'The installer checks the release''s signature with ssh-keygen. Add "OpenSSH Client" in Settings, System, Optional features, and run this again.'
  }

  $dir = "$env:ProgramFiles\Riftdoor"
  $file = "riftdoor-$target.tar.gz"
  # Where only administrators can write, so nothing changes between being checked and being installed.
  $tmp = "$dir\install-$PID"
  New-Item -ItemType Directory -Force $tmp | Out-Null
  try {
    Write-Host "downloading $base/$file"
    foreach ($f in $file, 'SHA256SUMS', 'SHA256SUMS.sig') { Invoke-WebRequest -UseBasicParsing "$base/$f" -OutFile "$tmp\$f" }
    [IO.File]::WriteAllText("$tmp\signers", "release@riftdoor.com $key`n")
    $check = Start-Process $keygen -ArgumentList '-Y verify -f signers -I release@riftdoor.com -n riftdoor-release -s SHA256SUMS.sig' `
      -WorkingDirectory $tmp -RedirectStandardInput "$tmp\SHA256SUMS" -RedirectStandardOutput "$tmp\out" -RedirectStandardError "$tmp\err" -NoNewWindow -Wait -PassThru
    if ($check.ExitCode -ne 0) {
      throw 'The release isn''t signed by the Riftdoor release key (this check needs OpenSSH 8.1 or newer), so nothing was installed.'
    }
    $want = Get-Content "$tmp\SHA256SUMS" | Where-Object { $_ -match "^([0-9a-f]{64})  $([regex]::Escape($file))$" } | ForEach-Object { $Matches[1] }
    if (-not $want -or $want -ne (Get-FileHash -Algorithm SHA256 "$tmp\$file").Hash) {
      throw "$file doesn't match the release's SHA256SUMS, so nothing was installed."
    }
    & "$([Environment]::SystemDirectory)\tar.exe" -xzf "$tmp\$file" -C $tmp riftdoor.exe
    if ($LASTEXITCODE -ne 0) { throw "$file can't be unpacked, so nothing was installed." }
    $new = (& "$tmp\riftdoor.exe" version) -replace '^riftdoor '
    if (-not $new) { throw 'The new riftdoor.exe doesn''t run on this computer, so nothing was installed.' }
    $old = if (Test-Path "$dir\riftdoor.exe") { (& "$dir\riftdoor.exe" version) -replace '^riftdoor ' }
    if ($old -and [version]$new -lt [version]$old) {
      throw "The release offered is $new, but $dir\riftdoor.exe is already $old, so nothing was installed. To go back anyway, delete it first."
    }

    # A running riftdoor keeps the file it started with, which can be renamed but not replaced.
    Remove-Item "$dir\riftdoor.old*.exe" -ErrorAction SilentlyContinue
    $aside = "$dir\riftdoor.old$([guid]::NewGuid()).exe"
    if (Test-Path "$dir\riftdoor.exe") { Move-Item "$dir\riftdoor.exe" $aside }
    try { Move-Item "$tmp\riftdoor.exe" "$dir\riftdoor.exe" } catch {
      Move-Item $aside "$dir\riftdoor.exe" -ErrorAction SilentlyContinue
      throw
    }
  } finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
  }

  # The PATH as it is written, with its %variables%, which [Environment] would replace by their values.
  $env_ = 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
  $path = (Get-Item $env_).GetValue('Path', '', 'DoNotExpandEnvironmentNames')
  if (($path -split ';') -notcontains $dir) {
    Set-ItemProperty $env_ Path "$($path.TrimEnd(';'));$dir" -Type ExpandString
    [Environment]::SetEnvironmentVariable('RIFTDOOR_INSTALLED', $null, 'Machine') # tells running programs to read it again
  }
  if (($env:Path -split ';') -notcontains $dir) { $env:Path += ";$dir" }

  Write-Host "installed $(& "$dir\riftdoor.exe" version) to $dir"
  if (Get-Service riftdoor -ErrorAction SilentlyContinue) {
    Write-Host 'restart it with: riftdoor install'
  } else {
    Write-Host 'next, in this terminal: riftdoor signup   (or: riftdoor login)'
  }
}
