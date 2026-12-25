set -euo pipefail
export CAP_URL=http://127.0.0.1:3000 S3_PUBLIC_URL=http://127.0.0.1:9000
export NEXTAUTH_SECRET=$(openssl rand -hex 32)
export DATABASE_ENCRYPTION_KEY=$(openssl rand -hex 32)
export MEDIA_SERVER_WEBHOOK_SECRET=$(openssl rand -hex 32)
cat > local.yml <<'YAML'
services:
  cap-web:
    image: local-web
YAML
export COMPOSE_FILE=docker-compose.yml:local.yml
trap 'docker compose down -v >/dev/null 2>&1' EXIT
docker compose up -d mysql minio minio-setup cap-web >../startup.txt 2>&1
timeout 180 bash -c 'until curl -sf "$CAP_URL/" >/dev/null; do sleep 3; done'
for i in {1..60}; do
 if docker logs cap-web 2>&1 | grep 'Migrations run successfully' >/dev/null; then break; fi
 sleep 2
done
docker exec -i cap-mysql sh -c 'MYSQL_PWD="$MYSQL_PASSWORD" mysql -N -u cap cap' <<'SQL'
INSERT INTO users(id,name,email,emailVerified) VALUES ('person000000001','Alex','alex@example.test',NOW()),('person000000002','Sam','sam@example.test',NOW());
SQL
python3 ../new/.github/checks/client.py
