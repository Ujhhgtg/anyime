# Build from a checkout of AnyIME.
pkgname=anyime
pkgver=0.1.0
pkgrel=1
pkgdesc='Fcitx5 frontend and Rust daemon for WeType Pinyin'
arch=('x86_64' 'aarch64')
license=('MIT')
depends=('ca-certificates' 'fcitx5' 'glibc' 'libgcc' 'libstdc++' 'openssl')
makedepends=('cargo' 'clang' 'gcc' 'lito>=0.8.14' 'lld' 'llvm' 'nlohmann-json' 'pkgconf')
optdepends=('fcitx5-configtool: graphical configuration')

_anyime_checkout=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)

prepare() {
    cd "$_anyime_checkout"
    cargo fetch --locked --target "${CARCH}-unknown-linux-gnu"
}

build() {
    cd "$_anyime_checkout"
    CARGO_TARGET_DIR="$srcdir/cargo-target" cargo build --frozen --release -p anyime-daemon -p anyime-import-wetype
    lito build --frozen --profile release --build-dir "$srcdir/lito-target"
}

check() {
    cd "$_anyime_checkout"
    CARGO_TARGET_DIR="$srcdir/cargo-target" cargo test --frozen --workspace
}

package() {
    cd "$_anyime_checkout"
    install -Dm755 "$srcdir/cargo-target/release/anyime-daemon" "$pkgdir/usr/bin/anyime-daemon"
    install -Dm755 "$srcdir/cargo-target/release/anyime-import-wetype" "$pkgdir/usr/bin/anyime-import-wetype"
    install -Dm755 "$srcdir/lito-target/lib/anyime-fcitx5/libanyime.so" "$pkgdir/usr/lib/fcitx5/libanyime.so"
    install -Dm644 frontend/fcitx5/addon.conf "$pkgdir/usr/share/fcitx5/addon/anyime.conf"
    install -Dm644 frontend/fcitx5/inputmethod.conf "$pkgdir/usr/share/fcitx5/inputmethod/anyime.conf"
    install -Dm644 packaging/anyime.service "$pkgdir/usr/lib/systemd/user/anyime.service"
    install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
}
