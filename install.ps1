# R-REL-16. Offline tests set VELME_INSTALL_BASE_URL=file:///... (contains v<version>/).
param(
    [string]$Version = $env:VELME_VERSION,
    [string]$Dir = $env:VELME_INSTALL,
    [switch]$Help
)

& {
    $ErrorActionPreference = 'Stop'
    if ($Help) {
        Write-Output 'Usage: install.ps1 [-Version <version>] [-Dir <install root>]'
        return
    }
    $arch = $env:PROCESSOR_ARCHITEW6432
    if (!$arch) { $arch = $env:PROCESSOR_ARCHITECTURE }
    if ($env:OS -ne 'Windows_NT' -or $arch -ne 'AMD64') {
        throw 'Supported: x64 Windows. Try cargo install --git https://github.com/velme-lang/velme velme-cli --locked'
    }
    if (!$Dir) { $Dir = Join-Path $env:USERPROFILE '.velme' }

    function Get-Asset([uri]$Url, [string]$Path) {
        if ($Url.IsFile -and !$Url.IsUnc) {
            [IO.File]::Copy($Url.LocalPath, $Path)
            return
        }
        for ($hop = 0; $hop -lt 4; $hop++) {
            if ($Url.Scheme -ne 'https' -or !$Url.IsDefaultPort -or $Url.UserInfo -or
                $Url.Host -notin @('github.com', 'api.github.com', 'objects.githubusercontent.com', 'release-assets.githubusercontent.com')) {
                throw 'Unsupported download host'
            }
            $request = [Net.Http.HttpRequestMessage]::new([Net.Http.HttpMethod]::Get, $Url)
            try {
                if ($Url.Host -eq 'api.github.com' -and $env:GITHUB_TOKEN) {
                    $request.Headers.Authorization = [Net.Http.Headers.AuthenticationHeaderValue]::new('Bearer', $env:GITHUB_TOKEN)
                }
                $response = $client.SendAsync($request).GetAwaiter().GetResult()
            } finally {
                $request.Dispose()
            }
            try {
                if ([int]$response.StatusCode -in 301,302,303,307,308) {
                    $Url = [uri]::new($Url, $response.Headers.Location)
                    continue
                }
                $null = $response.EnsureSuccessStatusCode()
                [IO.File]::WriteAllBytes($Path, $response.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult())
                return
            } finally {
                $response.Dispose()
            }
        }
        throw 'Too many redirects'
    }

    Add-Type -AssemblyName System.Net.Http
    $handler = [Net.Http.HttpClientHandler]::new()
    $handler.AllowAutoRedirect = $false
    $client = [Net.Http.HttpClient]::new($handler)
    $client.Timeout = [TimeSpan]::FromSeconds(120)
    $client.DefaultRequestHeaders.UserAgent.ParseAdd('velme-installer')
    $previousTls = [Net.ServicePointManager]::SecurityProtocol
    $tmp = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
    $stage = $null
    try {
        if ($PSVersionTable.PSVersion.Major -eq 5) {
            [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        }
        $null = New-Item -ItemType Directory -Path $tmp
        if (!$Version) {
            Get-Asset 'https://api.github.com/repos/velme-lang/velme/releases?per_page=1' "$tmp/releases"
            $Version = @(Get-Content -Raw "$tmp/releases" | ConvertFrom-Json)[0].tag_name
        }
        $Version = $Version -creplace '^v', ''
        if ($Version -cnotmatch '\A[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?\z') { throw 'Invalid release version' }
        $repo = 'https://github.com/velme-lang/velme'
        $base = $env:VELME_INSTALL_BASE_URL
        if (!$base) { $base = "$repo/releases/download" }
        $base = "$base/v$Version"
        $name = "velme-$Version-x86_64-pc-windows-msvc"
        $archive = "$tmp/$name.zip"
        Get-Asset "$base/$name.zip" $archive
        Get-Asset "$base/SHA256SUMS" "$tmp/SHA256SUMS"
        $pattern = '^([0-9a-fA-F]{64})  ' + [regex]::Escape("$name.zip") + '$'
        $lines = @(Get-Content "$tmp/SHA256SUMS" | Where-Object { $_ -cmatch $pattern })
        if ($lines.Count -ne 1) { throw "Missing or duplicate checksum for $name.zip" }
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $archive).Hash -ne $lines[0].Substring(0,64)) {
            throw "Checksum mismatch for $name.zip"
        }
        if (Get-Command cosign -CommandType Application -ErrorAction SilentlyContinue) {
            Get-Asset "$base/velme-$Version.sigstore.json" "$tmp/bundle"
            cosign verify-blob-attestation --new-bundle-format --bundle "$tmp/bundle" `
                --certificate-identity "$repo/.github/workflows/release.yml@refs/tags/v$Version" `
                --certificate-oidc-issuer https://token.actions.githubusercontent.com `
                --type slsaprovenance1 $archive
            if ($LASTEXITCODE) { throw 'Sigstore verification failed' }
        } else {
            Write-Output 'cosign unavailable, skipped Sigstore verification'
        }
        Expand-Archive -LiteralPath $archive -DestinationPath "$tmp/unpacked"
        $bin = (New-Item -ItemType Directory -Force -Path (Join-Path $Dir 'bin')).FullName
        $exe = Join-Path $bin 'velme.exe'
        $stage = Join-Path $bin ([IO.Path]::GetRandomFileName() + '.exe')
        [IO.File]::Copy("$tmp/unpacked/$name/velme.exe", $stage)
        & $stage --version | Out-Null
        if ($LASTEXITCODE) { throw 'Staged velme --version failed' }
        if ([IO.File]::Exists($exe)) {
            [IO.File]::Replace($stage, $exe, "$stage.bak")
            [IO.File]::Delete("$stage.bak")
        } else {
            [IO.File]::Move($stage, $exe)
        }
        $key = Get-Item -LiteralPath HKCU:\Environment
        $userPath = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
        $entries = $userPath -split ';' | ForEach-Object {
            [Environment]::ExpandEnvironmentVariables($_).TrimEnd([char[]]'\/')
        }
        if ($entries -notcontains $bin.TrimEnd([char[]]'\/')) {
            $kind = if ($key.GetValueNames() -contains 'Path') { $key.GetValueKind('Path') } else { 'ExpandString' }
            $newPath = (@($userPath, $bin) | Where-Object { $_ }) -join ';'
            $null = New-ItemProperty -LiteralPath HKCU:\Environment -Name Path -Value $newPath -PropertyType $kind -Force
            try {
                if (-not ('VelmeEnvironment' -as [type])) {
                    Add-Type -ErrorAction Stop -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class VelmeEnvironment {
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr SendMessageTimeout(IntPtr hwnd, uint msg, UIntPtr wParam,
        string lParam, uint flags, uint timeout, out UIntPtr result);

    public static void Broadcast() {
        const int HWND_BROADCAST = 0xffff, WM_SETTINGCHANGE = 0x001a, SMTO_ABORTIFHUNG = 0x0002;
        UIntPtr result;
        if (SendMessageTimeout(new IntPtr(HWND_BROADCAST), WM_SETTINGCHANGE, UIntPtr.Zero,
            "Environment", SMTO_ABORTIFHUNG, 5000, out result) == IntPtr.Zero) {
            throw new InvalidOperationException();
        }
    }
}
'@
                }
                [VelmeEnvironment]::Broadcast()
            } catch {
                Write-Warning "Could not notify running programs of the PATH change; open a new terminal."
            }
            Write-Output "Added $bin to your user PATH. Open a new terminal (restart Windows Terminal if velme is not found)."
        }
        $processEntries = $env:Path -split ';' | ForEach-Object {
            [Environment]::ExpandEnvironmentVariables($_).TrimEnd([char[]]'\/')
        }
        if ($processEntries -notcontains $bin.TrimEnd([char[]]'\/')) {
            $env:Path = (@($bin, $env:Path) | Where-Object { $_ }) -join ';'
        }
        & $exe --version
        if ($LASTEXITCODE) { throw 'velme --version failed' }
    } finally {
        if ($PSVersionTable.PSVersion.Major -eq 5) {
            [Net.ServicePointManager]::SecurityProtocol = $previousTls
        }
        $client.Dispose()
        if ($stage) { [IO.File]::Delete($stage) }
        Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }
}
