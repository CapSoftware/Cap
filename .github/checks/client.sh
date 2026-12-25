set -euo pipefail
export CAP_URL=https://127.0.0.1:3443 S3_PUBLIC_URL=http://127.0.0.1:9000
export NEXTAUTH_SECRET=$(openssl rand -hex 32)
export DATABASE_ENCRYPTION_KEY=$(openssl rand -hex 32)
export MEDIA_SERVER_WEBHOOK_SECRET=$(openssl rand -hex 32)
export SAMPLE_CERT=$(mktemp -d)
cd "$SAMPLE_CERT"
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -keyout ca.key -out ca.crt -subj /CN=Sample -addext "basicConstraints=critical,CA:TRUE" 2>/dev/null
openssl req -newkey rsa:2048 -nodes -keyout server.key -out server.csr -subj /CN=127.0.0.1 2>/dev/null
echo 'subjectAltName=IP:127.0.0.1' > extensions
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -out server.crt -days 1 -extfile extensions
mkdir -p profile/.pki/nssdb
certutil -N -d sql:profile/.pki/nssdb --empty-password
certutil -A -d sql:profile/.pki/nssdb -n Sample -t 'C,,' -i ca.crt
mkdir -p profile/.local/share/pki
cp -R profile/.pki/nssdb profile/.local/share/pki/
cat > nginx.conf <<'NGINX'
server {
 listen 3443 ssl;
 ssl_certificate /etc/nginx/server.crt;
 ssl_certificate_key /etc/nginx/server.key;
 access_log off;
 location ~ /\. {
  access_log /dev/stdout brief;
  return 403;
 }
 location / {
  proxy_pass http://127.0.0.1:3000;
  proxy_set_header Host $http_host;
  proxy_set_header X-Forwarded-Host $http_host;
  proxy_set_header X-Forwarded-Proto https;
 }
}
NGINX
sed -i '1i log_format brief "sample $status";' nginx.conf
cd - >/dev/null
cat > local.yml <<'YAML'
services:
  cap-web:
    image: local-web
    environment:
      NODE_EXTRA_CA_CERTS: /tmp/sample.crt
    volumes:
      - ${SAMPLE_CERT}/ca.crt:/tmp/sample.crt:ro
    ports:
      - "127.0.0.1:3443:3443"
  gateway:
    image: nginx:alpine
    container_name: sample-proxy
    network_mode: service:cap-web
    volumes:
      - ${SAMPLE_CERT}/nginx.conf:/etc/nginx/conf.d/default.conf:ro
      - ${SAMPLE_CERT}/server.crt:/etc/nginx/server.crt:ro
      - ${SAMPLE_CERT}/server.key:/etc/nginx/server.key:ro
YAML
export COMPOSE_FILE=docker-compose.yml:local.yml
trap 'docker compose down -v >/dev/null 2>&1' EXIT
docker compose up -d mysql minio minio-setup cap-web gateway >../startup.txt 2>&1
timeout 180 bash -c 'until curl -sf --cacert "$SAMPLE_CERT/ca.crt" "$CAP_URL/" >/dev/null; do sleep 3; done'
for i in {1..60}; do
 if docker logs cap-web 2>&1 | grep 'Migrations run successfully' >/dev/null; then break; fi
 sleep 2
done
docker exec -i cap-mysql sh -c 'MYSQL_PWD="$MYSQL_PASSWORD" mysql -N -u cap cap' <<'SQL'
INSERT INTO users(id,name,email,emailVerified) VALUES ('person000000001','Alex','alex@example.test',NOW()),('person000000002','Sam','sam@example.test',NOW());
SQL
curl -sS --cacert "$SAMPLE_CERT/ca.crt" -o /dev/null -w "RESULT home %{http_code}\n" "$CAP_URL/"
docker exec cap-web node -e 'fetch("https://127.0.0.1:3443/").then(r=>console.log("RESULT local",r.status))'
python3 ../new/.github/checks/client.py
echo "RESULT restricted $(docker logs sample-proxy 2>&1 |grep -c '^sample 403' || true)"
