#!/bin/sh
# Runs rclone against the downloads bucket, as the remote `r2:`: for example
# `packaging/r2.sh sync dir r2:klenba-downloads/apt`. Every file it uploads is marked
# Cache-Control: no-cache. The credentials are the R2 token's
# (R2_ACCESS_KEY_ID, R2_SECRET_ACCESS_KEY) and the account's (CLOUDFLARE_ACCOUNT_ID).
# rclone is downloaded, pinned and checked, for x86_64 Linux.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
tools=${KLENBA_TOOLS:-$root/target/tools}
version=1.75.1
sha256=982b5aa772841168f8e380f139e9e787b2a105403e32b94da8676a0e1c0a13ab
rclone=$tools/rclone-v$version-linux-amd64/rclone
if [ ! -x "$rclone" ]; then
    mkdir -p "$tools"
    curl -sSfL --retry 5 --retry-delay 10 -o "$tools/rclone-$version.zip" \
        "https://github.com/rclone/rclone/releases/download/v$version/rclone-v$version-linux-amd64.zip"
    echo "$sha256  $tools/rclone-$version.zip" | sha256sum -c - >/dev/null
    unzip -q -o "$tools/rclone-$version.zip" -d "$tools"
fi

RCLONE_CONFIG_R2_TYPE=s3
RCLONE_CONFIG_R2_PROVIDER=Cloudflare
RCLONE_CONFIG_R2_ACCESS_KEY_ID=${R2_ACCESS_KEY_ID:?}
RCLONE_CONFIG_R2_SECRET_ACCESS_KEY=${R2_SECRET_ACCESS_KEY:?}
RCLONE_CONFIG_R2_ENDPOINT=https://${CLOUDFLARE_ACCOUNT_ID:?}.r2.cloudflarestorage.com
# The token reaches one bucket, so it may not list or create buckets.
RCLONE_CONFIG_R2_NO_CHECK_BUCKET=true
export RCLONE_CONFIG_R2_TYPE RCLONE_CONFIG_R2_PROVIDER RCLONE_CONFIG_R2_ACCESS_KEY_ID \
    RCLONE_CONFIG_R2_SECRET_ACCESS_KEY RCLONE_CONFIG_R2_ENDPOINT RCLONE_CONFIG_R2_NO_CHECK_BUCKET
# Cloudflare would otherwise cache what dl.klenba.app serves: a stale repository index
# after a release breaks installs. With no-cache it checks each file with R2 first.
exec "$rclone" --config /dev/null --header-upload "Cache-Control: no-cache" "$@"
