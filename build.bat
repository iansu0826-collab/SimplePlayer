@echo off
setlocal EnableExtensions
cd /d "%~dp0"
title SimplePlayer build

echo ==============================================
echo  SimplePlayer (Rust + libmpv)  build script
echo ==============================================
echo.

rem ---------- 1. Rust toolchain ----------
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
where cargo >nul 2>nul
if %errorlevel%==0 goto have_cargo

echo [1/6] Rust is not installed. Downloading rustup-init.exe ...
set "RUSTUP_INIT=%TEMP%\sp-rustup-init-%RANDOM%.exe"
if exist "%RUSTUP_INIT%" del /f /q "%RUSTUP_INIT%" >nul 2>nul
powershell -NoProfile -ExecutionPolicy Bypass -Command "$ErrorActionPreference='Stop'; [Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; $ProgressPreference='SilentlyContinue'; $base='https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe'; Invoke-WebRequest -UseBasicParsing $base -OutFile $env:RUSTUP_INIT; $r=Invoke-WebRequest -UseBasicParsing ($base + '.sha256'); $t=if($r.Content -is [byte[]]){[Text.Encoding]::UTF8.GetString($r.Content)}else{[string]$r.Content}; $exp=($t.Trim() -split '\s+')[0].ToLowerInvariant(); if($exp -notmatch '^[0-9a-f]{64}$'){throw 'Invalid SHA-256'}; $act=(Get-FileHash -Algorithm SHA256 -Path $env:RUSTUP_INIT).Hash.ToLowerInvariant(); if($act -ne $exp){throw ('SHA-256 mismatch: expected ' + $exp + ', got ' + $act)}"
if not %errorlevel%==0 (
    del /f /q "%RUSTUP_INIT%" >nul 2>nul
    goto fail_rustup
)
if not exist "%RUSTUP_INIT%" goto fail_rustup
"%RUSTUP_INIT%" -y --default-toolchain stable --profile minimal
del /f /q "%RUSTUP_INIT%" >nul 2>nul
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
where cargo >nul 2>nul
if not %errorlevel%==0 goto fail_rustup

:have_cargo
echo [1/6] Rust found:
cargo --version
echo Updating the stable toolchain (a few seconds if already current) ...
rustup update stable --no-self-update
echo.

rem ---------- 2. C++ linker (Visual Studio Build Tools) ----------
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
set "HAVE_MSVC="
if not exist "%VSWHERE%" goto no_msvc
for /f "usebackq delims=" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "HAVE_MSVC=%%i"
if defined HAVE_MSVC goto have_msvc

:no_msvc
echo [2/6] Visual Studio C++ Build Tools were not found. Rust needs them to link.
where winget >nul 2>nul
if not %errorlevel%==0 goto manual_msvc
echo Installing Visual Studio 2022 Build Tools with winget.
echo This is a large download (2-4 GB) and Windows will ask for permission.
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --accept-package-agreements --accept-source-agreements --override "--passive --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
if not %errorlevel%==0 goto manual_msvc
goto have_msvc

:manual_msvc
echo Please install "Build Tools for Visual Studio" with the workload
echo "Desktop development with C++" from:
echo   https://visualstudio.microsoft.com/visual-cpp-build-tools/
echo then run this script again.
goto end_fail

:have_msvc
echo [2/6] C++ Build Tools OK
echo.

rem ---------- 3. libmpv ----------
if exist "libs\libmpv-2.dll" goto have_mpv
echo [3/6] Downloading libmpv ...
if not exist libs mkdir libs
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0get-libmpv.ps1" -OutDir "%~dp0libs"
if exist "libs\libmpv-2.dll" goto have_mpv
echo.
echo WARNING: could not download libmpv automatically.
echo The program compiles without it but cannot start until libmpv-2.dll
echo is placed next to SimplePlayer.exe. Download "mpv-dev-x86_64-*.7z" from
echo   https://github.com/shinchiro/mpv-winbuild-cmake/releases
echo extract libmpv-2.dll from it, and put it in the "libs" folder here
echo (or next to the finished exe).
echo.
goto angle

:have_mpv
echo [3/6] libmpv OK
goto angle

:angle
rem ---------- 4. ANGLE: OpenGL ES on Direct3D 11 ----------
echo.
if exist "libs\libEGL.dll" if exist "libs\libGLESv2.dll" goto have_angle
echo [4/6] Downloading ANGLE (Direct3D 11 rendering) ...
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0get-angle.ps1" -OutDir "%~dp0libs"
if exist "libs\libEGL.dll" if exist "libs\libGLESv2.dll" goto have_angle
echo WARNING: ANGLE download failed. The player will fall back to OpenGL
echo rendering; AMD and Intel GPUs then use copy-back hardware decoding.
goto ytdl

:have_angle
echo [4/6] ANGLE OK
goto ytdl

:ytdl
rem ---------- 5. YouTube support: yt-dlp + Deno ----------
echo.
if exist "libs\yt-dlp\yt-dlp.exe" if exist "libs\deno.exe" goto have_ytdl
echo [5/6] Streaming from YouTube and similar sites needs yt-dlp and
echo       deno.exe (a JavaScript runtime that yt-dlp requires), about 140 MB.
if exist "libs\yt-dlp.exe" echo       (yt-dlp moves to the faster unpacked build in the yt-dlp folder)
choice /c YN /t 30 /d Y /m "      Download them now"
if errorlevel 2 goto skip_ytdl
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0get-ytdl.ps1" -OutDir "%~dp0libs"
if exist "libs\yt-dlp\yt-dlp.exe" if exist "libs\deno.exe" goto have_ytdl
echo WARNING: yt-dlp download failed. Direct video links still work;
echo YouTube needs the yt-dlp folder and deno.exe next to SimplePlayer.exe.
goto build

:skip_ytdl
echo [5/6] Skipped. Direct video links still work, YouTube will not.
goto build

:have_ytdl
echo [5/6] yt-dlp and Deno OK

:build
rem ---------- 6. Compile ----------
echo.
echo [6/6] Compiling (the first build downloads and compiles dependencies,
echo       which takes several minutes) ...
cargo build --release
if not %errorlevel%==0 goto fail_build

if exist dist\SimplePlayer rmdir /s /q dist\SimplePlayer
mkdir dist\SimplePlayer
copy /y target\release\simpleplayer.exe dist\SimplePlayer\SimplePlayer.exe >nul
if not %errorlevel%==0 goto fail_copy
if exist libs\libmpv-2.dll copy /y libs\libmpv-2.dll dist\SimplePlayer\ >nul
if exist libs\libmpv-source.txt copy /y libs\libmpv-source.txt dist\SimplePlayer\ >nul
if exist libs\yt-dlp\yt-dlp.exe (
    xcopy /e /i /q /y libs\yt-dlp dist\SimplePlayer\yt-dlp >nul
) else if exist libs\yt-dlp.exe (
    copy /y libs\yt-dlp.exe dist\SimplePlayer\ >nul
)
if exist libs\libEGL.dll copy /y libs\libEGL.dll dist\SimplePlayer\ >nul
if exist libs\libGLESv2.dll copy /y libs\libGLESv2.dll dist\SimplePlayer\ >nul
rem d3dcompiler_47.dll is not copied: Windows 10/11 ship a newer one in System32
if exist libs\deno.exe copy /y libs\deno.exe dist\SimplePlayer\ >nul
if exist README.md copy /y README.md dist\SimplePlayer\ >nul
if exist LICENSE copy /y LICENSE dist\SimplePlayer\LICENSE.txt >nul
if exist THIRD_PARTY_NOTICES.md copy /y THIRD_PARTY_NOTICES.md dist\SimplePlayer\ >nul
if exist browser-extension\manifest.json xcopy /e /i /q /y browser-extension dist\SimplePlayer\browser-extension >nul

echo.
echo ==============================================
echo  Done.
echo  Output: "%~dp0dist\SimplePlayer\SimplePlayer.exe"
echo  Keep SimplePlayer.exe, libmpv-2.dll, deno.exe and the yt-dlp
echo  folder together.
echo ==============================================
goto end_ok

:fail_rustup
echo.
echo Could not install Rust automatically. Install it from https://rustup.rs
echo and run this script again.
goto end_fail

:fail_copy
echo.
echo Could not update dist\SimplePlayer: a SimplePlayer started from that folder
echo is still running. Close it and run this script again.
goto end_fail

:fail_build
echo.
echo Build failed. If the error mentions "link.exe", the C++ Build Tools are
echo missing or incomplete - install the "Desktop development with C++" workload.
goto end_fail

:end_fail
echo.
if /i not "%~1"=="nopause" pause
exit /b 1

:end_ok
echo.
if /i not "%~1"=="nopause" pause
exit /b 0
