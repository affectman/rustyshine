@echo off
if not defined RUSTYSHINE_RELEASE_ZIG exit /b 2
"%RUSTYSHINE_RELEASE_ZIG%" ranlib %*
