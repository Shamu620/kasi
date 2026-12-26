@echo off
rem Builds Kasi on this computer. Needs Rust (https://rustup.rs) and Python.
cd /d "%~dp0"
where cargo >nul 2>nul || (echo Rust is not installed. Get it from https://rustup.rs and run this again. & pause & exit /b 1)
where python >nul 2>nul || (echo Python is not installed. Get it from https://www.python.org and run this again. & pause & exit /b 1)
cargo build --release --locked || (echo The build failed. Send me the messages above. & pause & exit /b 1)
if not exist "dist\Kasi" mkdir "dist\Kasi"
python get-clangd.py "dist\Kasi\clangd" || (echo clangd could not be downloaded. Kasi still works in light mode.)
copy /y "target\release\kasi.exe" "dist\Kasi\Kasi.exe" >nul
copy /y README.md "dist\Kasi\" >nul
copy /y "assets\FONT-LICENSES.txt" "dist\Kasi\" >nul
echo.
echo Done. Your editor is dist\Kasi\Kasi.exe
start "" "dist\Kasi"
pause
