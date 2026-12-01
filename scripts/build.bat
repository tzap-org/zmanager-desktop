@echo off
setlocal enabledelayedexpansion

:: Local builds default to staging so an ordinary build cannot accidentally
:: generate hosted-account traffic against production. Production remains an
:: explicit choice: build.bat prod. 
set "BUILD_ENV=%~1"
set "PROFILE=%~2"
set "INSTALL_FORMAT=%~3"
if /I "%BUILD_ENV%"=="msix" (
    set "BUILD_ENV=staging"
    set "PROFILE=local"
    set "INSTALL_FORMAT=msix"
)
if /I "%BUILD_ENV%"=="portable" (
    set "BUILD_ENV=staging"
    set "PROFILE=local"
    set "INSTALL_FORMAT=portable"
)
if /I "%BUILD_ENV%"=="nsis" (
    set "BUILD_ENV=staging"
    set "PROFILE=local"
    set "INSTALL_FORMAT=nsis"
)
if /I "%BUILD_ENV%"=="local" (
    set "BUILD_ENV=staging"
    set "PROFILE=local"
    if /I "%~2"=="msix" set "INSTALL_FORMAT=msix"
    if /I "%~2"=="portable" set "INSTALL_FORMAT=portable"
)
if /I "%BUILD_ENV%"=="online" (
    set "BUILD_ENV=staging"
    set "PROFILE=online"
    if /I "%~2"=="msix" set "INSTALL_FORMAT=msix"
    if /I "%~2"=="portable" set "INSTALL_FORMAT=portable"
)
if not defined BUILD_ENV set "BUILD_ENV=staging"
if not defined PROFILE set "PROFILE=local"
if not defined INSTALL_FORMAT set "INSTALL_FORMAT=nsis"
set "ZMANAGER_BUILD_MODE=local"
if /I not "%BUILD_ENV%"=="staging" if /I not "%BUILD_ENV%"=="prod" (
    echo Error: Unsupported build environment "%BUILD_ENV%".
    echo Usage: build.bat [staging^|prod] [local^|online]
    echo        build.bat [local^|online]
    exit /b 2
)
if /I not "%PROFILE%"=="local" if /I not "%PROFILE%"=="online" (
    echo Error: Unsupported build profile "%PROFILE%".
    echo Usage: build.bat [staging^|prod] [local^|online]
    echo        build.bat [local^|online]
    exit /b 2
)
if /I not "%INSTALL_FORMAT%"=="nsis" if /I not "%INSTALL_FORMAT%"=="msix" if /I not "%INSTALL_FORMAT%"=="portable" (
    echo Error: Unsupported build format "%INSTALL_FORMAT%".
    echo Usage: build.bat [staging^|prod] [local^|online] [nsis^|msix^|portable]
    echo        build.bat [local^|online] [nsis^|msix^|portable]
    exit /b 2
)
if not "%~4"=="" (
    echo Error: Unexpected argument "%~4".
    echo Usage: build.bat [staging^|prod] [local^|online] [nsis^|msix^|portable]
    echo        build.bat [local^|online] [nsis^|msix^|portable]
    exit /b 2
)
echo Build profile: %PROFILE%
echo Hosted account build environment: %BUILD_ENV%
echo Sibling build mode: %ZMANAGER_BUILD_MODE% (configured branch HEADs)

:: Get the root directory of the repository (parent of the scripts folder)
set "REPO_ROOT=%~dp0.."
for %%I in ("%REPO_ROOT%") do set "REPO_ROOT=%%~fI"
pushd "%REPO_ROOT%"
if errorlevel 1 (
    echo Error: Failed to enter repository root "%REPO_ROOT%".
    exit /b 1
)

if /I "%INSTALL_FORMAT%"=="nsis" (
    rem NSIS and MSIX use separate app state and Explorer registrations.
    echo Checking for an existing MSIX installation...
    powershell -NoProfile -ExecutionPolicy Bypass -File "%REPO_ROOT%\scripts\assert-windows-nsis-install-target.ps1"
    if errorlevel 1 (
        echo Error: Remove the MSIX before installing the NSIS build.
        popd
        exit /b 1
    )
) else if /I "%INSTALL_FORMAT%"=="msix" (
    echo Checking for an existing NSIS installation...
    powershell -NoProfile -ExecutionPolicy Bypass -File "%REPO_ROOT%\scripts\assert-windows-msix-install-target.ps1"
    if errorlevel 1 (
        echo Error: Remove the NSIS installation before installing the MSIX build.
        popd
        exit /b 1
    )
)

:: Enable Windows long-path support for this process if available.
:: Build artifacts in deeply-nested Cargo dependency trees can exceed the
:: legacy 260-char MAX_PATH limit; the OS supports longer paths when the
:: registry key is set.  We attempt to enable it non-destructively for the
:: lifetime of this console session.
reg query "HKLM\SYSTEM\CurrentControlSet\Control\FileSystem" /v LongPathsEnabled 2>nul | find "0x1" >nul
if %ERRORLEVEL% neq 0 (
    echo NOTE: Windows long-path support is not enabled system-wide.
    echo   To enable it, run the following in an elevated prompt:
    echo     reg add "HKLM\SYSTEM\CurrentControlSet\Control\FileSystem" /v LongPathsEnabled /t REG_DWORD /d 1 /f
    echo   The build will continue, but path-length failures are possible.
)

:: Use a short target directory to avoid Windows MAX_PATH (260 chars).
:: Build artifacts under src-tauri\target\ can reach 240+ chars with the
:: default layout; a single-level directory under the user profile saves
:: ~20 chars and decouples from the clone location.
if not defined CARGO_TARGET_DIR (
    set "CARGO_TARGET_DIR=%USERPROFILE%\.zmbuild"
)
if not exist "%CARGO_TARGET_DIR%" mkdir "%CARGO_TARGET_DIR%"
echo Cargo target directory: %CARGO_TARGET_DIR%

echo [1/3] Ensuring sibling repositories at their current HEADs...
powershell -ExecutionPolicy Bypass -File "%REPO_ROOT%\scripts\ensure-sibling-repos.ps1"
if %ERRORLEVEL% neq 0 (
    echo Error: Failed to update or validate sibling repositories.
    popd
    exit /b 1
)

echo [2/3] Preparing Windows build dependencies and installing frontend dependencies...
powershell -ExecutionPolicy Bypass -File "%REPO_ROOT%\scripts\prepare-windows-static-build.ps1" -Environment "%BUILD_ENV%" -Profile "%PROFILE%" -InstallMissing -InstallNodeModules
if %ERRORLEVEL% neq 0 (
    echo Error: Failed to prepare Windows build dependencies.
    popd
    exit /b 1
)

if /I "%INSTALL_FORMAT%"=="msix" (
    echo [3/3] Running static Windows build and installing unsigned development MSIX...
    powershell -ExecutionPolicy Bypass -File "%REPO_ROOT%\scripts\build-windows-static.ps1" -Environment "%BUILD_ENV%" -Profile "%PROFILE%" -InstallClang -BuildLocalMsix -InstallLocalMsix
) else if /I "%INSTALL_FORMAT%"=="portable" (
    echo [3/3] Running static Windows build and packaging portable ZIP...
    powershell -ExecutionPolicy Bypass -File "%REPO_ROOT%\scripts\build-windows-static.ps1" -Environment "%BUILD_ENV%" -Profile "%PROFILE%" -InstallClang -BuildPortable
) else (
    echo [3/3] Running static Windows build and NSIS installation...
    powershell -ExecutionPolicy Bypass -File "%REPO_ROOT%\scripts\build-windows-static.ps1" -Environment "%BUILD_ENV%" -Profile "%PROFILE%" -InstallClang -Install
)
if %ERRORLEVEL% neq 0 (
    echo Error: Build or installation failed.
    popd
    exit /b 1
)

echo Build completed successfully.
popd
exit /b 0
