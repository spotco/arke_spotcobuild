@echo off
setlocal EnableExtensions EnableDelayedExpansion

set "DST_DIR=%LOCALAPPDATA%\Programs\Arke"
set "DST=%DST_DIR%\arke.exe"
set "SRC="

rem 1. Use dragged-and-dropped exe if provided, otherwise find the exe next to this .bat
if not "%~1"=="" (
    if exist "%~1" set "SRC=%~1"
)

if not defined SRC (
    for %%F in ("%~dp0arke*windows*.exe") do (
        set "SRC=%%~fF"
        goto :found
    )
)

if not defined SRC (
    for %%F in ("%~dp0arke*.exe") do (
        echo "%%~nxF" | findstr /I /C:"-setup.exe" >nul
        if errorlevel 1 (
            set "SRC=%%~fF"
            goto :found
        )
    )
)

:found
if not defined SRC (
    echo [ERROR] No Arke .exe found next to this script.
    echo Place install-arke.bat in the same folder as arke-v0.15.1-spotcobuild-windows-x64.exe
    echo or drag and drop the .exe onto this script.
    echo.
    pause
    exit /b 1
)

echo Source: "%SRC%"
echo Target: "%DST%"
echo.

rem 2. Stop any running Arke instance so arke.exe is not locked
tasklist /FI "IMAGENAME eq arke.exe" 2>nul | find /I "arke.exe" >nul
if not errorlevel 1 (
    echo Closing running Arke...
    taskkill /F /IM arke.exe >nul 2>&1
    timeout /t 1 /nobreak >nul
)

rem 3. Install to %LOCALAPPDATA%\Programs\Arke\arke.exe
if not exist "%DST_DIR%" mkdir "%DST_DIR%"
copy /Y "%SRC%" "%DST%" >nul
if errorlevel 1 (
    echo [ERROR] Failed to copy to "%DST%". Make sure Arke is closed and try again.
    echo.
    pause
    exit /b 1
)

rem 4. Create/update Start Menu shortcut so Arke shows up in Windows Search
powershell -NoProfile -NonInteractive -Command "$s = (New-Object -ComObject WScript.Shell).CreateShortcut([Environment]::GetFolderPath('Programs') + '\Arke.lnk'); $s.TargetPath = $env:LOCALAPPDATA + '\Programs\Arke\arke.exe'; $s.WorkingDirectory = $env:LOCALAPPDATA + '\Programs\Arke'; $s.Save()" >nul 2>&1

rem 5. Launch Arke
echo Installed successfully. Launching Arke...
start "" "%DST%"
timeout /t 2 /nobreak >nul
exit /b 0
