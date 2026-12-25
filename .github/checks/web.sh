set -euo pipefail
docker build --target builder -t local-builder -f apps/web/Dockerfile . >../builder.log 2>&1 || { tail -10 ../builder.log; exit 1; }
docker run --network none --rm -v "$PWD/../new/.github/checks/unit.sh:/tmp/unit.sh:ro" local-builder sh /tmp/unit.sh
set -euo pipefail
export CAP_URL=http://127.0.0.1:3100 S3_PUBLIC_URL=http://127.0.0.1:9000
export MINIO_ROOT_USER=owner MINIO_ROOT_PASSWORD=sample-owner
export MEDIA_SERVER_WEBHOOK_SECRET=$(openssl rand -hex 32)
cat > local.yml <<'YAML'
services:
  cap-web:
    image: local-web
YAML
export COMPOSE_FILE=docker-compose.yml:local.yml
docker compose up -d mysql minio minio-setup cap-web
docker wait cap-minio-setup
timeout 180 bash -c 'until curl -sf "http://127.0.0.1:3000/" >/dev/null; do sleep 3; done'
database() { docker exec -i cap-mysql sh -c 'MYSQL_PWD="$MYSQL_PASSWORD" mysql -N -u cap cap'; }
for i in {1..60}; do
 if docker logs cap-web 2>&1 | grep -q 'Migrations run successfully'; then break; fi
 sleep 2
done
docker logs cap-web 2>&1 | grep -Eo 'Migrations run successfully|MIGRATION_FAILED' || true
echo 'SHOW TABLES' | database | wc -l
database <<'SQL'
INSERT INTO users(id,name,email) VALUES ('person000000001','Alex','alex@example.test');
INSERT INTO organizations(id,name,ownerId) VALUES ('team00000000001','Team','person000000001');
INSERT INTO videos(id,ownerId,orgId,name,public,duration,width,height,fps,source,transcriptionStatus,createdAt,updatedAt,metadata) VALUES
('hidden000000001','person000000001','team00000000001','Sample A',0,4,320,180,30,JSON_OBJECT('type','webMP4'),'NO_AUDIO',NOW(),NOW(),JSON_OBJECT('customCreatedAt','2026-01-02T12:00:00.000Z')),
('public000000001','person000000001','team00000000001','Sample B',1,4,320,180,30,JSON_OBJECT('type','webMP4'),'NO_AUDIO',NOW(),NOW(),JSON_OBJECT('customCreatedAt','2026-01-02T12:00:00.000Z')),
('import000000001','person000000001','team00000000001','Sample C',1,4,320,180,30,JSON_OBJECT('type','webMP4'),'NO_AUDIO',NOW(),NOW(),JSON_OBJECT('customCreatedAt','2026-01-02T12:00:00.000Z'));
SQL
python3 ../new/.github/checks/picture.py
docker exec -i cap-mysql sh -c 'MYSQL_PWD="$MYSQL_ROOT_PASSWORD" mysql -uroot' <<'SQL'
CREATE DATABASE cap_infra_sample;
CREATE TABLE cap_infra_sample.users LIKE cap.users;
CREATE TABLE cap_infra_sample.agent_api_authorization_codes LIKE cap.agent_api_authorization_codes;
GRANT SELECT, INSERT, UPDATE ON cap_infra_sample.* TO 'cap'@'%';
SQL
docker run --network container:cap-mysql --rm -v "$PWD/../new/.github/checks/consent.test.ts:/app/apps/web/__tests__/integration/consent.test.ts:ro" local-builder sh -ec '
cd apps/web
export DATABASE_URL=mysql://cap:cap-local-pwd-123@127.0.0.1:3306/cap_infra_sample
export CAP_INFRA_TEST_DATABASE_URL="$DATABASE_URL" NO_COLOR=1 CI=1
node ../../node_modules/vitest/vitest.mjs run --maxWorkers=1 __tests__/integration/consent.test.ts > /tmp/check 2>&1 || true
grep -E "PROOF| Tests |Test Files " /tmp/check'
