#!/usr/bin/env bash
# Interop check for elliptic-curve S/MIME (P-256 and P-384) against OpenSSL 3:
#  1. OpenSSL signs (ECDSA) and encrypts (ECDH, RFC 5753) to a Clear Mail EC certificate.
#  2. The Clear Mail engine decrypts and verifies that, then signs and encrypts to OpenSSL's EC certificate.
#  3. OpenSSL decrypts and verifies what Clear Mail wrote.
# Usage: packages/mail/tests/interop-ec.sh   (needs openssl and cargo on PATH)
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
D="$(mktemp -d)"
trap 'rm -rf "$D"' EXIT
cd "$D"
export MSYS_NO_PATHCONV=1

for c in p256 p384; do
  curve=$([ "$c" = p256 ] && echo prime256v1 || echo secp384r1)
  md=$([ "$c" = p256 ] && echo sha256 || echo sha384)
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:$curve -keyout ext-$c.key -out ext-$c.crt -nodes -days 30 \
    -subj "/CN=Ext EC/emailAddress=ext@test.ro" -addext "subjectAltName=email:ext@test.ro" 2>/dev/null
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:$curve -keyout rk-$c.key -out rk-$c.crt -nodes -days 30 \
    -subj "/CN=Clear Mail EC/emailAddress=clear@test.ro" -addext "subjectAltName=email:clear@test.ro" 2>/dev/null
  openssl pkcs12 -export -inkey rk-$c.key -in rk-$c.crt -out rk-$c.p12 -passout pass:parola
  printf 'Salut EC de la OpenSSL (%s)\r\n' $c > in-$c.txt
  openssl cms -sign -nodetach -md $md -in in-$c.txt -signer ext-$c.crt -inkey ext-$c.key -outform DER -out signed-$c.der
  openssl cms -encrypt -aes256 -binary -inform DER -in signed-$c.der -outform DER -out in-$c.der rk-$c.crt
done

(cd "$here" && CLEAR_EC_INTEROP="$(cygpath -m "$D" 2>/dev/null || echo "$D")" cargo test --lib ec_interop -- --ignored --quiet)

for c in p256 p384; do
  openssl cms -decrypt -binary -inform DER -in out-$c.der -recip ext-$c.crt -inkey ext-$c.key -out dec-$c.txt
  grep -q "Contractul EC $c" dec-$c.txt
  openssl cms -verify -binary -noverify -inform DER -in out-$c.sig -content out-$c.txt -out ver-$c.out 2>verify-$c.log
  grep -q "Verification successful" verify-$c.log
done
echo "EC interop OK: OpenSSL <-> Clear Mail (P-256, P-384; ECDSA + ECDH), both directions"
