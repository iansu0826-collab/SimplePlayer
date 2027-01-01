@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"

set "EXE="
if exist "..\SimplePlayer.exe" set "EXE=%~dp0..\SimplePlayer.exe"
if not defined EXE if exist "..\dist\SimplePlayer\SimplePlayer.exe" set "EXE=%~dp0..\dist\SimplePlayer\SimplePlayer.exe"

if not defined EXE (
    echo 找不到 SimplePlayer.exe。
    echo 請先執行專案根目錄的 build.bat 編譯簡易播放器，或在簡易播放器「設定 → 進階」中啟用瀏覽器擴充功能連結。
    pause
    exit /b 1
)

echo 正在登錄簡易播放器瀏覽器橋接...
"%EXE%" --register-browser-ext
if errorlevel 1 (
    echo 登錄失敗。
    pause
    exit /b 1
)

echo.
echo 完成！已為 Chrome / Edge / Chromium 等瀏覽器登錄簡易播放器連結。
echo 接下來請在瀏覽器開啟 chrome://extensions（或 edge://extensions），
echo 開啟右上角「開發人員模式」，點選「載入未封裝項目」並選擇此資料夾：
echo   "%~dp0"
echo.
pause
