# Install script for directory: /Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml

# Set the install prefix
if(NOT DEFINED CMAKE_INSTALL_PREFIX)
  set(CMAKE_INSTALL_PREFIX "/usr/local")
endif()
string(REGEX REPLACE "/$" "" CMAKE_INSTALL_PREFIX "${CMAKE_INSTALL_PREFIX}")

# Set the install configuration name.
if(NOT DEFINED CMAKE_INSTALL_CONFIG_NAME)
  if(BUILD_TYPE)
    string(REGEX REPLACE "^[^A-Za-z0-9_]+" ""
           CMAKE_INSTALL_CONFIG_NAME "${BUILD_TYPE}")
  else()
    set(CMAKE_INSTALL_CONFIG_NAME "Release")
  endif()
  message(STATUS "Install configuration: \"${CMAKE_INSTALL_CONFIG_NAME}\"")
endif()

# Set the component getting installed.
if(NOT CMAKE_INSTALL_COMPONENT)
  if(COMPONENT)
    message(STATUS "Install component: \"${COMPONENT}\"")
    set(CMAKE_INSTALL_COMPONENT "${COMPONENT}")
  else()
    set(CMAKE_INSTALL_COMPONENT)
  endif()
endif()

# Install shared libraries without execute permission?
if(NOT DEFINED CMAKE_INSTALL_SO_NO_EXE)
  set(CMAKE_INSTALL_SO_NO_EXE "0")
endif()

# Is this installation the result of a crosscompile?
if(NOT DEFINED CMAKE_CROSSCOMPILING)
  set(CMAKE_CROSSCOMPILING "TRUE")
endif()

# Set path to fallback-tool for dependency-resolution.
if(NOT DEFINED CMAKE_OBJDUMP)
  set(CMAKE_OBJDUMP "/Users/lives/Library/Android/sdk/ndk/30.0.16248370/toolchains/llvm/prebuilt/darwin-x86_64/bin/llvm-objdump")
endif()

if(NOT CMAKE_INSTALL_LOCAL_ONLY)
  # Include the install script for the subdirectory.
  include("/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-build/ggml/src/cmake_install.cmake")
endif()

if(CMAKE_INSTALL_COMPONENT STREQUAL "Unspecified" OR NOT CMAKE_INSTALL_COMPONENT)
  file(INSTALL DESTINATION "${CMAKE_INSTALL_PREFIX}/lib" TYPE STATIC_LIBRARY FILES "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-build/ggml/src/libggml.a")
endif()

if(CMAKE_INSTALL_COMPONENT STREQUAL "Unspecified" OR NOT CMAKE_INSTALL_COMPONENT)
  file(INSTALL DESTINATION "${CMAKE_INSTALL_PREFIX}/include" TYPE FILE FILES
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-cpu.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-alloc.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-backend.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-blas.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-cann.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-cpp.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-cuda.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-opt.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-metal.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-rpc.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-virtgpu.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-sycl.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-vulkan.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-webgpu.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-zendnn.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/ggml-openvino.h"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src/ggml/include/gguf.h"
    )
endif()

if(CMAKE_INSTALL_COMPONENT STREQUAL "Unspecified" OR NOT CMAKE_INSTALL_COMPONENT)
  file(INSTALL DESTINATION "${CMAKE_INSTALL_PREFIX}/lib" TYPE STATIC_LIBRARY FILES "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-build/ggml/src/libggml-base.a")
endif()

if(CMAKE_INSTALL_COMPONENT STREQUAL "Unspecified" OR NOT CMAKE_INSTALL_COMPONENT)
  file(INSTALL DESTINATION "${CMAKE_INSTALL_PREFIX}/lib/cmake/ggml" TYPE FILE FILES
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-build/ggml/ggml-config.cmake"
    "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-build/ggml/ggml-config-version.cmake"
    )
endif()

string(REPLACE ";" "\n" CMAKE_INSTALL_MANIFEST_CONTENT
       "${CMAKE_INSTALL_MANIFEST_FILES}")
if(CMAKE_INSTALL_LOCAL_ONLY)
  file(WRITE "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-build/ggml/install_local_manifest.txt"
     "${CMAKE_INSTALL_MANIFEST_CONTENT}")
endif()
