# Installs Cairn on Windows. Nothing here needs administrator rights.
#
#   irm https://cunilab.github.io/cairn-memory/install.ps1 | iex
#
# From the docs it brings the newest version and starts the server with `cairn up`, or updates it. With options:
#
#   & ([scriptblock]::Create((irm https://cunilab.github.io/cairn-memory/install.ps1))) --domain cairn.example.com
#
# A server of Cairn serves the same script with its own version and address in it: then it connects this computer
# to that server.

# One function, called in the last line: a download that broke off runs nothing. It throws and never exits,
# because that would close the person's window.
function Install-Cairn {
  $server = ''
  $version = ''

  $ErrorActionPreference = 'Stop'
  # Windows PowerShell draws its progress so slowly that the download takes minutes.
  $ProgressPreference = 'SilentlyContinue'
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

  $releases = 'https://github.com/cunilab/cairn-memory/releases'
  # Only for tests, and only this computer: nobody can send the download somewhere else.
  if ($env:CAIRN_RELEASES -like 'http://127.0.0.1:*') { $releases = $env:CAIRN_RELEASES }

  if (-not [Environment]::Is64BitOperatingSystem) { throw 'cairn: there is no Cairn for Windows with 32 bits' }
  $asset = 'cairn-x86_64-pc-windows-msvc.exe'

  if (-not $version) {
    # GitHub leads /latest to /tag/v0.2.0. Where the address stands depends on the PowerShell.
    try { $page = (Invoke-WebRequest "$releases/latest" -UseBasicParsing).BaseResponse }
    catch { throw "cairn: can't reach $releases. Nothing was installed" }
    $at = if ($page.ResponseUri) { $page.ResponseUri } else { $page.RequestMessage.RequestUri }
    $version = ("$at" -split '/tag/')[-1]
  }
  if ($version -notmatch '^v\d+\.\d+\.\d+$') { throw "cairn: no version found at $releases. Nothing was installed" }

  $work = Join-Path ([IO.Path]::GetTempPath()) "cairn-$([guid]::NewGuid())"
  New-Item -ItemType Directory $work | Out-Null
  try {
    foreach ($file in $asset, 'SHA256SUMS') {
      try { Invoke-WebRequest "$releases/download/$version/$file" -OutFile (Join-Path $work $file) -UseBasicParsing }
      catch { throw "cairn: can't load $file of $version. Nothing was installed" }
    }
    $new = Join-Path $work $asset
    $wanted = Get-Content (Join-Path $work 'SHA256SUMS') | ForEach-Object {
      $sum, $name = $_ -split '\s+\*?', 2
      if ($name -eq $asset) { $sum }
    } | Select-Object -First 1
    if (-not $wanted -or (Get-FileHash $new -Algorithm SHA256).Hash -ne $wanted) {
      throw 'cairn: the checksum is wrong. Nothing was installed'
    }
    Write-Host 'Checksum matches'
    if ((& $new --version) -ne "cairn $($version.Substring(1))") { throw "cairn: this cairn doesn't run here. Nothing was installed" }

    $folder = Join-Path $env:LOCALAPPDATA 'cairn\bin'
    $place = Join-Path $folder 'cairn.exe'
    New-Item -ItemType Directory -Force $folder | Out-Null
    if (Test-Path $place) {
      # Windows lets nobody write over a program that runs, but it can get another name.
      # The next `cairn` takes the old one away.
      Move-Item -Force $place "$place.old-$([DateTimeOffset]::UtcNow.ToUnixTimeSeconds())"
    }
    Move-Item -Force $new $place
  } finally {
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
  }

  if (($env:Path -split ';') -notcontains $folder) { $env:Path = "$folder;$env:Path" }
  # Read without filling in names such as %USERPROFILE%, and written back the same way.
  $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
  $path = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
  if (($path -split ';') -notcontains $folder) {
    $key.SetValue('Path', (@($folder) + ($path -split ';' | Where-Object { $_ }) -join ';'), 'ExpandString')
    # This tells the programs that run that something changed.
    [Environment]::SetEnvironmentVariable('CAIRN_PATH_CHANGED', $null, 'User')
    Write-Host 'New terminals find the command cairn'
  }
  $key.Close()

  if ($server) { & $place setup $server --agent --all --yes } else { & $place up @args }
  if ($LASTEXITCODE) { throw "cairn ended with $LASTEXITCODE" }
}

Install-Cairn @args
