set -eu
cd apps/web
for name in rate-limit meetings-budgets developer-api-contract organization-storage-s3-form hls-recording-readiness; do
 file=__tests__/unit/$name.test.ts
 if [ -f "$file" ]; then
  echo "RESULT $name"
  NO_COLOR=1 CI=1 node ../../node_modules/vitest/vitest.mjs run --maxWorkers=1 "$file" >/tmp/unit.log 2>&1 || true
  grep -E ' Tests |Test Files ' /tmp/unit.log || true
 fi
done
