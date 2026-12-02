cmake_minimum_required(VERSION 3.22)
project(capspeech LANGUAGES C CXX)

include(FetchContent)

FetchContent_Declare(
    whisper
    URL https://github.com/ggml-org/whisper.cpp/archive/refs/tags/v1.9.6.tar.gz
    URL_HASH SHA256=7ab15dc88022d2425ad94dcffd8abbf1b6d7018089b4e48d6b40780738e0b445
    DOWNLOAD_EXTRACT_TIMESTAMP TRUE
)

set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)
set(WHISPER_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(WHISPER_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
set(WHISPER_BUILD_SERVER OFF CACHE BOOL "" FORCE)
set(WHISPER_ALL_WARNINGS OFF CACHE BOOL "" FORCE)
set(GGML_NATIVE OFF CACHE BOOL "" FORCE)
set(GGML_OPENMP OFF CACHE BOOL "" FORCE)
set(GGML_LLAMAFILE OFF CACHE BOOL "" FORCE)
set(GGML_CCACHE OFF CACHE BOOL "" FORCE)
set(GGML_ALL_WARNINGS OFF CACHE BOOL "" FORCE)
if(ANDROID_ABI STREQUAL "arm64-v8a")
    set(GGML_CPU_ARM_ARCH "armv8.2-a+dotprod+fp16" CACHE STRING "" FORCE)
elseif(ANDROID_ABI STREQUAL "x86_64")
    foreach(extension AVX AVX_VNNI AVX2 BMI2 FMA F16C AVX512)
        set(GGML_${extension} OFF CACHE BOOL "" FORCE)
    endforeach()
endif()

FetchContent_MakeAvailable(whisper)

function(capspeech_library name)
    add_library(${name} SHARED capspeech.cpp)
    target_compile_features(${name} PRIVATE cxx_std_17)
    target_compile_options(${name} PRIVATE -Wall -Wextra -Werror -fvisibility=hidden)
    target_link_options(${name} PRIVATE -Wl,--gc-sections -Wl,--exclude-libs,ALL -Wl,-z,max-page-size=16384)
endfunction()

capspeech_library(capspeech)
target_link_libraries(capspeech PRIVATE whisper log)

if(ANDROID_ABI STREQUAL "arm64-v8a")
    include(ExternalProject)
    set(armv8_build ${CMAKE_CURRENT_BINARY_DIR}/whisper-armv8)
    set(armv8_libraries
        ${armv8_build}/src/libwhisper.a
        ${armv8_build}/ggml/src/libggml.a
        ${armv8_build}/ggml/src/libggml-cpu.a
        ${armv8_build}/ggml/src/libggml-base.a
    )
    ExternalProject_Add(
        whisper_armv8
        SOURCE_DIR ${whisper_SOURCE_DIR}
        BINARY_DIR ${armv8_build}
        CMAKE_ARGS
            -DCMAKE_TOOLCHAIN_FILE=${CMAKE_TOOLCHAIN_FILE}
            -DCMAKE_MAKE_PROGRAM=${CMAKE_MAKE_PROGRAM}
            -DCMAKE_BUILD_TYPE=${CMAKE_BUILD_TYPE}
            -DANDROID_ABI=${ANDROID_ABI}
            -DANDROID_PLATFORM=${ANDROID_PLATFORM}
            -DANDROID_STL=${ANDROID_STL}
            -DBUILD_SHARED_LIBS=OFF
            -DWHISPER_BUILD_TESTS=OFF
            -DWHISPER_BUILD_EXAMPLES=OFF
            -DWHISPER_BUILD_SERVER=OFF
            -DWHISPER_ALL_WARNINGS=OFF
            -DGGML_NATIVE=OFF
            -DGGML_OPENMP=OFF
            -DGGML_LLAMAFILE=OFF
            -DGGML_CCACHE=OFF
            -DGGML_ALL_WARNINGS=OFF
            -DGGML_CPU_ARM_ARCH=armv8-a
        INSTALL_COMMAND ""
        BUILD_BYPRODUCTS ${armv8_libraries}
    )
    capspeech_library(capspeech_armv8)
    add_dependencies(capspeech_armv8 whisper_armv8)
    target_include_directories(
        capspeech_armv8 PRIVATE ${whisper_SOURCE_DIR}/include ${whisper_SOURCE_DIR}/ggml/include
    )
    target_link_libraries(
        capspeech_armv8 PRIVATE -Wl,--start-group ${armv8_libraries} -Wl,--end-group log m dl
    )
endif()
