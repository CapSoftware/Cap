#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
if [ -e .env ] || [ -L .env ]; then
	printf '%s\n' 'Found .env. See README.md for the required self-hosting settings.'
	exit 0
fi

umask 077
config_dir=$(mktemp -d .cap-config.XXXXXX)
config="$config_dir/.env"
trap 'rm -f "$config"; rmdir "$config_dir"' 0
trap 'exit 1' HUP INT TERM

for key in DATABASE_ENCRYPTION_KEY NEXTAUTH_SECRET MEDIA_SERVER_WEBHOOK_SECRET MYSQL_PASSWORD MYSQL_ROOT_PASSWORD MINIO_ROOT_PASSWORD; do
	value=$(openssl rand -hex 32)
	printf '%s=%s\n' "$key" "$value"
done > "$config"

ln "$config" .env
printf '%s\n' 'Created .env. Run docker compose up -d to start Cap.'
