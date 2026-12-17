#!/usr/bin/env bash
set -euo pipefail

CERT_NAME="MacBar Local Signing"

if security find-identity -v -p codesigning 2>/dev/null | grep -q "\"${CERT_NAME}\""; then
    echo "Code signing certificate '${CERT_NAME}' already exists in your login keychain."
    exit 0
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT

cat > "${TMP_DIR}/cert.cfg" <<'EOF'
[ req ]
distinguished_name = req_dn
x509_extensions = v3_codesign
prompt = no

[ req_dn ]
CN = MacBar Local Signing

[ v3_codesign ]
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
basicConstraints = critical, CA:false
subjectKeyIdentifier = hash
EOF

echo "Creating 10-year self-signed code-signing certificate '${CERT_NAME}'..."
openssl req -x509 -newkey rsa:2048 -nodes \
    -keyout "${TMP_DIR}/key.pem" \
    -out "${TMP_DIR}/cert.pem" \
    -days 3650 \
    -config "${TMP_DIR}/cert.cfg" >/dev/null 2>&1

openssl pkcs12 -export \
    -inkey "${TMP_DIR}/key.pem" \
    -in "${TMP_DIR}/cert.pem" \
    -out "${TMP_DIR}/cert.p12" \
    -passout pass:macbar-local \
    -legacy 2>/dev/null || \
openssl pkcs12 -export \
    -inkey "${TMP_DIR}/key.pem" \
    -in "${TMP_DIR}/cert.pem" \
    -out "${TMP_DIR}/cert.p12" \
    -passout pass:macbar-local

LOGIN_KC="${HOME}/Library/Keychains/login.keychain-db"
echo "Importing into login keychain (macOS may prompt for your login password once)..."
security import "${TMP_DIR}/cert.p12" -k "${LOGIN_KC}" -P "macbar-local" -T /usr/bin/codesign
security add-trusted-cert -p codeSign -k "${LOGIN_KC}" "${TMP_DIR}/cert.pem"

echo "Done! Verify with: security find-identity -v -p codesigning"
echo "Now run ./scripts/bundle.sh and enable MacBar in Accessibility ONCE — future rebuilds will keep permission automatically."
