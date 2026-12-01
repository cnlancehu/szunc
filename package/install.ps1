& {
    $ErrorActionPreference = 'Stop'
    $version = '__VERSION__'
    $base = "https://git.lance.hk/Lance/szunc-releases/releases/download/$version"
    $installDir = Join-Path $env:LOCALAPPDATA 'Programs\SZUNC'
    $exe = Join-Path $installDir 'szunc.exe'

    $arch = $env:PROCESSOR_ARCHITEW6432
    if (-not $arch) { $arch = $env:PROCESSOR_ARCHITECTURE }
    switch ($arch) {
        'AMD64' { $asset = 'szunc-windows-x64.exe' }
        'ARM64' { $asset = 'szunc-windows-arm64.exe' }
        default { throw "Unsupported processor architecture: $arch" }
    }

    New-Item -ItemType Directory -Path $installDir -Force | Out-Null
    $tmp = Join-Path $installDir ('.install-' + [Guid]::NewGuid().ToString('N') + '.exe')

    Write-Host "Installing SZUNC $version to $installDir"
    try {
        curl.exe -fL --proto '=https' --proto-redir '=https' "$base/$asset" -o $tmp
        if ($LASTEXITCODE -ne 0) { throw "Download failed (curl exit code $LASTEXITCODE)." }
        Unblock-File -LiteralPath $tmp
        Move-Item -LiteralPath $tmp -Destination $exe -Force
    } finally {
        if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force }
    }

    $desktop = [Environment]::GetFolderPath('DesktopDirectory')
    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut((Join-Path $desktop 'SZUNC.lnk'))
    $link.TargetPath = $exe
    $link.WorkingDirectory = $installDir
    $link.IconLocation = "$exe,0"
    $link.Save()

    Write-Host "Installed at $exe"
    try {
        Start-Process -FilePath $exe -WorkingDirectory $installDir
    } catch {}
}
