param(
    [string]$GithubRepo = $(if ($env:PIMPID_GITHUB_REPO) { $env:PIMPID_GITHUB_REPO } else { "chillx2/pimpid" })
)

$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

if (-not [string]::IsNullOrWhiteSpace($GithubRepo)) {
    $env:PIMPID_GITHUB_REPO = $GithubRepo.Trim()
    Write-Host "==> ฝังค่า GitHub Repository สำหรับเช็กอัปเดต: $($env:PIMPID_GITHUB_REPO)" -ForegroundColor Cyan
}

Write-Host "==> [1/2] กำลังคอมไพล์ตัวโปรแกรมหลัก (pimpid.exe)..." -ForegroundColor Green
Remove-Item Env:\PIMPID_PAYLOAD_EXE -ErrorAction SilentlyContinue
cargo build --release --bin pimpid
if ($LASTEXITCODE -ne 0) { throw "Failed to build pimpid.exe" }

$builtApp = Join-Path $PSScriptRoot "target\release\pimpid.exe"
if (-not (Test-Path $builtApp)) { throw "Missing $builtApp" }

Write-Host "==> [2/2] กำลังคอมไพล์ตัวติดตั้ง (Pimpid-Setup.exe) พร้อมฝัง pimpid.exe..." -ForegroundColor Green
$env:PIMPID_PAYLOAD_EXE = $builtApp
cargo build --release --bin Pimpid-Setup
if ($LASTEXITCODE -ne 0) { throw "Failed to build Pimpid-Setup.exe" }

$builtSetup = Join-Path $PSScriptRoot "target\release\Pimpid-Setup.exe"
if (-not (Test-Path $builtSetup)) { throw "Missing $builtSetup" }

$distDir = Join-Path $PSScriptRoot "dist"
New-Item -ItemType Directory -Force -Path $distDir | Out-Null

Copy-Item $builtApp   (Join-Path $distDir "pimpid.exe") -Force
Copy-Item $builtSetup (Join-Path $distDir "Pimpid-Setup.exe") -Force
Copy-Item $builtSetup (Join-Path $PSScriptRoot "Pimpid-Setup.exe") -Force
try {
    Copy-Item $builtApp (Join-Path $PSScriptRoot "pimpid.exe") -Force -ErrorAction Stop
} catch {
    Write-Host "  (หมายเหตุ: ข้ามการเขียนทับ pimpid.exe ในโฟลเดอร์นอกสุดเพราะกำลังเปิดใช้งานอยู่ — ไฟล์ใหม่พร้อมแล้วใน dist\pimpid.exe)" -ForegroundColor Yellow
}

$appMb   = [Math]::Round((Get-Item (Join-Path $distDir "pimpid.exe")).Length / 1MB, 2)
$setupMb = [Math]::Round((Get-Item (Join-Path $distDir "Pimpid-Setup.exe")).Length / 1MB, 2)

Write-Host ""
Write-Host "=========================================================" -ForegroundColor Cyan
Write-Host " สร้างไฟล์พร้อมใช้งานสำเร็จแล้ว!" -ForegroundColor Green
Write-Host "  • dist\Pimpid-Setup.exe ($setupMb MB)  <-- ส่งตัวนี้ให้เพื่อนติดตั้งได้เลย"
Write-Host "  • dist\pimpid.exe       ($appMb MB)  <-- แนบคู่กันบน GitHub Release เพื่ออัปเดตไว"
Write-Host "=========================================================" -ForegroundColor Cyan
