@echo off
if not defined RUSTYSHINE_RELEASE_PYTHON exit /b 2
"%RUSTYSHINE_RELEASE_PYTHON%" "%~dp0zig_driver.py" c++ %*
