# Sourced by android/build.sh: where the Android SDK, NDK and Rust are.
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$(ls -d "$ANDROID_HOME"/ndk/* | sort -V | tail -1)}"
# CMake (SDL) looks for these.
export ANDROID_NDK_ROOT="$ANDROID_NDK_HOME" ANDROID_NDK="$ANDROID_NDK_HOME"
export PATH="$HOME/.cargo/bin:$PATH"
# Building OpenSSL needs Perl modules that some systems package separately (Fedora: perl-FindBin,
# perl-IPC-Cmd, perl-Time-Piece). Unpacked from those packages without installing them, if they are here.
P="$HOME/.local/share/rfe-android-build/perl"
[ -d "$P" ] && export PERL5LIB="$P/usr/share/perl5:$P/usr/lib64/perl5:$P/usr/share/perl5/vendor_perl:$P/usr/lib64/perl5/vendor_perl${PERL5LIB:+:$PERL5LIB}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export CMAKE_TOOLCHAIN_FILE_aarch64_linux_android="$here/cmake/arm64-v8a.cmake"
export CMAKE_TOOLCHAIN_FILE_x86_64_linux_android="$here/cmake/x86_64.cmake"
