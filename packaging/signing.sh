# Sourced by the repository scripts: imports the armored private key named by
# KLENBA_SIGNING_KEY_FILE into a keyring of its own, removed on exit, and sets KEY_ID to
# its fingerprint.
: "${KLENBA_SIGNING_KEY_FILE:?set KLENBA_SIGNING_KEY_FILE to the release key}"
GNUPGHOME=$(mktemp -d)
export GNUPGHOME
trap 'rm -rf "$GNUPGHOME"' EXIT
gpg --batch --quiet --import "$KLENBA_SIGNING_KEY_FILE"
KEY_ID=$(gpg --batch --with-colons --list-secret-keys | awk -F: '/^fpr/ { print $10; exit }')
