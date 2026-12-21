# Installs ssoxy for the current user on Windows, with no administrator rights:
#
#   irm https://ssoxy.felipecrs.com/install.ps1 | iex
#
# It downloads one release archive from GitHub, checks it, and unpacks it into
# %LOCALAPPDATA%\Programs\ssoxy. It never runs the program it installs or changes your PATH.
#
# Environment:
#   SSOXY_VERSION      a release to install, such as 0.16.0 (default: the latest)
#   SSOXY_INSTALL_DIR  where to put ssoxy.exe (default: %LOCALAPPDATA%\Programs\ssoxy)
#
# What it checks, and what each check proves, is in "Release integrity" of
# https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md. This file is
# site/public/install.ps1 in that repository.

# A script block, so that nothing it defines stays in your session, and a failure ends only it:
# `exit` would close the terminal of someone who ran it through `iex`.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'

    $repo = 'felipecrs/ssoxy'
    # The fingerprint of this repository's packslip signer (SECURITY.md, "Release integrity").
    $pin = 'ps1_5cehwyp2ie72heizvy5yvxdo2i'
    $docs = 'https://ssoxy.felipecrs.com/getting-started/install/'

    # Native commands print to stderr, which a script with $ErrorActionPreference = 'Stop' turns
    # into an error in Windows PowerShell. Run one, and return its exit code and output.
    function Invoke-Native {
        $ErrorActionPreference = 'Continue'
        $output = & $args[0] @($args[1..($args.Count - 1)]) 2>&1 | Out-String
        [pscustomobject]@{ Code = $LASTEXITCODE; Output = $output }
    }

    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    switch ($arch) {
        'AMD64' { $arch = 'x86_64' }
        'ARM64' { $arch = 'aarch64' }
        default { throw "install.ps1: there is no ssoxy build for $arch ($docs)" }
    }
    $target = "$arch-pc-windows-msvc"
    $archive = "ssoxy-$target.zip"

    if ($env:SSOXY_VERSION) {
        $tag = 'v' + $env:SSOXY_VERSION.TrimStart('v')
    } else {
        # /releases/latest redirects to /releases/tag/<tag>. Resolving it once keeps the archive
        # and the checksums of one release even if a new one lands in between.
        try {
            $response = Invoke-WebRequest "https://github.com/$repo/releases/latest" -Method Head -UseBasicParsing
        } catch {
            throw "install.ps1: could not find the latest release (is github.com reachable?): $($_.Exception.Message)"
        }
        $base = $response.BaseResponse
        # Windows PowerShell keeps the final address in ResponseUri, PowerShell 7 in the request.
        $final = if ($base.ResponseUri) { $base.ResponseUri } else { $base.RequestMessage.RequestUri }
        $tag = $final.AbsoluteUri.Split('/')[-1]
    }
    if ($tag -notmatch '^v[0-9][0-9A-Za-z.+-]*$') { throw "install.ps1: '$tag' is not a release version" }
    $url = "https://github.com/$repo/releases/download/$tag"

    $dir = if ($env:SSOXY_INSTALL_DIR) { $env:SSOXY_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\ssoxy' }
    $tmp = Join-Path $env:TEMP ('ssoxy-install-' + (New-Guid).Guid)
    New-Item -ItemType Directory -Path $tmp | Out-Null
    try {
        Write-Host "ssoxy $tag, $target"
        try {
            Invoke-WebRequest "$url/$archive" -OutFile "$tmp\$archive" -UseBasicParsing
            Invoke-WebRequest "$url/SHA256SUMS" -OutFile "$tmp\SHA256SUMS" -UseBasicParsing
        } catch {
            throw "install.ps1: could not download from $url (no such release or build?): $($_.Exception.Message)"
        }

        # A checksum fetched from the same place only catches a damaged or truncated download.
        $line = Get-Content "$tmp\SHA256SUMS" | Where-Object { ($_ -split '\s+')[1] -eq $archive } | Select-Object -First 1
        $expected = if ($line) { ($line -split '\s+')[0] } else { '' }
        if ($expected -notmatch '^[0-9a-f]{64}$') { throw "install.ps1: SHA256SUMS has no digest for $archive" }
        $actual = (Get-FileHash "$tmp\$archive" -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -ne $expected) {
            throw "install.ps1: the SHA-256 of $archive is $actual, not the $expected the release lists. Nothing was installed."
        }
        Write-Host "checked: SHA-256 matches the release's SHA256SUMS"

        # Who built it, and that the signature is for this release and not an older signed one. A
        # failure stops the install; a missing or broken tool (a mise shim with no version set) only
        # says so.
        if ((Get-Command packslip -ErrorAction SilentlyContinue) -and ((Invoke-Native packslip --version).Code -eq 0)) {
            Invoke-WebRequest "$url/packslip.sigstore.json" -OutFile "$tmp\packslip.sigstore.json" -UseBasicParsing
            $result = Invoke-Native packslip verify "$tmp\packslip.sigstore.json" --pin $pin --artifact "$tmp\$archive"
            if ($result.Code -ne 0) {
                Write-Host $result.Output
                throw "install.ps1: packslip could not verify $archive. Nothing was installed. The plain commands at $docs skip this check."
            }
            if ($result.Output -notmatch "(?m)^ok: github\.com/$([regex]::Escape($repo)) $([regex]::Escape($tag.Substring(1))) ") {
                throw "install.ps1: the signature is for another release than $tag. Nothing was installed."
            }
            Write-Host "checked: signed packslip, pinned to this repository and to $tag (packslip verify)"
        } elseif ((Get-Command gh -ErrorAction SilentlyContinue) -and ((Invoke-Native gh auth status).Code -eq 0) -and ((Invoke-Native gh attestation verify --help).Output -match '--source-ref')) {
            $result = Invoke-Native gh attestation verify "$tmp\$archive" -R $repo --signer-workflow "$repo/.github/workflows/ci.yaml" --source-ref "refs/tags/$tag"
            if ($result.Code -ne 0) {
                Write-Host $result.Output
                throw "install.ps1: gh could not verify the build provenance of $archive. Nothing was installed. The plain commands at $docs skip this check."
            }
            Write-Host "checked: build provenance from this repository's release workflow and $tag (gh attestation verify)"
        } else {
            Write-Host 'not checked: who built it. Install packslip, or sign in to a recent gh, to check that too.'
        }

        New-Item -ItemType Directory -Force $dir | Out-Null
        $exe = Join-Path $dir 'ssoxy.exe'
        $old = Join-Path $dir 'ssoxy.old.exe'
        # A running ssoxy.exe (the browser's host for the extension, an MCP host's server) can be
        # renamed but not overwritten, so move it aside first and delete it later.
        $moved = $false
        if (Test-Path $exe) {
            Remove-Item $old -ErrorAction SilentlyContinue
            try {
                Rename-Item $exe 'ssoxy.old.exe'
                $moved = $true
            } catch {
                throw "install.ps1: could not replace $exe, and $old is still in use. Close your browser and your MCP hosts, then run this again."
            }
        }
        try {
            Expand-Archive -Path "$tmp\$archive" -DestinationPath $dir -Force
        } catch {
            if ($moved -and -not (Test-Path $exe)) { Move-Item $old $exe }
            throw "install.ps1: could not unpack $archive into ${dir}: $($_.Exception.Message)"
        }
        Write-Host "installed: $exe"
        if ($moved) { Write-Host "note: $old is the program that was running. Delete it once the browser and your MCP hosts have closed." }
    } finally {
        Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }

    $onPath = ($env:Path -split ';') | Where-Object { $_.TrimEnd('\') -eq $dir.TrimEnd('\') }
    if ($onPath) {
        $first = Get-Command ssoxy -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($first -and $first.Source -ne $exe) { Write-Host "note: $($first.Source) comes first on your PATH, so a new terminal runs that one." }
    } else {
        Write-Host ''
        Write-Host "$dir is not on your PATH. Add it for your user, then open a new terminal:"
        Write-Host "  [Environment]::SetEnvironmentVariable('Path', [Environment]::GetEnvironmentVariable('Path', 'User') + ';$dir', 'User')"
        Write-Host 'To use it in this window only:'
        Write-Host "  `$env:Path += ';$dir'"
    }
    Write-Host ''
    Write-Host "Next, register the extension's host with your browser (chrome, edge, brave, brave-origin or chromium):"
    Write-Host '  ssoxy setup --browser chrome'
    Write-Host 'then add the extension: https://ssoxy.felipecrs.com/getting-started/extension/'
}
