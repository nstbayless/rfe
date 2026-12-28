# SDL only as a static library: its shared one would export JNI_OnLoad, which .cargo/config.toml renames.
set(SDL_SHARED OFF CACHE BOOL "" FORCE)
set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)
set(ANDROID_PLATFORM 26)
include($ENV{ANDROID_NDK_HOME}/build/cmake/android.toolchain.cmake)
