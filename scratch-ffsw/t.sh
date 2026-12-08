#!/usr/bin/env bash
if [[ "$RUNNER_OS" == "Windows" ]]; then
  debug_path="$(cygpath "$GITHUB_WORKSPACE/target/debug")"
  export PATH="$debug_path:$PATH"
elif [[ "$RUNNER_OS" == "macOS" ]]; then
  frameworks="$GITHUB_WORKSPACE/apps/desktop-gpui/target/$TARGET/debug/Frameworks"
  mkdir -p "$frameworks"
  ln -sfn "$GITHUB_WORKSPACE/target/Frameworks/Spacedrive.framework" "$frameworks/Spacedrive.framework"
elif [[ "$RUNNER_OS" == "Linux" ]]; then
  export LD_LIBRARY_PATH="$GITHUB_WORKSPACE/target/native-deps/lib:$GITHUB_WORKSPACE/target/debug:$GITHUB_WORKSPACE/target/$TARGET/debug${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi
if [[ "$RUNNER_OS" == "Linux" ]]; then
  exec xvfb-run -a --server-args="-screen 0 1920x1080x24 -noreset" \
    cargo +1.95.0 test --manifest-path apps/desktop-gpui/Cargo.toml --locked --target "$TARGET" "$@"
else
  exec cargo +1.95.0 test --manifest-path apps/desktop-gpui/Cargo.toml --locked --target "$TARGET" "$@"
fi
