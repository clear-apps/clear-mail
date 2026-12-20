#!/usr/bin/env bash
# Live end-to-end test: Clear Mail's engine against a real Stalwart mail server on localhost.
#
#   STALWART=/path/to/stalwart(.exe) packages/mail/tests/live/run.sh
#
# What it does (all on 127.0.0.1, throw-away data, generated test passwords):
#  1. starts Stalwart in bootstrap mode and configures it through its JMAP admin API;
#  2. gives it a TLS certificate from a fresh test CA (so Clear Mail's real TLS checks are exercised);
#  3. creates two accounts, then runs the ignored test `live_stalwart` (src/live.rs):
#     TLS refusal + company-CA trust, sync, IDLE push, Romanian text + attachments, Sent copy,
#     flags/move seen by a second device, server drafts, OpenPGP through the server,
#     Sieve rules installed with ManageSieve, CalDAV events.
# Stalwart 1.1 (AGPL-3.0) is a separate program; it is not shipped with Clear Mail.
set -euo pipefail
: "${STALWART:?set STALWART to the stalwart binary}"
here="$(cd "$(dirname "$0")/../.." && pwd)"
W="$(mktemp -d)"
native() { cygpath -m "$1" 2>/dev/null || echo "$1"; }
export MSYS_NO_PATHCONV=1
PID=""
cleanup() { [ -n "$PID" ] && { kill "$PID" 2>/dev/null; wait "$PID" 2>/dev/null; sleep 1; } || true; if [ -n "${KEEP:-}" ]; then echo "kept: $W"; else rm -rf "$W"; fi; }
trap cleanup EXIT
mkdir -p "$W/data/store" "$W/data/logs" "$W/pki" "$W/live"

start() { "$STALWART" -c "$(native "$W/data/config.json")" > "$W/server.log" 2>&1 & PID=$!; for _ in $(seq 1 40); do curl -s "http://127.0.0.1:$1/" > /dev/null && return; sleep 0.5; done; cat "$W/server.log"; exit 1; }
stop() { kill "$PID"; wait "$PID" 2>/dev/null || true; PID=""; }
jmap() { curl -s -u "$AUTH" -H 'Content-Type: application/json' -d "$1" "http://127.0.0.1:$PORT/jmap/"; }
call() { node -e 'console.log(JSON.stringify({using:["urn:ietf:params:jmap:core","urn:stalwart:jmap"],methodCalls:[[process.argv[1],JSON.parse(process.argv[2]),"0"]]}))' "$1" "$2"; }

# 1. bootstrap
BOOT="$(node -e 'console.log(require("crypto").randomBytes(12).toString("base64url"))')"
STALWART_RECOVERY_MODE=true STALWART_RECOVERY_MODE_PORT=18080 STALWART_RECOVERY_ADMIN="admin:$BOOT" STALWART_HOSTNAME=mail.test.localhost start 18080
AUTH="admin:$BOOT"; PORT=18080
DATA="$(native "$W/data")"
OUT=$(jmap "$(call x:Bootstrap/set "$(node -e 'const d=process.argv[1];console.log(JSON.stringify({accountId:"d333333",update:{singleton:{requestTlsCertificate:false,generateDkimKeys:true,dataStore:{path:d+"/store",blobSize:4096,bufferSize:134217728,poolWorkers:null,cacheSize:null,"@type":"RocksDb"},tracer:{path:d+"/logs",prefix:"stalwart.log",rotate:"daily",ansi:false,multiline:false,enable:true,level:"info",lossy:false,events:{},eventsPolicy:"exclude","@type":"Log"}}}}))' "$DATA")")")
ADMIN_USER=$(node -e 'const r=JSON.parse(process.argv[1]).methodResponses[0][1].updated.singleton;console.log(r.username)' "$OUT")
ADMIN_PW=$(node -e 'const r=JSON.parse(process.argv[1]).methodResponses[0][1].updated.singleton;console.log(r.secret)' "$OUT")
stop

# 2. normal start: listeners on 127.0.0.1 only, test CA certificate, accounts
STALWART_HOSTNAME=mail.test.localhost start 8080
AUTH="$ADMIN_USER:$ADMIN_PW"; PORT=8080
L=$(jmap "$(call x:NetworkListener/get '{"accountId":"d333333","properties":["bind"]}')")
jmap "$(call x:NetworkListener/set "$(node -e 'const l=JSON.parse(process.argv[1]).methodResponses[0][1].list;const u={};for(const x of l){const b={};for(const k of Object.keys(x.bind))b["127.0.0.1:"+k.split(":").pop()]=true;u[x.id]={bind:b}}console.log(JSON.stringify({accountId:"d333333",update:u}))' "$L")")" > /dev/null

cd "$W/pki"
openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.crt -days 2 -subj "/CN=Clear Mail Test Company CA" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" 2>/dev/null
openssl req -newkey rsa:2048 -nodes -keyout srv.key -out srv.csr -subj "/CN=localhost" 2>/dev/null
printf 'subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n' > ext.cnf
openssl x509 -req -in srv.csr -CA ca.crt -CAkey ca.key -CAcreateserial -out srv.crt -days 2 -extfile ext.cnf 2>/dev/null
jmap "$(call x:Certificate/set "$(node -e 'const fs=require("fs");console.log(JSON.stringify({accountId:"d333333",create:{c:{certificate:{"@type":"Text",value:fs.readFileSync("srv.crt","utf8")+fs.readFileSync("ca.crt","utf8")},privateKey:{"@type":"Text",secret:fs.readFileSync("srv.key","utf8")}}}}))')")" > /dev/null
cp ca.crt "$W/live/ca.crt"

DOM=$(jmap "$(call x:Domain/query '{"accountId":"d333333"}')" | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>console.log(JSON.parse(s).methodResponses[0][1].ids[0]))')
PA="$(node -e 'console.log(require("crypto").randomBytes(12).toString("base64url"))')"
PB="$(node -e 'console.log(require("crypto").randomBytes(12).toString("base64url"))')"
jmap "$(call x:Account/set "$(node -e 'const [d,a,b]=process.argv.slice(1);const u=(n,p)=>({"@type":"User",name:n,domainId:d,credentials:{"0":{"@type":"Password",secret:p}}});console.log(JSON.stringify({accountId:"d333333",create:{a:u("alice",a),b:u("bob",b)}}))' "$DOM" "$PA" "$PB")")" > /dev/null
DOMAIN=$(jmap "$(call x:Domain/get "{\"accountId\":\"d333333\",\"ids\":[\"$DOM\"],\"properties\":[\"name\"]}")" | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>console.log(JSON.parse(s).methodResponses[0][1].list[0].name))')
printf 'alice@%s\n%s\nbob@%s\n%s\n' "$DOMAIN" "$PA" "$DOMAIN" "$PB" > "$W/live/users.txt"
stop
STALWART_HOSTNAME=mail.test.localhost start 8080   # listeners + certificate take effect

# 3. Clear Mail
cd "$here"
# TEST=live_transfer runs the whole-mailbox transfer test instead.
CLEAR_LIVE="$(native "$W/live")" cargo test --lib "${TEST:-live_stalwart}" -- --ignored --nocapture
