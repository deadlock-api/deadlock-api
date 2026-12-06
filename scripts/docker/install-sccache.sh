#!/bin/sh
# Installs a pinned, checksum-verified sccache release into /usr/local/bin for the Rust image builds.
# See with-sccache.sh for how the builds use it.
set -eu

version=0.21.0
arch=$(uname -m)
case "$arch" in
    x86_64) sha256=178e37c0b0d48f8f95f72b6ea9e1f2c1327be93822dc98de36d25c851dc65c80 ;;
    aarch64) sha256=3665b29aa28a6bf40eb13cbc559a0597822d3cf6c868015de1dacd8372266918 ;;
    *) echo "install-sccache: no sccache build for $arch" >&2; exit 1 ;;
esac

name="sccache-v${version}-${arch}-unknown-linux-musl"
curl -fsSL -o /tmp/sccache.tar.gz "https://github.com/mozilla/sccache/releases/download/v${version}/${name}.tar.gz"
echo "${sha256}  /tmp/sccache.tar.gz" | sha256sum -c -
tar -xzf /tmp/sccache.tar.gz -C /usr/local/bin --strip-components=1 "${name}/sccache"
rm /tmp/sccache.tar.gz
sccache --version
