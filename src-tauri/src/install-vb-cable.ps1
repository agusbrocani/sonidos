param([switch]$VerifyOnly)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
try {
    $expectedHash = 'BC44E8974191A5A2427D6C979E2DAB08DBB09925F3F435DFA2F0BA3E45B6EB90'
    $expectedSubject = 'CN=BUREL VINCENT Entrepreneur individuel, O=BUREL VINCENT Entrepreneur individuel, STREET=21 avenue des Marguerites, L=Eymet, S=Dordogne, C=FR, OID.1.3.6.1.4.1.311.60.2.1.3=FR, SERIALNUMBER=423 734 177, OID.2.5.4.15=Private Organization'
    $allowedThumbprints = @('A77952D93229D0EC36E2543081EEA7D125732B9C')
    $archive = Join-Path $PWD.ProviderPath 'driver.zip'
    $extracted = Join-Path $PWD.ProviderPath 'driver'
    if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $expectedHash) {
        throw 'El paquete incluido no coincide con la version de VB-CABLE verificada.'
    }
    Expand-Archive -LiteralPath $archive -DestinationPath $extracted
    $setupName = if ([Environment]::Is64BitOperatingSystem) { 'VBCABLE_Setup_x64.exe' } else { 'VBCABLE_Setup.exe' }
    $toVerify = if ($VerifyOnly) { 'VBCABLE_Setup_x64.exe', 'VBCABLE_Setup.exe' } else { $setupName }
    foreach ($name in $toVerify) {
        $signature = Get-AuthenticodeSignature -LiteralPath (Join-Path $extracted $name)
        if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -cne $expectedSubject -or
            $signature.SignerCertificate.Thumbprint -cnotin $allowedThumbprints) {
            throw "Windows no pudo verificar el certificado de $name."
        }
    }
    if ($VerifyOnly) { return }
    $setup = Join-Path $extracted $setupName
    $process = Start-Process -FilePath $setup -WorkingDirectory $extracted -Verb RunAs -PassThru -Wait
    if ($process.ExitCode -notin 0, 3010) {
        throw "El instalador de VB-Audio termino con el codigo $($process.ExitCode)."
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
