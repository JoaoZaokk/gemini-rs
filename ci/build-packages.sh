#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

PKGVER="0.1.2"
DIST_DIR="${ROOT}/dist"
STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGE_DIR"' EXIT

mkdir -p "$DIST_DIR"

echo "=== [1/5] Build static x86_64-unknown-linux-musl binary (Docker rust:alpine) ==="
docker run --rm \
  -v "${ROOT}:/src" \
  -v "${HOME}/.cargo/registry:/usr/local/cargo/registry" \
  -w /src \
  rust:alpine \
  sh -c '
    set -eu
    apk add --no-cache musl-dev binutils >/dev/null
    rustup target add x86_64-unknown-linux-musl >/dev/null 2>&1 || true
    CARGO_TARGET_DIR=/src/target-musl \
    RUSTFLAGS="-C target-cpu=x86-64 -C target-feature=+crt-static" \
    cargo build --release --target x86_64-unknown-linux-musl --locked
  '

MUSL_BIN="${ROOT}/target-musl/x86_64-unknown-linux-musl/release/gemini-rs"
cp -f "$MUSL_BIN" "${DIST_DIR}/gemini-rs-linux-x86_64-musl"
chmod 755 "${DIST_DIR}/gemini-rs-linux-x86_64-musl"
bash ci/gate-isa.sh "${DIST_DIR}/gemini-rs-linux-x86_64-musl"

echo "=== [2/5] Build Arch package (.pkg.tar.zst) ==="
ARCH_STAGE="${STAGE_DIR}/arch"
mkdir -p "$ARCH_STAGE"
git archive --format=tar.gz --prefix="gemini-rs-${PKGVER}/" HEAD > "${ARCH_STAGE}/gemini-rs-${PKGVER}.tar.gz"
cp packaging/arch/PKGBUILD "${ARCH_STAGE}/PKGBUILD"
(
  cd "$ARCH_STAGE"
  env RUSTFLAGS="-C target-cpu=x86-64" makepkg -f --noconfirm --nodeps
)
cp -f "${ARCH_STAGE}/gemini-rs-${PKGVER}-1-x86_64.pkg.tar.zst" "${DIST_DIR}/"

echo "=== [3/5] Build Ubuntu/Debian package (.deb) ==="
DEB_ROOT="${STAGE_DIR}/deb/gemini-rs_${PKGVER}_amd64"
mkdir -p "${DEB_ROOT}/DEBIAN" \
  "${DEB_ROOT}/usr/bin" \
  "${DEB_ROOT}/usr/share/applications" \
  "${DEB_ROOT}/usr/share/icons/hicolor/scalable/apps" \
  "${DEB_ROOT}/usr/share/icons/hicolor/256x256/apps" \
  "${DEB_ROOT}/usr/share/doc/gemini-rs"
cp packaging/deb/control "${DEB_ROOT}/DEBIAN/control"
install -m755 "${DIST_DIR}/gemini-rs-linux-x86_64-musl" "${DEB_ROOT}/usr/bin/gemini-rs"
install -m644 packaging/gemini-rs.desktop "${DEB_ROOT}/usr/share/applications/gemini-rs.desktop"
install -m644 packaging/gemini-rs.svg "${DEB_ROOT}/usr/share/icons/hicolor/scalable/apps/gemini-rs.svg"
install -m644 packaging/gemini-rs.png "${DEB_ROOT}/usr/share/icons/hicolor/256x256/apps/gemini-rs.png"
install -m644 LICENSE "${DEB_ROOT}/usr/share/doc/gemini-rs/copyright"
docker run --rm -v "${STAGE_DIR}/deb:/work" ubuntu:22.04 \
  dpkg-deb --build --root-owner-group "/work/gemini-rs_${PKGVER}_amd64"
cp -f "${STAGE_DIR}/deb/gemini-rs_${PKGVER}_amd64.deb" "${DIST_DIR}/"

echo "=== [4/5] Build Fedora package (.rpm) ==="
RPM_STAGE="${STAGE_DIR}/rpm"
mkdir -p "${RPM_STAGE}/SOURCES" "${RPM_STAGE}/SPECS" "${RPM_STAGE}/RPMS" "${RPM_STAGE}/BUILD" "${RPM_STAGE}/BUILDROOT"
cp "${DIST_DIR}/gemini-rs-linux-x86_64-musl" "${RPM_STAGE}/SOURCES/gemini-rs"
cp packaging/gemini-rs.desktop "${RPM_STAGE}/SOURCES/gemini-rs.desktop"
cp packaging/gemini-rs.svg "${RPM_STAGE}/SOURCES/gemini-rs.svg"
cp packaging/gemini-rs.png "${RPM_STAGE}/SOURCES/gemini-rs.png"
cp LICENSE "${RPM_STAGE}/SOURCES/LICENSE"
cp packaging/rpm/gemini-rs.spec "${RPM_STAGE}/SPECS/gemini-rs.spec"
docker run --rm -v "${RPM_STAGE}:/rpmbuild" fedora:41 \
  sh -c '
    set -eu
    dnf install -y -q rpm-build >/dev/null
    rpmbuild --define "_topdir /rpmbuild" --target x86_64 -bb /rpmbuild/SPECS/gemini-rs.spec
    chmod -R a+rwX /rpmbuild
  '
cp -f "${RPM_STAGE}"/RPMS/x86_64/gemini-rs-${PKGVER}-1*.x86_64.rpm "${DIST_DIR}/gemini-rs-${PKGVER}-1.x86_64.rpm"

echo "=== [5/5] Build AppImage (.AppImage) ==="
APPDIR="${STAGE_DIR}/AppDir"
mkdir -p "${APPDIR}/usr/bin" "${APPDIR}/usr/share/applications" \
  "${APPDIR}/usr/share/icons/hicolor/scalable/apps" \
  "${APPDIR}/usr/share/icons/hicolor/256x256/apps"
install -m755 packaging/appimage/AppRun "${APPDIR}/AppRun"
install -m755 "${DIST_DIR}/gemini-rs-linux-x86_64-musl" "${APPDIR}/usr/bin/gemini-rs"
install -m644 packaging/gemini-rs.desktop "${APPDIR}/gemini-rs.desktop"
install -m644 packaging/gemini-rs.desktop "${APPDIR}/usr/share/applications/gemini-rs.desktop"
install -m644 packaging/gemini-rs.png "${APPDIR}/gemini-rs.png"
install -m644 packaging/gemini-rs.png "${APPDIR}/.DirIcon"
install -m644 packaging/gemini-rs.svg "${APPDIR}/usr/share/icons/hicolor/scalable/apps/gemini-rs.svg"
install -m644 packaging/gemini-rs.png "${APPDIR}/usr/share/icons/hicolor/256x256/apps/gemini-rs.png"

docker run --rm -e PKGVER="${PKGVER}" -v "${STAGE_DIR}:/work" ubuntu:22.04 \
  sh -c '
    set -eu
    apt-get update -qq && apt-get install -y -qq curl ca-certificates squashfs-tools >/dev/null
    curl -fsSL -o /work/runtime-x86_64 \
      https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64
    mksquashfs /work/AppDir /work/app.squashfs -root-owned -noappend -comp zstd >/dev/null
    cat /work/runtime-x86_64 /work/app.squashfs > "/work/gemini-rs-${PKGVER}-x86_64.AppImage"
    chmod 755 "/work/gemini-rs-${PKGVER}-x86_64.AppImage"
  '
cp -f "${STAGE_DIR}/gemini-rs-${PKGVER}-x86_64.AppImage" "${DIST_DIR}/"

(
  cd "$DIST_DIR"
  sha256sum \
    "gemini-rs-${PKGVER}-1-x86_64.pkg.tar.zst" \
    "gemini-rs-${PKGVER}-1.x86_64.rpm" \
    "gemini-rs_${PKGVER}_amd64.deb" \
    "gemini-rs-${PKGVER}-x86_64.AppImage" \
    "gemini-rs-linux-x86_64-musl" > SHA256SUMS.txt
)
ls -lh "$DIST_DIR"
