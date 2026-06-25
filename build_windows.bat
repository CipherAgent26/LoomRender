@echo off
chcp 65001 >nul
setlocal

REM ============================================================
REM  build_windows.bat — compile cartoon_na_du_gui.py เป็น .exe
REM  ด้วย Nuitka (native binary — ถอด source กลับยากที่สุด)
REM  ดับเบิลคลิกไฟล์นี้ หรือรันใน cmd ที่โฟลเดอร์เดียวกัน
REM ============================================================

cd /d "%~dp0"

echo ============================================================
echo   cartoon_na_du — Build .exe (Nuitka)
echo ============================================================
echo.

REM --- 1. เช็ค Python ---
python --version >nul 2>&1
if errorlevel 1 (
    echo [X] ไม่พบ Python — ติดตั้งจาก https://www.python.org/downloads/
    echo     ตอนติดตั้งให้ติ๊ก "Add python.exe to PATH"
    pause
    exit /b 1
)
echo [OK] Python:
python --version

REM --- 2. เช็ค/ติดตั้ง Nuitka ---
python -c "import nuitka" >nul 2>&1
if errorlevel 1 (
    echo [..] กำลังติดตั้ง Nuitka...
    python -m pip install --upgrade pip
    python -m pip install nuitka
    if errorlevel 1 (
        echo [X] ติดตั้ง Nuitka ไม่สำเร็จ
        pause
        exit /b 1
    )
)
echo [OK] Nuitka พร้อม

REM --- 3. Build ---
echo.
echo [..] กำลัง build ... (ครั้งแรกอาจดาวน์โหลด compiler MinGW ~100MB)
echo.
python -m nuitka ^
    --onefile ^
    --standalone ^
    --enable-plugin=tk-inter ^
    --windows-console-mode=disable ^
    --assume-yes-for-downloads ^
    --output-filename=cartoon_na_du.exe ^
    --output-dir=build ^
    cartoon_na_du_gui.py

if errorlevel 1 (
    echo.
    echo [X] Build ล้มเหลว — ดู error ด้านบน
    pause
    exit /b 1
)

echo.
echo ============================================================
echo   [OK] เสร็จแล้ว!  ไฟล์อยู่ที่:  build\cartoon_na_du.exe
echo   แจกไฟล์ .exe นี้ได้เลย (ผู้ใช้ไม่ต้องลง Python)
echo   *** เครื่องปลายทางยังต้องมี FFmpeg ใน PATH ***
echo ============================================================
echo.
pause
