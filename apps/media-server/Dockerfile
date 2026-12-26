FROM oven/bun:1.4.4

RUN apt-get update \
	&& apt-get install -y --no-install-recommends ffmpeg \
	&& rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY apps/media-server/package.json apps/media-server/bun.lock ./
COPY apps/media-server/patches ./patches
RUN bun install --frozen-lockfile --production
# The build stops here if the parser limits in patches/ were not applied.
RUN grep -q MAX_DECLARED_SAMPLES node_modules/mediabunny/dist/modules/src/isobmff/isobmff-demuxer.js \
	&& grep -q PCM_CHUNK_SPAN_LIMIT node_modules/mediabunny/dist/modules/src/isobmff/isobmff-demuxer.js

COPY apps/media-server/bunfig.toml ./bunfig.toml
COPY apps/media-server/src ./src
COPY apps/media-server/capcodec.md ./capcodec.md

RUN bun test src/__tests__/lib/audio-quality-policy.test.ts src/__tests__/lib/audio-quality.integration.test.ts \
	&& bun test src/__tests__/lib/audio-quality-formats.integration.test.ts src/__tests__/lib/audio-quality-benchmark.test.ts \
	&& bun test src/__tests__/lib/audio-levels.integration.test.ts \
	&& bun test src/__tests__/lib/drive-resumable-upload.test.ts src/__tests__/lib/storage-upload.test.ts src/__tests__/lib/container-memory.test.ts src/__tests__/lib/parallel-download.test.ts \
	&& bun test src/__tests__/lib/loom-import-limit.test.ts \
	&& bun test src/__tests__/lib/media-size.test.ts src/__tests__/lib/media-probe.integration.test.ts src/__tests__/lib/media-probe-sample-counts.test.ts \
	&& bun test src/__tests__/lib/media-audio.integration.test.ts src/__tests__/lib/audio-only-source.integration.test.ts \
	&& bun test src/__tests__/lib/recording-verification.integration.test.ts src/__tests__/lib/job-manager.test.ts src/__tests__/lib/recording-preverify.test.ts \
	&& bun test src/__tests__/lib/media-transfer.test.ts src/__tests__/lib/capcodec-encoder.test.ts src/__tests__/lib/nvenc-encoder.test.ts \
	&& bun test src/__tests__/routes/recording-verification.test.ts \
	&& bun test src/__tests__/routes/video.test.ts \
	&& bun test src/__tests__/routes/preverify.test.ts \
	&& bun test src/__tests__/lib/lifecycle.test.ts src/__tests__/lib/temp-files.test.ts src/__tests__/lib/process-guards.test.ts src/__tests__/lib/startup-checks.test.ts \
	&& bun test src/__tests__/lib/media-input-policy.test.ts src/__tests__/lib/infra-capacity.test.ts \
	&& bun test src/__tests__/lib/media-address-guard.test.ts src/__tests__/lib/media-relay.integration.test.ts src/__tests__/lib/source-frame-limit.integration.test.ts src/__tests__/lib/encode-stall.test.ts src/__tests__/lib/auth.test.ts \
	&& bun test src/__tests__/routes/lifecycle.test.ts \
	&& bun test src/__tests__/routes/peer-jobs.test.ts \
	&& bun test src/__tests__/lib/live-transcribe.test.ts src/__tests__/routes/live-transcribe.test.ts \
	&& bun test src/__tests__/lib/media-routes-real-world.integration.test.ts \
	&& bun test src/__tests__/lib/infra-poster.integration.test.ts \
	&& bun test src/__tests__/lib/media-video.integration.test.ts \
	&& bun test src/__tests__/lib/isolated-worker-pool.test.ts src/__tests__/lib/media-probe-hardening.test.ts src/__tests__/lib/process-hardening.test.ts src/__tests__/lib/legacy-codecs.integration.test.ts \
	&& bun test src/__tests__/routes/thumbnail-remote.test.ts src/__tests__/routes/health.test.ts

RUN MEDIA_SERVER_RECORDING_PERFORMANCE_TESTS=1 bun test \
	src/__tests__/lib/recording-verification.integration.test.ts \
	--test-name-pattern 'streams a complete long recording'

RUN MEDIA_SERVER_TRANSFER_PERFORMANCE_TESTS=1 bun test \
	src/__tests__/lib/media-transfer.integration.test.ts \
	src/__tests__/lib/drive-resumable-upload.test.ts

ENV PORT=3456
EXPOSE 3456

HEALTHCHECK --interval=30s --timeout=10s --start-period=5s --retries=3 \
	CMD ["bun", "-e", "fetch(`http://127.0.0.1:${process.env.PORT || 3456}/health`).then(async (response) => process.exit(response.ok || (await response.json().catch(() => ({}))).status === 'draining' ? 0 : 1)).catch(() => process.exit(1))"]

# The container starts as root only to hand its temp and GPU cache volumes
# and the GPU devices to the bun user; the entrypoint then runs the server,
# and every FFmpeg it starts, as that user. See docker-entrypoint.sh.
COPY apps/media-server/docker-entrypoint.sh ./docker-entrypoint.sh
RUN chmod 755 ./docker-entrypoint.sh
ENTRYPOINT ["/app/docker-entrypoint.sh"]
CMD ["bun", "run", "src/index.ts"]
