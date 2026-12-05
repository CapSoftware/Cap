# Distributed under the OSI-approved BSD 3-Clause License.  See accompanying
# file LICENSE.rst or https://cmake.org/licensing for details.

cmake_minimum_required(VERSION 4.1.2-gc33710e)

# Reject any attempt to use a toolchain file. We must not use one because
# we could be downloading it here. If the CMAKE_TOOLCHAIN_FILE environment
# variable is set, the cache variable will have been initialized from it.
unset(CMAKE_TOOLCHAIN_FILE CACHE)
unset(ENV{CMAKE_TOOLCHAIN_FILE})

# We name the project and the target for the ExternalProject_Add() call
# to something that will highlight to the user what we are working on if
# something goes wrong and an error message is produced.

project(whisper-populate NONE)



include(ExternalProject)
ExternalProject_Add(whisper-populate
                     "UPDATE_DISCONNECTED" "False" "DOWNLOAD_EXTRACT_TIMESTAMP" "TRUE" "EXTERNALPROJECT_INTERNAL_ARGUMENT_SEPARATOR" "URL" "https://github.com/ggml-org/whisper.cpp/archive/refs/tags/v1.9.6.tar.gz" "URL_HASH" "SHA256=7ab15dc88022d2425ad94dcffd8abbf1b6d7018089b4e48d6b40780738e0b445"
                    SOURCE_DIR          "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-src"
                    BINARY_DIR          "/Users/lives/.capy/work/swe/p09-after/scratch/apps/mobile-android/speech/.cxx/Release/4p2v601z/armeabi-v7a/_deps/whisper-build"
                    CONFIGURE_COMMAND   ""
                    BUILD_COMMAND       ""
                    INSTALL_COMMAND     ""
                    TEST_COMMAND        ""
                    USES_TERMINAL_DOWNLOAD  YES
                    USES_TERMINAL_UPDATE    YES
                    USES_TERMINAL_PATCH     YES
)


