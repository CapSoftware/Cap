set -euo pipefail
docker build --target builder -t local-builder -f apps/web/Dockerfile . >../builder.log 2>&1 || { tail -10 ../builder.log; exit 1; }
docker run --network none --rm -v "$PWD/../new/.github/checks/unit.sh:/tmp/unit.sh:ro" local-builder sh /tmp/unit.sh
set -euo pipefail
export CAP_URL=http://127.0.0.1:3000 S3_PUBLIC_URL=http://127.0.0.1:9000
export MINIO_ROOT_USER=owner MINIO_ROOT_PASSWORD=sample-owner
export MEDIA_SERVER_WEBHOOK_SECRET=$(openssl rand -hex 32)
cat > local.yml <<'YAML'
services:
  cap-web:
    image: local-web
    environment:
      CAP_CLOUDFRONT_DISTRIBUTION_ID: ""
      CLOUDFRONT_KEYPAIR_ID: ""
      CLOUDFRONT_KEYPAIR_PRIVATE_KEY: ""
      CAP_AWS_BUCKET_URL: ""
YAML
export COMPOSE_FILE=docker-compose.yml:local.yml
docker compose up -d mysql minio minio-setup cap-web
docker wait cap-minio-setup
timeout 180 bash -c 'until curl -sf "$CAP_URL/" >/dev/null; do sleep 3; done'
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
docker compose run --rm -T --entrypoint sh minio-setup -ec '
mc alias set localstore http://minio:9000 "$MINIO_ROOT_USER" "$MINIO_ROOT_PASSWORD"
mc mb --ignore-existing localstore/cap
mc anonymous set none localstore/cap
mc admin user add localstore reader sample-reader
printf sample | mc pipe localstore/cap/person000000001/public000000001/result.mp4'
python3 - <<'PY'
import requests,re,os,subprocess
origin=os.environ['CAP_URL']
for video in ['hidden000000001','public000000001']:
 r=requests.get(origin+'/s/'+video,timeout=30,allow_redirects=False)
 print('RESULT page',video,r.status_code,len(r.content),'private', 'This video is private' in r.text,'title','Sample B' in r.text,'home',re.findall(r'<a [^>]*href="(http://(?:localhost|127.0.0.1):3000/?)"',r.text))
 r=requests.get(origin+'/api/playlist',params=dict(videoId=video,videoType='mp4'),allow_redirects=False,timeout=30)
 url=r.headers.get('location','')
 body=requests.get(url,timeout=10).content if url.startswith('http://127.0.0.1:9000/') else b''
 print('RESULT playlist',video,r.status_code,'signed','X-Amz-Signature' in url,'matches',body==b'sample')
PY
docker logs cap-web 2>&1 | grep -Eo 'NotFound|NoSuchKey|S3Error|level=(ERROR|DEBUG)|AccessDenied|Invalid URL|TypeError' | sort | uniq -c || true
progress(){
 local attempt=$1 phase=$2 progress=$3
 printf 'RESULT callback %s %s ' "$attempt" "$phase"
 curl -sS -o /dev/null -w '%{http_code} ' -H 'Content-Type: application/json' -H "x-media-server-secret: $MEDIA_SERVER_WEBHOOK_SECRET" -d "{\"jobId\":\"job$attempt\",\"videoId\":\"import000000001\",\"phase\":\"$phase\",\"progress\":$progress,\"message\":\"step$progress\",\"metadata\":{\"width\":320,\"height\":180,\"duration\":10,\"fps\":30}}" "$CAP_URL/api/webhooks/media-server/progress?transcription=on-view&preview=on-view&signal=loom-import:import000000001:run:$attempt"
 echo "SELECT duration,COALESCE(phase,'ended'),COALESCE(processing_progress,-1) FROM videos LEFT JOIN video_uploads ON video_id=id WHERE id='import000000001';" | database
}
begin_attempt(){
 database <<SQL
UPDATE videos SET duration=4, metadata=JSON_OBJECT('customCreatedAt','2026-01-02T12:00:00.000Z','loomImportRun',JSON_OBJECT('runId','run','dispatch','accepted','mediaDispatch',JSON_OBJECT('attemptId','run:$1','videoId',id,'state','accepted','jobId','job$1'))) WHERE id='import000000001';
REPLACE INTO video_uploads(video_id,uploaded,total,phase) VALUES ('import000000001',1,1,'processing');
SQL
}
begin_attempt 0
progress 0 processing 50
progress 0 complete 100
begin_attempt 1
progress 1 processing 50
begin_attempt 2
progress 2 processing 20
progress 1 processing 80
progress 1 complete 100
progress 2 complete 100
docker run --network "$(docker inspect cap-minio --format '{{range $key,$value := .NetworkSettings.Networks}}{{$key}}{{end}}')" --rm -v "$PWD/../new/.github/checks/storage.ts:/app/apps/web/storage.ts:ro" local-builder bun run apps/web/storage.ts
database <<'SQL'
INSERT INTO comments(id,type,content,authorId,videoId) VALUES ('comment00000001','text','Look at https://127.0.0.1:3000/sample and https://example.test/sample','person000000001','public000000001');
SQL
python3 ../new/.github/checks/view.py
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
