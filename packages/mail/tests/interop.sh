#!/usr/bin/env bash
# Interop check for S/MIME and OpenPGP against the reference tools (OpenSSL 3, GnuPG 2.4).
#  1. OpenSSL / GnuPG create identities and send signed + encrypted mail to Clear Mail.
#  2. The Clear Mail engine imports the keys, opens those messages, and writes its own.
#  3. OpenSSL / GnuPG verify and decrypt what Clear Mail wrote.
# Usage: packages/mail/tests/interop.sh   (needs openssl, gpg, cargo on PATH)
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
D="$(mktemp -d)"
GE="$(mktemp -d /tmp/rkgeXXXX)"; GR="$(mktemp -d /tmp/rkgrXXXX)"   # short paths: gpg-agent socket limit
trap 'gpgconf --homedir "$GE" --kill gpg-agent 2>/dev/null; gpgconf --homedir "$GR" --kill gpg-agent 2>/dev/null; rm -rf "$D" "$GE" "$GR"' EXIT
chmod 700 "$GE" "$GR"
cd "$D"
export MSYS_NO_PATHCONV=1

# ── S/MIME (OpenSSL) ──
openssl req -x509 -newkey rsa:2048 -keyout ext.key -out ext.crt -nodes -days 30 \
  -subj "/CN=Ext Partner/emailAddress=ext@test.ro" -addext "subjectAltName=email:ext@test.ro" 2>/dev/null
openssl req -x509 -newkey rsa:2048 -keyout rk.key -out rk.crt -nodes -days 30 \
  -subj "/CN=Clear Mail User/emailAddress=clear@test.ro" -addext "subjectAltName=email:clear@test.ro" 2>/dev/null
openssl pkcs12 -export -inkey rk.key -in rk.crt -out rk.p12 -passout pass:parola
openssl pkcs12 -export -legacy -inkey rk.key -in rk.crt -out rk-legacy.pfx -passout pass:parola
printf 'Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nSalut de la partener =C8=99i OpenSSL\r\n' > in.txt
openssl smime -sign -in in.txt -signer ext.crt -inkey ext.key -out signed.mime
openssl smime -encrypt -aes256 -stream -in signed.mime -out enc.mime rk.crt      # BER, like Outlook
openssl smime -sign -nodetach -in in.txt -signer ext.crt -inkey ext.key -out opaque.mime
hdr() { printf 'From: Ext Partner <ext@test.ro>\r\nTo: clear@test.ro\r\nSubject: %s\r\n' "$1"; }
{ hdr enc; cat enc.mime; } > smime-in-enc.eml
{ hdr signed; cat signed.mime; } > smime-in-signed.eml
{ hdr opaque; cat opaque.mime; } > smime-in-opaque.eml

# ── OpenPGP (GnuPG) ──
G="gpg --homedir $GE --batch --pinentry-mode loopback --passphrase ''"
R="gpg --homedir $GR --batch --pinentry-mode loopback --passphrase pgp-parola"
$G --quick-gen-key "Ext Partner <extpgp@test.ro>" default default never 2>/dev/null
$R --quick-gen-key "Clear Mail User <clear@test.ro>" rsa3072 sign never 2>/dev/null
FPR=$($R --list-keys --with-colons clear@test.ro | awk -F: '/^fpr/ {print $10; exit}')
$R --quick-add-key "$FPR" rsa3072 encr never 2>/dev/null
$G --armor --export extpgp@test.ro > ext.asc
$R --armor --export-secret-keys clear@test.ro > rk-secret.asc
$R --armor --export clear@test.ro > rk.asc
$G --import rk.asc 2>/dev/null
printf 'Content-Type: text/plain; charset=utf-8\r\n\r\nSalut din GnuPG\r\n' > pin.txt
$G --armor --trust-model always --encrypt --sign -r clear@test.ro -u extpgp@test.ro -o pin.asc pin.txt
$G --armor --detach-sign -u extpgp@test.ro -o pin.sig pin.txt
B=b0und4ry
pg() { printf 'From: Ext <extpgp@test.ro>\r\nTo: clear@test.ro\r\nSubject: pgp\r\nMIME-Version: 1.0\r\n'; }
{ pg; printf 'Content-Type: multipart/encrypted; protocol="application/pgp-encrypted"; boundary="%s"\r\n\r\n--%s\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n\r\n--%s\r\nContent-Type: application/octet-stream\r\n\r\n' $B $B $B
  sed 's/$/\r/' pin.asc; printf '\r\n--%s--\r\n' $B; } > pgp-in-enc.eml
{ pg; printf 'Content-Type: multipart/signed; micalg=pgp-sha256; protocol="application/pgp-signature"; boundary="%s"\r\n\r\n--%s\r\n' $B $B
  cat pin.txt; printf '\r\n--%s\r\nContent-Type: application/pgp-signature\r\n\r\n' $B; sed 's/$/\r/' pin.sig; printf '\r\n--%s--\r\n' $B; } > pgp-in-signed.eml

# ── Clear Mail: open theirs, write ours ──
(cd "$here" && CLEAR_INTEROP="$(cygpath -m "$D" 2>/dev/null || echo "$D")" cargo test --lib interop_with_openssl_and_gnupg -- --ignored --quiet)

# ── the tools check Clear Mail's output ──
openssl smime -verify -noverify -in out-smime-signed.eml -out verify.out
openssl smime -decrypt -in out-smime.eml -recip ext.crt -inkey ext.key -out dec.mime
openssl smime -verify -noverify -in dec.mime -out dec.txt
grep -q contractul dec.txt
$G --trust-model always --verify out-pgp-signed.sig out-pgp-signed.data 2>&1 | grep -q "Good signature"
awk '/-----BEGIN PGP MESSAGE-----/,/-----END PGP MESSAGE-----/' out-pgp.eml | tr -d '\r' > outp.asc
$G --trust-model always --decrypt outp.asc 2>gpg.err > outp.txt
grep -q "Good signature" gpg.err && grep -q contractul outp.txt
echo "interop OK: OpenSSL and GnuPG <-> Clear Mail, both directions"
