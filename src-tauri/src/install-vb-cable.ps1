$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
try {
    $source = 'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip'
    $expectedHash = 'BC44E8974191A5A2427D6C979E2DAB08DBB09925F3F435DFA2F0BA3E45B6EB90'
    $archive = Join-Path $PWD.ProviderPath 'driver.zip'
    $extracted = Join-Path $PWD.ProviderPath 'driver'
    Invoke-WebRequest -Uri $source -UseBasicParsing -TimeoutSec 40 -OutFile $archive
    if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $expectedHash) {
        throw 'La descarga no coincide con la version de VB-CABLE verificada.'
    }
    Expand-Archive -LiteralPath $archive -DestinationPath $extracted
    $setupName = if ([Environment]::Is64BitOperatingSystem) { 'VBCABLE_Setup_x64.exe' } else { 'VBCABLE_Setup.exe' }
    $setup = Join-Path $extracted $setupName
    $signature = Get-AuthenticodeSignature -LiteralPath $setup
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch '^CN=BUREL VINCENT') {
        throw 'Windows no pudo verificar la firma del instalador de VB-Audio.'
    }
    $process = Start-Process -FilePath $setup -WorkingDirectory $extracted -Verb RunAs -PassThru -Wait
    if ($process.ExitCode -notin 0, 3010) {
        throw "El instalador de VB-Audio termino con el codigo $($process.ExitCode)."
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
