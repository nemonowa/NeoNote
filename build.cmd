@echo off
rem NeoNote: release build -> copy exe next to this file -> clean up build artifacts.
rem
rem   build.cmd        build, copy exe, then delete the whole target\ folder
rem   build.cmd keep   build, copy exe, delete only debug / incremental data
rem                    (keeps target\release so the next build is faster)
rem
rem Requirements: Rust (cargo), cmake, and a C/C++ compiler (needed by fltk-rs).
setlocal
cd /d "%~dp0"

where cargo >nul 2>nul
if errorlevel 1 (
  echo [ERROR] cargo not found. Install Rust from https://rustup.rs
  exit /b 1
)

echo [1/3] Building release...
cargo build --release
if errorlevel 1 (
  echo [ERROR] Build failed. target\ was left untouched for inspection.
  exit /b 1
)

echo [2/3] Copying executable to the project root...
copy /y "target\release\neonote.exe" "neonote.exe" >nul
if errorlevel 1 (
  echo [ERROR] Could not copy neonote.exe. target\ was left untouched.
  exit /b 1
)

echo [3/3] Cleaning up...
if /i "%~1"=="keep" (
  if exist "target\debug" rmdir /s /q "target\debug"
  if exist "target\release\incremental" rmdir /s /q "target\release\incremental"
  if exist "target\release\examples" rmdir /s /q "target\release\examples"
  echo Kept target\release as build cache.
) else (
  cargo clean
)

echo.
echo Done: neonote.exe
for %%F in ("neonote.exe") do echo Size: %%~zF bytes
endlocal