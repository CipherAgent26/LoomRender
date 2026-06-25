@echo off
chcp 65001 >nul
cd /d "%~dp0"
REM ลองเปิด GUI ด้วย Python ตรงๆ (ทดสอบก่อน build เป็น .exe)
python cartoon_na_du_gui.py
if errorlevel 1 pause
