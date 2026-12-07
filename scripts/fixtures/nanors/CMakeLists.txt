cmake_minimum_required(VERSION 3.24)
project(rustyshine_fec_reference LANGUAGES C)
include(FetchContent)

# The Moonlight test decoder is built only for QA, outside the host binaries.
FetchContent_Declare(nanors
    URL https://codeload.github.com/sleepybishop/nanors/tar.gz/a9b1636f9c98dbfdd0daeaf6982ccd24d1c30f29
    URL_HASH SHA256=cb12a4598d5a99f6bcc4633b684fdac7a87c7d627a81d986080840c63fd2db0f)
FetchContent_MakeAvailable(nanors)
set(obl "${nanors_SOURCE_DIR}/deps/obl")
add_library(nanors_reference SHARED
    "${nanors_SOURCE_DIR}/rs.c" "${obl}/oblas_common.c" "${obl}/oblas_lite.c")
target_include_directories(nanors_reference PRIVATE "${nanors_SOURCE_DIR}" "${obl}")
set_target_properties(nanors_reference PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED YES
    WINDOWS_EXPORT_ALL_SYMBOLS ON RUNTIME_OUTPUT_DIRECTORY_RELEASE "${CMAKE_BINARY_DIR}")
if(MSVC)
    target_compile_options(nanors_reference PRIVATE /experimental:c11atomics)
endif()
