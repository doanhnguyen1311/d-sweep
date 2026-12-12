#!/bin/sh
set -eu

REPOSITORY="doanhnguyen1311/d-sweep"
RELEASES_URL="https://github.com/$REPOSITORY/releases"
TEMP_DIR=""

fail() {
    echo "DSweep installer: $*" >&2
    exit 1
}

cleanup() {
    if [ -n "$TEMP_DIR" ] && [ -d "$TEMP_DIR" ]; then
        rm -rf "$TEMP_DIR"
    fi
}

trap cleanup EXIT
trap 'exit 130' HUP INT TERM

[ "$(uname -s)" = "Linux" ] || fail "Linux is required."
case "$(uname -m)" in
    x86_64|amd64) ;;
    *) fail "Only amd64 (x86_64) is supported." ;;
esac

for tool in curl sha256sum mktemp apt-get uname id wc tr cat rm; do
    command -v "$tool" >/dev/null 2>&1 || fail "Required tool not found: $tool"
done

if [ "$(id -u)" -ne 0 ]; then
    command -v sudo >/dev/null 2>&1 || fail "sudo is required for installation."
fi

LATEST_URL="$RELEASES_URL/latest"
EFFECTIVE_URL="$(
    curl --fail --location --silent --show-error \
        --proto '=https' --proto-redir '=https' \
        --retry 4 --retry-delay 2 --retry-all-errors \
        --output /dev/null --write-out '%{url_effective}' \
        "$LATEST_URL"
)" || fail "Could not resolve the latest GitHub release."

TAG_PREFIX="$RELEASES_URL/tag/"
case "$EFFECTIVE_URL" in
    "$TAG_PREFIX"*) TAG=${EFFECTIVE_URL#"$TAG_PREFIX"} ;;
    *) fail "GitHub returned an unexpected release URL." ;;
esac

case "$TAG" in
    */*|*\?*|*\#*|'') fail "GitHub returned an invalid release tag." ;;
esac

VERSION=${TAG#v}
case "$VERSION" in
    ''|*[!0-9A-Za-z.+~-]*) fail "Release version contains unsafe characters." ;;
esac

DEB_NAME="dsweep_${VERSION}_amd64.deb"
SHA_NAME="$DEB_NAME.sha256"
ASSET_URL="$RELEASES_URL/download/$TAG"

TEMP_DIR="$(mktemp -d)" || fail "Could not create a temporary directory."

curl --fail --location --silent --show-error \
    --proto '=https' --proto-redir '=https' \
    --retry 4 --retry-delay 2 --retry-all-errors \
    --output "$TEMP_DIR/$DEB_NAME" "$ASSET_URL/$DEB_NAME" \
    || fail "Could not download $DEB_NAME."
curl --fail --location --silent --show-error \
    --proto '=https' --proto-redir '=https' \
    --retry 4 --retry-delay 2 --retry-all-errors \
    --output "$TEMP_DIR/$SHA_NAME" "$ASSET_URL/$SHA_NAME" \
    || fail "Could not download $SHA_NAME."

LINE_COUNT=$(wc -l <"$TEMP_DIR/$SHA_NAME" | tr -d '[:space:]')
[ "$LINE_COUNT" = "1" ] || fail "Checksum file must contain exactly one entry."

CHECKSUM_LINE=$(cat "$TEMP_DIR/$SHA_NAME")
EXPECTED_HASH=${CHECKSUM_LINE%% *}
[ "${#EXPECTED_HASH}" -eq 64 ] || fail "Checksum has an invalid length."
case "$EXPECTED_HASH" in
    *[!0-9a-f]*) fail "Checksum is not lowercase SHA-256." ;;
esac
[ "$CHECKSUM_LINE" = "$EXPECTED_HASH  $DEB_NAME" ] \
    || fail "Checksum file does not name the expected package."

(
    cd "$TEMP_DIR"
    sha256sum -c "$SHA_NAME"
) || fail "Package checksum verification failed."

echo "Installing DSweep $VERSION..."
if [ "$(id -u)" -eq 0 ]; then
    apt-get install -y "$TEMP_DIR/$DEB_NAME"
else
    sudo apt-get install -y "$TEMP_DIR/$DEB_NAME"
fi

echo "DSweep $VERSION installed successfully."
