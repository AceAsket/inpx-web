cmake_minimum_required(VERSION 3.16)
project(inpx_ddjvu LANGUAGES C CXX)

# Only the standalone PPM renderer and its JPEG decoder are needed.
set(djvu "${CMAKE_CURRENT_SOURCE_DIR}/djvulibre-3.5.30.1")
set(jpeg "${CMAKE_CURRENT_SOURCE_DIR}/jpeg-9f")
set(CMAKE_CXX_STANDARD 14)
if(MSVC)
    set(CMAKE_MSVC_RUNTIME_LIBRARY MultiThreaded)
    add_compile_definitions(_CRT_SECURE_NO_WARNINGS)
    add_compile_options(/MP /utf-8)
    configure_file("${jpeg}/jconfig.vc" jconfig.h COPYONLY)
else()
    file(WRITE "${CMAKE_CURRENT_BINARY_DIR}/jconfig.h"
        "#define HAVE_PROTOTYPES\n#define HAVE_UNSIGNED_CHAR\n#define HAVE_UNSIGNED_SHORT\n#define HAVE_STDDEF_H\n#define HAVE_STDLIB_H\n")
endif()

file(GLOB jpeg_sources "${jpeg}/jd*.c" "${jpeg}/jidct*.c" "${jpeg}/jquant*.c")
add_library(jpeg STATIC ${jpeg_sources} "${jpeg}/jaricom.c" "${jpeg}/jcomapi.c"
    "${jpeg}/jerror.c" "${jpeg}/jmemmgr.c" "${jpeg}/jmemnobs.c" "${jpeg}/jutils.c")
target_include_directories(jpeg PUBLIC "${CMAKE_CURRENT_BINARY_DIR}" "${jpeg}")

file(GLOB djvu_sources "${djvu}/libdjvu/*.cpp")
add_executable(ddjvu "${djvu}/tools/ddjvu.cpp" ${djvu_sources})
target_include_directories(ddjvu PRIVATE "${djvu}" "${djvu}/libdjvu")
target_link_libraries(ddjvu PRIVATE jpeg)
target_compile_definitions(ddjvu PRIVATE HAVE_NAMESPACES=1 NEED_JPEG_DECODER=1
    DJVULIBRE_VERSION="3.5.30.1")
if(WIN32)
    target_compile_definitions(ddjvu PRIVATE DJVUAPI= DDJVUAPI= MINILISPAPI=)
else()
    find_package(Threads REQUIRED)
    target_link_libraries(ddjvu PRIVATE Threads::Threads)
    target_compile_definitions(ddjvu PRIVATE UNIX=1 HAVE_PTHREAD=1 HAVE_STDINT_H=1 HAVE_STDINCLUDES=1
        HAVE_WCHAR_H=1 HAS_WCHAR=1 HAS_WCTYPE=1 HAS_MBSTATE=1 HAVE_VSNPRINTF=1
        HAVE_SCHED_YIELD=1 HAVE_GETPWUID=1 HAVE_GETTIMEOFDAY=1 HAVE_MKSTEMP=1)
    if(APPLE)
        target_link_libraries(ddjvu PRIVATE "-framework CoreFoundation")
    else()
        target_link_options(ddjvu PRIVATE -static -s)
    endif()
endif()
