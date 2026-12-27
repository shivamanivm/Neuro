@echo off
setlocal
python "%~dp0neuro_dev.py" %*
exit /b %ERRORLEVEL%
