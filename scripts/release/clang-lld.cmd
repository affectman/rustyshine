@echo off
if not defined RUSTYSHINE_RELEASE_CLANG exit /b 2
if not defined SDKROOT exit /b 2
"%RUSTYSHINE_RELEASE_CLANG%" -target arm64-apple-macos13.0 -isysroot "%SDKROOT%" -iframework "%SDKROOT%/System/Library/Frameworks" -F"%SDKROOT%/System/Library/Frameworks" -isystem "%SDKROOT%/usr/include/c++/v1" -isystem "%SDKROOT%/usr/include" -fuse-ld=lld %*
