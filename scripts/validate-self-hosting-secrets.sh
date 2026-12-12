#!/bin/sh
set -eu

require_secret() {
	if [ -z "$2" ] || [ "$2" = "$3" ]; then
		printf '%s needs a unique value for this installation.\n' "$1" >&2
		exit 1
	fi
}

require_secret NEXTAUTH_SECRET "${NEXTAUTH_SECRET:-}" abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789
require_secret MEDIA_SERVER_WEBHOOK_SECRET "${MEDIA_SERVER_WEBHOOK_SECRET:-}" fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210
require_secret MINIO_ROOT_PASSWORD "${MINIO_ROOT_PASSWORD:-}" cap-minio-pwd-456
